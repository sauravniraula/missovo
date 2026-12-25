//! Making hostile HTML mail safe to display, and turning it into text.
//!
//! Two independent layers. `Normaliser` walks the raw tokens and writes balanced
//! markup from an allowlist, rewriting images, links and CSS on the way. Its
//! output has bounded depth, so the tree builder behind ammonia cannot be driven
//! into quadratic work. ammonia then parses that output and applies its own
//! allowlist; its serialisation is the result.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use ammonia::{Builder, Url, UrlRelative};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, TokenizerOpts,
};

use crate::text::{MAX_QUOTE, escape, is_invisible};
use crate::visible::{Element, Sheet, View};
use crate::{css, media};

const MAX_DEPTH: usize = 256;
const CHUNK: usize = 16 * 1024;
/// The serialiser in html5ever rescans the rest of a text or attribute for every
/// character it escapes, so neither may get long.
const MAX_TEXT_RUN: usize = 1024;
const MAX_ATTRIBUTE: usize = 8 * 1024;

const VOID: &[&str] = &["br", "col", "hr", "img", "wbr"];

const TAGS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "font",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

/// Elements whose content is never shown.
const DROPPED: &[&str] = &[
    "datalist", "iframe", "math", "noembed", "noframes", "noscript", "script", "select", "svg",
    "template", "textarea", "title", "xmp",
];

/// HTML tags that end an unclosed `<svg>` or `<math>`.
const BREAKOUT: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "body",
    "br",
    "center",
    "div",
    "dl",
    "em",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "li",
    "ol",
    "p",
    "pre",
    "span",
    "strong",
    "table",
    "tbody",
    "td",
    "tr",
    "ul",
];

/// Start tags that end an open paragraph.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "ul",
];

const ATTRIBUTES: &[&str] = &[
    "align",
    "alt",
    "background",
    "bgcolor",
    "border",
    "bordercolor",
    "cellpadding",
    "cellspacing",
    "class",
    "clear",
    "color",
    "cols",
    "colspan",
    "data-remote-src",
    "dir",
    "face",
    "frame",
    "height",
    "hidden",
    "href",
    "hspace",
    "id",
    "lang",
    "media",
    "noshade",
    "nowrap",
    "reversed",
    "role",
    "rowspan",
    "rules",
    "scope",
    "size",
    "span",
    "src",
    "start",
    "style",
    "summary",
    "title",
    "type",
    "valign",
    "value",
    "vspace",
    "width",
];

/// Makes the HTML of one body part safe. None when nothing is left to show. Only
/// markup built to be slow gets near a sensible `limit`; what is left of it then
/// is cut off.
pub fn sanitise(raw: &str, limit: Duration) -> Option<String> {
    let html = AMMONIA.clean(&normalise(raw, limit)).to_string();
    let page = inspect(&html, None);
    // Hidden text counts: a message with nothing else is still one to show.
    (!page.text.is_empty() || page.images > 0).then_some(html)
}

fn link(url: &str) -> Option<String> {
    let url = Url::parse(url.trim()).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto").then(|| url.to_string())
}

/// The address of an image that has to be fetched.
fn remote_image(url: &str) -> Option<String> {
    let url = url.trim();
    let url = match url.strip_prefix("//") {
        Some(rest) => Url::parse(&format!("https://{rest}")),
        None => Url::parse(url),
    }
    .ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// The last word on every attribute that can carry a URL or CSS.
fn check_attribute(tag: &str, name: &str, value: &str) -> Option<String> {
    if value.len() > MAX_ATTRIBUTE && name != "src" {
        return None;
    }
    match name {
        "style" => Some(css::inline(value)).filter(|css| !css.is_empty()),
        "href" if tag == "a" => link(value),
        "src" | "background" => css::local_image(value),
        "data-remote-src" if tag == "img" => remote_image(value),
        "href" | "data-remote-src" => None,
        "media" if tag == "style" => css::media(value),
        "media" => None,
        _ => Some(value.to_string()),
    }
}

static AMMONIA: LazyLock<Builder<'static>> = LazyLock::new(|| {
    let mut builder = Builder::empty();
    builder
        .tags(TAGS.iter().copied().collect())
        .clean_content_tags(DROPPED.iter().copied().collect())
        .tag_attributes(HashMap::new())
        .generic_attributes(ATTRIBUTES.iter().copied().collect())
        .generic_attribute_prefixes(HashSet::new())
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        .url_relative(UrlRelative::Deny)
        .link_rel(Some("noreferrer noopener"))
        .strip_comments(true)
        .attribute_filter(|tag, name, value| {
            if name == "rel" {
                return Some(value.into());
            }
            check_attribute(tag, name, value).map(Into::into)
        });
    builder
});

fn tokenise<S: TokenSink>(sink: S, html: &str, limit: Duration) -> S {
    let opts = TokenizerOpts {
        discard_bom: true,
        ..Default::default()
    };
    let tokenizer = Tokenizer::new(sink, opts);
    let started = Instant::now();
    let input = BufferQueue::default();
    let mut rest = html;
    while !rest.is_empty() && started.elapsed() < limit {
        let (chunk, after) = rest.split_at(rest.floor_char_boundary(CHUNK));
        rest = after;
        input.push_back(StrTendril::from_slice(chunk));
        let _ = tokenizer.feed(&input);
    }
    tokenizer.end();
    tokenizer.sink
}

fn attribute<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    tag.attrs
        .iter()
        .find(|a| &*a.name.local == name)
        .map(|a| &*a.value)
}

#[derive(Default)]
struct Markup {
    out: String,
    /// Allowlisted elements waiting for their end tag.
    open: Vec<String>,
    /// Start tags ignored because `open` was full.
    overflow: usize,
    /// Dropped element we are inside of, and how often it is nested.
    skipping: Option<(String, usize)>,
    /// Element read as raw text, e.g. style.
    raw: Option<String>,
    css: String,
    /// The `media` attribute of the style element being read.
    media: String,
    /// Length of the text node being written.
    run: usize,
    /// CSS standing in for the attributes of `<body>`.
    body: Option<String>,
}

struct Normaliser(RefCell<Markup>);

fn normalise(raw: &str, limit: Duration) -> String {
    let mut markup = tokenise(Normaliser(RefCell::default()), raw, limit)
        .0
        .into_inner();
    markup.finish_raw();
    markup.close_to(0);
    match markup.body.filter(|css| !css.is_empty()) {
        Some(css) => {
            let mut out = String::from("<div style=\"");
            escape(&css, &mut out);
            out.push_str("\">");
            out.push_str(&markup.out);
            out.push_str("</div>");
            out
        }
        None => markup.out,
    }
}

impl Markup {
    fn text(&mut self, mut text: &str) {
        while !text.is_empty() {
            if self.run >= MAX_TEXT_RUN {
                // Starts a new text node. ammonia drops the comment.
                self.out.push_str("<!---->");
                self.run = 0;
            }
            let (now, later) = text.split_at(text.floor_char_boundary(MAX_TEXT_RUN));
            escape(now, &mut self.out);
            self.run += now.len();
            text = later;
        }
    }

    fn close_to(&mut self, len: usize) {
        while self.open.len() > len {
            if let Some(name) = self.open.pop() {
                self.out.push_str("</");
                self.out.push_str(&name);
                self.out.push('>');
            }
        }
    }

    /// Closes the outermost of `names` that is open above the nearest of `stops`.
    fn close_implied(&mut self, names: &[&str], stops: &[&str]) {
        let mut found = None;
        for (i, open) in self.open.iter().enumerate().rev() {
            if names.contains(&open.as_str()) {
                found = Some(i);
            }
            if stops.contains(&open.as_str()) {
                break;
            }
        }
        if let Some(i) = found {
            self.close_to(i);
        }
    }

    fn finish_raw(&mut self) {
        if self.raw.take().as_deref() == Some("style") {
            let mut css = css::stylesheet(&self.css);
            if !css.is_empty() && !self.media.trim().is_empty() {
                // As in a browser, a query that makes no sense never applies.
                css = css::media(&self.media)
                    .map(|query| format!("@media {query}{{{css}}}\n"))
                    .unwrap_or_default();
            }
            if !css.is_empty() {
                self.out.push_str("<style>");
                self.out.push_str(&css);
                self.out.push_str("</style>");
            }
        }
        self.css.clear();
    }

    fn start(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        if let Some((skipped, depth)) = &mut self.skipping {
            let foreign = matches!(skipped.as_str(), "svg" | "math");
            if !foreign || !BREAKOUT.contains(&name) {
                if name == skipped && !(foreign && tag.self_closing) {
                    *depth += 1;
                }
                return TokenSinkResult::Continue;
            }
            self.skipping = None;
        }
        let raw = match name {
            "title" | "textarea" => Some(RawKind::Rcdata),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                Some(RawKind::Rawtext)
            }
            "script" => Some(RawKind::ScriptData),
            _ => None,
        };
        if let Some(raw) = raw {
            self.raw = Some(name.to_string());
            self.media = attribute(tag, "media").unwrap_or_default().to_string();
            return TokenSinkResult::RawData(raw);
        }
        if DROPPED.contains(&name) {
            if !(tag.self_closing && matches!(name, "svg" | "math")) {
                self.skipping = Some((name.to_string(), 1));
            }
            return TokenSinkResult::Continue;
        }
        if name == "body" && self.body.is_none() {
            self.body = Some(body_css(tag));
        }
        if !TAGS.contains(&name) {
            return TokenSinkResult::Continue;
        }

        const SECTIONS: &[&str] = &[
            "caption", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr",
        ];
        const CELL_STOPS: &[&str] = &["table", "td", "th", "caption"];
        match name {
            "a" => self.close_implied(&["a"], CELL_STOPS),
            "li" => self.close_implied(&["li"], &["ul", "ol", "table", "td", "th"]),
            "dt" | "dd" => self.close_implied(&["dt", "dd"], &["dl", "table", "td", "th"]),
            "tr" => self.close_implied(&["caption", "colgroup", "td", "th", "tr"], &["table"]),
            "td" | "th" => self.close_implied(&["td", "th"], &["table", "tr"]),
            "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => {
                self.close_implied(SECTIONS, &["table"])
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                if self
                    .open
                    .last()
                    .is_some_and(|o| o.len() == 2 && o.starts_with('h')) =>
            {
                self.close_to(self.open.len() - 1);
            }
            _ => {}
        }
        if BLOCKS.contains(&name) {
            self.close_implied(&["p"], CELL_STOPS);
        }

        let attributes = if name == "img" {
            match image(tag) {
                Some(attributes) => attributes,
                None => return TokenSinkResult::Continue,
            }
        } else {
            tag.attrs
                .iter()
                .map(|a| (a.name.local.to_string(), a.value.to_string()))
                .filter(|(name, _)| ATTRIBUTES.contains(&name.as_str()))
                .filter(|(name, _)| name != "data-remote-src")
                .filter_map(|(a, value)| Some((a.clone(), check_attribute(name, &a, &value)?)))
                .collect()
        };
        if !VOID.contains(&name) {
            if self.open.len() >= MAX_DEPTH {
                self.overflow += 1;
                return TokenSinkResult::Continue;
            }
            self.open.push(name.to_string());
        }
        self.run = 0;
        self.out.push('<');
        self.out.push_str(name);
        for (name, value) in attributes {
            self.out.push(' ');
            self.out.push_str(&name);
            self.out.push_str("=\"");
            escape(&value, &mut self.out);
            self.out.push('"');
        }
        self.out.push('>');
        TokenSinkResult::Continue
    }

    fn end(&mut self, name: &str) {
        if self.raw.is_some() {
            self.finish_raw();
            return;
        }
        if let Some((skipped, depth)) = &mut self.skipping {
            if skipped == name {
                *depth -= 1;
                if *depth == 0 {
                    self.skipping = None;
                }
            }
            return;
        }
        if name == "br" {
            self.out.push_str("<br>");
            return;
        }
        if VOID.contains(&name) || !TAGS.contains(&name) {
            return;
        }
        if self.overflow > 0 {
            self.overflow -= 1;
            return;
        }
        let stops: &[&str] = match name {
            "table" => &[],
            "caption" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => &["table"],
            _ => &["table", "td", "th", "caption"],
        };
        let found = self
            .open
            .iter()
            .enumerate()
            .rev()
            .find(|(_, open)| *open == name || stops.contains(&open.as_str()));
        if let Some((i, open)) = found
            && open == name
        {
            self.close_to(i);
        }
    }
}

impl TokenSink for Normaliser {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut markup = self.0.borrow_mut();
        match token {
            CharacterTokens(text) => {
                if markup.raw.is_some() {
                    if markup.raw.as_deref() == Some("style") {
                        markup.css.push_str(&text);
                    }
                } else if markup.skipping.is_none() {
                    markup.text(&text);
                }
            }
            TagToken(tag) if tag.kind == StartTag => return markup.start(&tag),
            TagToken(tag) => markup.end(&tag.name),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn body_css(tag: &Tag) -> String {
    let mut out = Vec::new();
    for (name, property) in [("bgcolor", "background-color"), ("text", "color")] {
        if let Some(value) = attribute(tag, name) {
            let bare = value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit());
            let hash = if bare { "#" } else { "" };
            out.push(css::declarations(&format!("{property}:{hash}{value}")));
        }
    }
    if let Some(style) = attribute(tag, "style") {
        out.push(css::inline(style));
    }
    out.retain(|css| !css.is_empty());
    out.join(";")
}

/// Whether a length is at most one pixel. None when it says nothing.
fn tiny(value: &str) -> Option<bool> {
    let value = value.trim();
    let digits = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let number: f32 = value[..digits].parse().ok()?;
    let unit = value[digits..].split('!').next().unwrap_or_default().trim();
    let pixels = unit.is_empty() || unit.eq_ignore_ascii_case("px");
    Some(number == 0.0 || (pixels && number <= 1.0))
}

/// Attributes for an `<img>`, or None when it should not be shown at all.
fn image(tag: &Tag) -> Option<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = tag
        .attrs
        .iter()
        .map(|a| (&*a.name.local, &*a.value))
        .filter(|(name, _)| {
            ATTRIBUTES.contains(name) && !matches!(*name, "src" | "data-remote-src" | "background")
        })
        .filter_map(|(name, value)| Some((name.to_string(), check_attribute("img", name, value)?)))
        .collect();

    let src = attribute(tag, "src").filter(|src| !src.trim().is_empty());
    if let Some(local) = src.and_then(css::local_image) {
        out.push(("src".into(), local));
        return Some(out);
    }
    let candidate = || attribute(tag, "srcset")?.split_whitespace().next();
    let remote = src
        .or_else(candidate)
        .and_then(|url| remote_image(url.trim_end_matches(',')));
    let Some(remote) = remote else {
        // Nothing to load, but the description may still be useful.
        let alt = attribute(tag, "alt").unwrap_or_default();
        return (!alt.trim().is_empty()).then_some(out);
    };

    let style = attribute(tag, "style").map(css::inline).unwrap_or_default();
    let declared: Vec<(&str, &str)> = style.split(';').filter_map(|d| d.split_once(':')).collect();
    let size = |names: [&str; 2]| -> Vec<bool> {
        let from_css = declared
            .iter()
            .filter(|(name, _)| names.contains(name))
            .map(|(_, value)| *value);
        attribute(tag, names[0])
            .into_iter()
            .chain(from_css)
            .filter_map(tiny)
            .collect()
    };
    let (width, height) = (size(["width", "max-width"]), size(["height", "max-height"]));
    let small = |side: &[bool]| side.contains(&true);
    let pixel = (small(&width) || small(&height))
        && (width.is_empty() || small(&width))
        && (height.is_empty() || small(&height));
    // Images hidden for one screen size have a class that shows them again.
    let hidden = attribute(tag, "class").is_none() && is_hidden(tag, &style);
    if pixel || hidden {
        return None;
    }
    out.push(("data-remote-src".into(), remote));
    Some(out)
}

fn is_hidden(tag: &Tag, style: &str) -> bool {
    attribute(tag, "hidden").is_some()
        || style.split(';').any(|d| {
            let d = d.to_ascii_lowercase();
            d.starts_with("display:none") || d.starts_with("visibility:hidden")
        })
}

/// What `inspect` finds in sanitised HTML.
#[derive(Debug, Default)]
pub struct Page {
    pub text: String,
    images: usize,
    pub remote_images: i64,
    /// Content ids of the images used.
    pub cids: HashSet<String>,
    /// The content of all style elements.
    pub css: String,
}

/// Reads sanitised HTML. With the style sheet of the message, `text` is only what
/// a person sees; without one it is everything.
pub fn inspect(html: &str, sheet: Option<&Sheet>) -> Page {
    let reader = Reader {
        sheet,
        path: sheet.map(Sheet::page).unwrap_or_default(),
        ..Default::default()
    };
    let reader = tokenise(Inspector(RefCell::new(reader)), html, Duration::MAX)
        .0
        .into_inner();
    Page {
        text: reader.out.trim_end().to_string(),
        ..reader.page
    }
}

#[derive(Default)]
struct Reader<'a> {
    sheet: Option<&'a Sheet>,
    /// Open elements. Empty without a sheet.
    path: Vec<Element>,
    page: Page,
    out: String,
    /// Line breaks owed before the next text.
    breaks: usize,
    space: bool,
    quote: usize,
    /// Quote depth of the last line written.
    last_quote: usize,
    pre: usize,
    in_style: bool,
}

struct Inspector<'a>(RefCell<Reader<'a>>);

impl Reader<'_> {
    fn break_line(&mut self, lines: usize) {
        if !self.view().gone {
            self.breaks = self.breaks.max(lines);
        }
    }

    /// How the innermost open element appears.
    fn view(&self) -> View {
        self.path.last().map(|e| e.view).unwrap_or_default()
    }

    fn write(&mut self, c: char) {
        if self.breaks > 0 || self.out.is_empty() {
            let marks = |depth: usize| "> ".repeat(depth.min(MAX_QUOTE));
            if !self.out.is_empty() {
                // Empty lines between two quotes belong to the shallower one.
                let shared = marks(self.quote.min(self.last_quote));
                for _ in 1..self.breaks {
                    self.out.push('\n');
                    self.out.push_str(shared.trim_end());
                }
                self.out.push('\n');
            }
            self.out.push_str(&marks(self.quote));
        } else if self.space {
            self.out.push(' ');
        }
        self.breaks = 0;
        self.space = false;
        self.last_quote = self.quote;
        self.out.push(c);
    }

    fn text(&mut self, text: &str) {
        if self.in_style {
            self.page.css.push_str(text);
        } else if self.view().shows_text() {
            self.append(text);
        }
    }

    fn append(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' if self.pre > 0 => self.breaks = (self.breaks + 1).min(2),
                ' ' if self.pre > 0 && !self.out.is_empty() => self.write(' '),
                c if c.is_whitespace() => self.space = true,
                c if is_invisible(c) => {}
                '\u{200c}' | '\u{200d}' if self.space => {}
                c if c.is_control() => {}
                c => self.write(c),
            }
        }
    }

    fn start(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        for a in &tag.attrs {
            let value = &*a.value;
            match &*a.name.local {
                "src" | "background" => {
                    if let Some(id) = value.strip_prefix("cid:") {
                        self.page.cids.insert(content_id(id));
                    }
                }
                "style" => {
                    for (at, _) in value.match_indices("\"cid:") {
                        let id = value[at + 5..].split('"').next().unwrap_or_default();
                        self.page.cids.insert(content_id(id));
                    }
                }
                "data-remote-src" => self.page.remote_images += 1,
                _ => {}
            }
        }
        let element = self.sheet.map(|sheet| sheet.element(tag, &self.path));
        match name {
            "img" => {
                self.page.images += 1;
                let shown = element.is_none_or(|e| e.view.shows_image())
                    && !["width", "height"]
                        .into_iter()
                        .filter_map(|side| tiny(attribute(tag, side)?))
                        .any(|tiny| tiny);
                // Descriptions are worth reading, file names are not.
                let described = |alt: &&str| !alt.trim().is_empty() && !media::is_image(alt.trim());
                if let Some(alt) = attribute(tag, "alt").filter(described)
                    && shown
                {
                    self.space = true;
                    self.append(alt);
                    self.space = true;
                }
                return TokenSinkResult::Continue;
            }
            "br" => {
                self.break_line((self.breaks + 1).min(2));
                return TokenSinkResult::Continue;
            }
            "hr" => self.break_line(2),
            _ => {}
        }
        if VOID.contains(&name) {
            return TokenSinkResult::Continue;
        }
        self.path.extend(element);
        self.break_line(breaks_around(name));
        match name {
            "style" => {
                self.in_style = true;
                return TokenSinkResult::RawData(RawKind::Rawtext);
            }
            "blockquote" => self.quote += 1,
            "pre" => self.pre += 1,
            "li" => self.text("- "),
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn end(&mut self, name: &str) {
        self.break_line(breaks_around(name));
        self.path.pop();
        match name {
            "style" => {
                self.in_style = false;
                self.page.css.push('\n');
            }
            "blockquote" => self.quote = self.quote.saturating_sub(1),
            "pre" => self.pre = self.pre.saturating_sub(1),
            "td" | "th" => self.space = true,
            _ => {}
        }
    }
}

fn breaks_around(name: &str) -> usize {
    match name {
        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "ul" | "ol" | "dl"
        | "pre" => 2,
        "address" | "article" | "aside" | "caption" | "center" | "dd" | "details" | "div"
        | "dt" | "figcaption" | "figure" | "footer" | "header" | "li" | "main" | "nav"
        | "section" | "summary" | "table" | "tr" => 1,
        _ => 0,
    }
}

impl TokenSink for Inspector<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut reader = self.0.borrow_mut();
        match token {
            CharacterTokens(text) => reader.text(&text),
            TagToken(tag) if tag.kind == StartTag => return reader.start(&tag),
            TagToken(tag) => reader.end(&tag.name),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// A content id in the form used to compare them: percent-decoded, lower case.
pub fn content_id(id: &str) -> String {
    let mut bytes = Vec::with_capacity(id.len());
    let raw = id.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        let hex = raw
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) if raw[i] == b'%' => {
                bytes.push(byte);
                i += 3;
            }
            _ => {
                bytes.push(raw[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).to_ascii_lowercase()
}
