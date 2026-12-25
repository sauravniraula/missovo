//! Which elements of sanitised HTML a person can see. Mail can carry text that
//! only software reads, and that text must not pass for the message.
//!
//! This is a small part of the CSS cascade: the properties that hide text, type,
//! class, id and attribute selectors, and the descendant and child combinators.
//! A rule that is not understood hides nothing. Colours are not compared.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use cssparser::{Delimiter, ParseError, Parser, Token};
use html5ever::tokenizer::Tag;

use crate::css::pixels;

/// The reader's own font size in pixels.
const BASE_FONT: f32 = 13.0;
/// Text or a box up to this many pixels high cannot be read.
const UNREADABLE: f32 = 2.0;
/// Padding in which no more than a letter or two of each word shows.
const LETTERS: f32 = 20.0;
/// Padding in which no line can be read.
const LINE: f32 = 8.0;
const FAINT: f32 = 0.05;
/// Bounds the work for hostile style sheets. Ordinary mail needs a fraction.
const MAX_STEPS: usize = 10_000_000;
const MAX_SELECTOR: usize = 64;

const INLINE: &[&str] = &[
    "a", "abbr", "acronym", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font",
    "i", "ins", "kbd", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup",
    "time", "tt", "u", "var",
];

/// Boxes that grow with their content whatever height they are given.
const GROWING: &[&str] = &[
    "caption", "table", "tbody", "td", "tfoot", "th", "thead", "tr",
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Slot {
    Display,
    Visibility,
    Opacity,
    Font,
    Float,
    OverflowX,
    OverflowY,
    Width,
    MaxWidth,
    MinWidth,
    Height,
    MaxHeight,
    MinHeight,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
}

const SLOTS: usize = Slot::PaddingLeft as usize + 1;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Display {
    None,
    Inline,
    Block,
    /// Makes boxes of its children.
    Flex,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    Inherit,
    Display(Display),
    /// Visible, floating or clipping.
    Flag(bool),
    /// Opacity, or a font size relative to the parent.
    Factor(f32),
    Pixels(f32),
    /// Valid, but not a fixed length.
    Flexible,
}

#[derive(Debug, Clone, Copy)]
struct Declaration {
    slot: Slot,
    value: Value,
    important: bool,
}

impl Declaration {
    fn hides(&self) -> bool {
        match (self.slot, self.value) {
            (_, Value::Display(display)) => display == Display::None,
            (Slot::Visibility, Value::Flag(visible)) => !visible,
            (Slot::OverflowX | Slot::OverflowY, Value::Flag(clips)) => clips,
            (_, Value::Factor(factor)) => factor <= FAINT,
            (_, Value::Pixels(pixels)) => pixels <= UNREADABLE,
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Term {
    Word(String),
    Number(f32),
    Percent(f32),
    Length(f32),
    Slash,
    Other,
}

/// The parts of a value, and whether it is important.
fn terms(p: &mut Parser) -> (Vec<Term>, bool) {
    let mut out = Vec::new();
    let mut important = false;
    while let Ok(token) = p.next() {
        out.push(match token {
            // The word after it.
            _ if important => continue,
            Token::Delim('!') => {
                important = true;
                continue;
            }
            Token::Ident(word) => Term::Word(word.to_ascii_lowercase()),
            Token::Number { value, .. } => Term::Number(*value),
            Token::Percentage { unit_value, .. } => Term::Percent(*unit_value),
            Token::Dimension { value, unit, .. } => Term::Length(pixels(*value, unit)),
            Token::Delim('/') => Term::Slash,
            _ => Term::Other,
        });
    }
    (out, important)
}

/// A width, height or padding. None when a browser would ignore it.
fn length(term: &Term) -> Option<Value> {
    match term {
        Term::Number(0.0) => Some(Value::Pixels(0.0)),
        Term::Length(pixels) if *pixels >= 0.0 => Some(Value::Pixels(*pixels)),
        Term::Percent(_) | Term::Word(_) | Term::Other => Some(Value::Flexible),
        _ => None,
    }
}

fn font_size(term: &Term) -> Option<Value> {
    Some(match term {
        Term::Percent(factor) if *factor >= 0.0 => Value::Factor(*factor),
        Term::Word(word) => match word.as_str() {
            "inherit" | "unset" => Value::Inherit,
            "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large"
            | "xxx-large" | "initial" => Value::Pixels(BASE_FONT),
            "smaller" => Value::Factor(0.8),
            "larger" => Value::Factor(1.2),
            _ => return None,
        },
        Term::Other => Value::Pixels(BASE_FONT),
        term => length(term)?,
    })
}

/// The size in a `font` shorthand, which a font family has to follow.
fn font_shorthand(terms: &[Term]) -> Option<Value> {
    let size = |term: &Term| match term {
        // Other keywords and numbers are the weight, style and so on.
        Term::Number(n) if *n != 0.0 => None,
        Term::Other => None,
        term => font_size(term),
    };
    let (at, value) = terms
        .iter()
        .enumerate()
        .find_map(|(i, term)| Some((i, size(term)?)))?;
    let family = matches!(terms.last(), Some(Term::Word(_) | Term::Other));
    (value == Value::Inherit || (family && at + 1 < terms.len())).then_some(value)
}

/// The values a declaration sets. Invalid ones set none, as in a browser.
fn values(property: &str, terms: &[Term]) -> Vec<(Slot, Value)> {
    let word = match terms {
        [Term::Word(word)] => word.as_str(),
        _ => "",
    };
    let clips = |term: &Term| match term {
        Term::Word(word) => match word.as_str() {
            "hidden" | "clip" | "auto" | "scroll" => Some(Value::Flag(true)),
            "visible" | "initial" | "unset" => Some(Value::Flag(false)),
            _ => None,
        },
        _ => None,
    };
    let single = |slot: Slot, value: Option<Value>| {
        value
            .filter(|_| terms.len() == 1)
            .map(|value| (slot, value))
            .into_iter()
            .collect()
    };
    let first = terms.first();
    let one_length = |slot: Slot| single(slot, first.and_then(length));
    match property {
        "display" => {
            let display = match word {
                "none" => Display::None,
                "inline" | "contents" | "initial" | "unset" => Display::Inline,
                "block" | "inline-block" | "list-item" | "flow-root" | "-webkit-box"
                | "-webkit-inline-box" => Display::Block,
                "flex" | "inline-flex" | "grid" | "inline-grid" => Display::Flex,
                _ if word.starts_with("table") || word == "inline-table" => Display::Table,
                _ => return Vec::new(),
            };
            vec![(Slot::Display, Value::Display(display))]
        }
        "visibility" => {
            let value = match word {
                "hidden" | "collapse" => Value::Flag(false),
                "visible" | "initial" => Value::Flag(true),
                "inherit" | "unset" => Value::Inherit,
                _ => return Vec::new(),
            };
            vec![(Slot::Visibility, value)]
        }
        "opacity" => {
            let value = match first {
                Some(Term::Number(n) | Term::Percent(n)) => Some(n.clamp(0.0, 1.0)),
                Some(Term::Word(_) | Term::Other) => Some(1.0),
                _ => None,
            };
            single(Slot::Opacity, value.map(Value::Factor))
        }
        "font-size" => single(Slot::Font, first.and_then(font_size)),
        "font" => font_shorthand(terms)
            .map(|value| (Slot::Font, value))
            .into_iter()
            .collect(),
        "float" => match word {
            "left" | "right" | "none" => vec![(Slot::Float, Value::Flag(word != "none"))],
            _ => Vec::new(),
        },
        "overflow" => {
            let (Some(x), true) = (first.and_then(clips), terms.len() <= 2) else {
                return Vec::new();
            };
            match terms.get(1).map_or(Some(x), clips) {
                Some(y) => vec![(Slot::OverflowX, x), (Slot::OverflowY, y)],
                None => Vec::new(),
            }
        }
        "overflow-x" => single(Slot::OverflowX, first.and_then(clips)),
        "overflow-y" => single(Slot::OverflowY, first.and_then(clips)),
        // Nothing times a percentage is nothing. Heights may ignore percentages.
        "width" | "max-width" if matches!(terms, [Term::Percent(0.0)]) => {
            let slot = if property == "width" {
                Slot::Width
            } else {
                Slot::MaxWidth
            };
            vec![(slot, Value::Pixels(0.0))]
        }
        "width" => one_length(Slot::Width),
        "max-width" => one_length(Slot::MaxWidth),
        "min-width" => one_length(Slot::MinWidth),
        "height" => one_length(Slot::Height),
        "max-height" => one_length(Slot::MaxHeight),
        "min-height" => one_length(Slot::MinHeight),
        "padding-top" => one_length(Slot::PaddingTop),
        "padding-right" => one_length(Slot::PaddingRight),
        "padding-bottom" => one_length(Slot::PaddingBottom),
        "padding-left" => one_length(Slot::PaddingLeft),
        "padding" => {
            let sides: Option<Vec<Value>> = terms.iter().map(length).collect();
            let Some(sides) = sides.filter(|sides| (1..=4).contains(&sides.len())) else {
                return Vec::new();
            };
            let top = sides[0];
            let right = *sides.get(1).unwrap_or(&top);
            vec![
                (Slot::PaddingTop, top),
                (Slot::PaddingRight, right),
                (Slot::PaddingBottom, *sides.get(2).unwrap_or(&top)),
                (Slot::PaddingLeft, *sides.get(3).unwrap_or(&right)),
            ]
        }
        _ => Vec::new(),
    }
}

/// The declarations of one block that matter here, at most two for each slot.
fn declarations(p: &mut Parser) -> Vec<Declaration> {
    let mut out: Vec<Declaration> = Vec::new();
    loop {
        let property = match p.next() {
            Err(_) => return out,
            Ok(Token::Semicolon) => continue,
            Ok(Token::Ident(name)) => name.to_ascii_lowercase(),
            Ok(_) => String::new(),
        };
        let parsed = p.parse_until_after(Delimiter::Semicolon, |p| {
            p.expect_colon()?;
            Ok::<_, ParseError<()>>(terms(p))
        });
        let Ok((terms, important)) = parsed else {
            continue;
        };
        for (slot, value) in values(&property, &terms) {
            let new = Declaration {
                slot,
                value,
                important,
            };
            match out
                .iter_mut()
                .find(|old| old.slot == slot && old.important == important)
            {
                Some(old) => *old = new,
                None => out.push(new),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Match {
    Present,
    Equal,
    Word,
    Dash,
    Start,
    End,
    Within,
}

#[derive(Debug)]
struct Attribute {
    name: String,
    how: Match,
    value: String,
    any_case: bool,
}

impl Attribute {
    fn matches(&self, element: &Element) -> bool {
        let Some((_, value)) = element.attributes.iter().find(|(n, _)| *n == self.name) else {
            return false;
        };
        let lower;
        let value = if self.any_case {
            lower = value.to_ascii_lowercase();
            &lower
        } else {
            value
        };
        let want = self.value.as_str();
        match self.how {
            Match::Present => true,
            Match::Equal => value == want,
            Match::Word => value.split_ascii_whitespace().any(|word| word == want),
            Match::Dash => value
                .strip_prefix(want)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-')),
            Match::Start => !want.is_empty() && value.starts_with(want),
            Match::End => !want.is_empty() && value.ends_with(want),
            Match::Within => !want.is_empty() && value.contains(want),
        }
    }
}

/// Selectors without a combinator between them, e.g. `td.note`.
#[derive(Debug, Default)]
struct Compound {
    name: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    attributes: Vec<Attribute>,
    /// The element before it has to be the parent, not just any ancestor.
    child: bool,
    empty: bool,
}

impl Compound {
    fn matches(&self, element: &Element) -> bool {
        self.name.as_ref().is_none_or(|name| *name == element.name)
            && self.ids.iter().all(|id| *id == element.id)
            && self.classes.iter().all(|c| element.classes.contains(c))
            && self.attributes.iter().all(|a| a.matches(element))
    }

    fn cost(&self, element: &Element) -> usize {
        1 + self.ids.len()
            + self.classes.len() * element.classes.len()
            + self.attributes.len() * (1 + element.size / 32)
    }

    /// Where `Sheet::index` lists rules ending in this.
    fn key(&self) -> String {
        if let Some(id) = self.ids.first() {
            format!("#{id}")
        } else if let Some(class) = self.classes.first() {
            format!(".{class}")
        } else {
            self.name.clone().unwrap_or_else(|| "*".to_string())
        }
    }
}

fn attribute_selector(p: &mut Parser) -> Result<Attribute, ParseError<()>> {
    let name = p.expect_ident()?.to_ascii_lowercase();
    let mut out = Attribute {
        name,
        how: Match::Present,
        value: String::new(),
        any_case: false,
    };
    if p.is_exhausted() {
        return Ok(out);
    }
    out.how = match p.next()? {
        Token::Delim('=') => Match::Equal,
        Token::IncludeMatch => Match::Word,
        Token::DashMatch => Match::Dash,
        Token::PrefixMatch => Match::Start,
        Token::SuffixMatch => Match::End,
        Token::SubstringMatch => Match::Within,
        _ => return Err(ParseError::unexpected_token()),
    };
    out.value = p.expect_ident_or_string()?.to_string();
    if !p.is_exhausted() {
        p.expect_ident_matching("i")?;
        out.any_case = true;
        out.value.make_ascii_lowercase();
    }
    Ok(out)
}

/// One selector of a list. Fails on anything this module cannot decide.
fn selector(p: &mut Parser) -> Result<Vec<Compound>, ParseError<()>> {
    let unknown = || Err(ParseError::unexpected_token());
    let fresh = |child| Compound {
        child,
        empty: true,
        ..Default::default()
    };
    let mut out: Vec<Compound> = Vec::new();
    let mut now = fresh(false);
    p.skip_whitespace();
    while let Ok(token) = p.next_including_whitespace() {
        match token.clone() {
            Token::WhiteSpace(_) => {
                if !now.empty {
                    out.push(std::mem::replace(&mut now, fresh(false)));
                }
                continue;
            }
            Token::Delim('>') => {
                if !now.empty {
                    out.push(std::mem::replace(&mut now, fresh(true)));
                } else if out.is_empty() || now.child {
                    return unknown();
                }
                now.child = true;
                continue;
            }
            Token::Ident(name) if now.empty => now.name = Some(name.to_ascii_lowercase()),
            Token::Delim('*') if now.empty => {}
            Token::IDHash(id) => now.ids.push(id.to_string()),
            Token::Delim('.') => match p.next_including_whitespace() {
                Ok(Token::Ident(class)) => now.classes.push(class.to_string()),
                _ => return unknown(),
            },
            Token::SquareBracketBlock => {
                now.attributes
                    .push(p.parse_nested_block(attribute_selector)?);
            }
            _ => return unknown(),
        }
        now.empty = false;
        if out.len() >= MAX_SELECTOR {
            return unknown();
        }
    }
    if !now.empty {
        out.push(now);
    } else if now.child || out.is_empty() {
        return unknown();
    }
    Ok(out)
}

/// When the rules in an `@media` block apply.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Eq, Ord)]
enum Scope {
    /// On small screens, in print, in dark mode: not to be relied on.
    Sometimes,
    /// In a reader of the usual width. These rules may show text, not hide it.
    Wide,
    Always,
}

fn scope(query: &str) -> Scope {
    let width = |feature: &str, name: &str| -> Option<f32> {
        let value = feature.strip_prefix(name)?.strip_suffix(')')?;
        let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        Some(pixels(digits.parse().ok()?, &value[digits.len()..]))
    };
    let single = |query: &str| {
        let query = query.trim();
        if matches!(query, "not print" | "not speech") {
            return Scope::Always;
        }
        let query = query.strip_prefix("only ").unwrap_or(query);
        let part = |part: &str| {
            let part = part.replace(' ', "");
            if part == "all" || part == "screen" {
                return Scope::Always;
            }
            match (width(&part, "(min-width:"), width(&part, "(max-width:")) {
                (Some(min), _) if min <= 320.0 => Scope::Always,
                (Some(min), _) if min <= 600.0 => Scope::Wide,
                (_, Some(max)) if max >= 3000.0 => Scope::Always,
                _ => Scope::Sometimes,
            }
        };
        query
            .split(" and ")
            .map(part)
            .min()
            .unwrap_or(Scope::Sometimes)
    };
    let query = query.to_ascii_lowercase();
    query
        .split(',')
        .map(single)
        .max()
        .unwrap_or(Scope::Sometimes)
}

#[derive(Debug)]
struct Rule {
    selector: Vec<Compound>,
    specificity: (usize, usize, usize),
    declarations: Rc<[Declaration]>,
}

/// The rules of a message's `<style>` elements that can hide or show text.
#[derive(Debug, Default)]
pub struct Sheet {
    rules: Vec<Rule>,
    /// Rules by the last part of their selector.
    index: HashMap<String, Vec<usize>>,
    steps: Cell<usize>,
}

/// Importance, inline or not, specificity, position.
type Rank = (bool, bool, (usize, usize, usize), usize);

impl Sheet {
    /// Expects the output of `css::stylesheet`.
    pub fn new(css: &str) -> Self {
        let mut sheet = Self::default();
        sheet.read(&mut Parser::new(css), Scope::Always);
        sheet
    }

    fn read(&mut self, p: &mut Parser, around: Scope) {
        loop {
            p.skip_whitespace();
            let start = p.state();
            let at_rule = match p.next() {
                Err(_) => return,
                Ok(Token::AtKeyword(name)) => Some(name.eq_ignore_ascii_case("media")),
                Ok(_) => {
                    p.reset(&start);
                    None
                }
            };
            let mut query = Scope::Sometimes;
            let mut selectors = Vec::new();
            let _ = p.parse_until_before(Delimiter::CurlyBracketBlock, |p| {
                if at_rule.is_some() {
                    let from = p.position();
                    while p.next().is_ok() {}
                    query = scope(p.slice_from(from));
                    return Ok::<_, ParseError<()>>(());
                }
                loop {
                    selectors.extend(p.parse_until_before(Delimiter::Comma, selector));
                    if p.next().is_err() {
                        return Ok(());
                    }
                }
            });
            if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
                continue;
            }
            let _ = p.parse_nested_block(|p| {
                match at_rule {
                    Some(true) if query > Scope::Sometimes => self.read(p, query.min(around)),
                    Some(_) => {}
                    None => self.add(selectors, declarations(p), around),
                }
                Ok::<_, ParseError<()>>(())
            });
        }
    }

    fn add(&mut self, selectors: Vec<Vec<Compound>>, mut found: Vec<Declaration>, scope: Scope) {
        found.retain(|d| scope == Scope::Always || !d.hides());
        if found.is_empty() {
            return;
        }
        let declarations: Rc<[Declaration]> = found.into();
        for selector in selectors {
            let Some(last) = selector.last() else {
                continue;
            };
            let sum = |count: fn(&Compound) -> usize| selector.iter().map(count).sum();
            let specificity = (
                sum(|c| c.ids.len()),
                sum(|c| c.classes.len() + c.attributes.len()),
                sum(|c| usize::from(c.name.is_some())),
            );
            self.index
                .entry(last.key())
                .or_default()
                .push(self.rules.len());
            self.rules.push(Rule {
                selector,
                specificity,
                declarations: Rc::clone(&declarations),
            });
        }
    }

    /// False once the budget is used up.
    fn spend(&self, steps: usize) -> bool {
        self.steps.set(self.steps.get().saturating_add(steps));
        self.steps.get() <= MAX_STEPS
    }

    fn matches(&self, selector: &[Compound], element: &Element, above: &[Element]) -> bool {
        let Some((last, rest)) = selector.split_last() else {
            return true;
        };
        if !self.spend(last.cost(element)) || !last.matches(element) {
            return false;
        }
        if rest.is_empty() {
            return true;
        }
        if last.child {
            return above
                .split_last()
                .is_some_and(|(parent, above)| self.matches(rest, parent, above));
        }
        (0..above.len())
            .rev()
            .any(|i| self.matches(rest, &above[i], &above[..i]))
    }

    /// The outermost elements of the page a message is shown in.
    pub fn page(&self) -> Vec<Element> {
        let mut path = Vec::new();
        for name in ["html", "body"] {
            let mut element = Element::new(name, Vec::new());
            element.view = self.view(&element, &path);
            path.push(element);
        }
        path
    }

    /// The element a start tag opens below `path`.
    pub fn element(&self, tag: &Tag, path: &[Element]) -> Element {
        let attributes = tag
            .attrs
            .iter()
            // The reader takes links apart, so rules cannot see where they go.
            .filter(|a| !matches!(&*a.name.local, "href" | "data-remote-src"))
            .map(|a| (a.name.local.to_string(), a.value.to_string()))
            .collect();
        let mut element = Element::new(&tag.name, attributes);
        element.view = self.view(&element, path);
        element
    }

    fn view(&self, element: &Element, path: &[Element]) -> View {
        let parent = path.last().map(|parent| parent.view).unwrap_or_default();
        if parent.gone || !self.spend(1) {
            // Text nobody could check is left out.
            return View {
                gone: true,
                ..parent
            };
        }
        let mut slots: [Option<(Rank, Value)>; SLOTS] = [None; SLOTS];
        let mut set = |d: &Declaration, inline, specificity, position| {
            let rank = (d.important, inline, specificity, position);
            let slot = &mut slots[d.slot as usize];
            if slot.is_none_or(|(old, _)| old <= rank) {
                *slot = Some((rank, d.value));
            }
        };

        let hint = |slot, value| Declaration {
            slot,
            value,
            important: false,
        };
        if element.attribute("hidden").is_some() {
            let hidden = hint(Slot::Display, Value::Display(Display::None));
            set(&hidden, false, (0, 0, 0), 0);
        }
        if element.name == "font" && element.attribute("size").is_some() {
            let size = hint(Slot::Font, Value::Pixels(BASE_FONT));
            set(&size, false, (0, 0, 0), 0);
        }
        let keys = element
            .classes
            .iter()
            .map(|class| format!(".{class}"))
            .chain([
                format!("#{}", element.id),
                element.name.clone(),
                "*".to_string(),
            ]);
        for key in keys {
            for &i in self.index.get(&key).into_iter().flatten() {
                let rule = &self.rules[i];
                if self.matches(&rule.selector, element, path) {
                    self.spend(rule.declarations.len());
                    for d in rule.declarations.iter() {
                        set(d, false, rule.specificity, i + 1);
                    }
                }
            }
        }
        if let Some(style) = element.attribute("style") {
            for d in declarations(&mut Parser::new(style)) {
                set(&d, true, (0, 0, 0), 0);
            }
        }

        let get = |slot: Slot| slots[slot as usize].map(|(_, value)| value);
        let flag = |slot| get(slot) == Some(Value::Flag(true));
        let pixels = |slot| match get(slot) {
            Some(Value::Pixels(pixels)) => Some(pixels),
            _ => None,
        };
        let display = match get(Slot::Display) {
            Some(Value::Display(display)) => display,
            _ if INLINE.contains(&&*element.name) => Display::Inline,
            _ if GROWING.contains(&&*element.name) => Display::Table,
            _ => Display::Block,
        };
        let tiny = |slot| pixels(slot).is_some_and(|p| p <= UNREADABLE);
        let room = |slot| match get(slot) {
            Some(Value::Flexible) => f32::MAX,
            _ => pixels(slot).unwrap_or_default(),
        };
        // Content runs on into the padding behind it, which is not cut off.
        let narrow = (tiny(Slot::Width) || tiny(Slot::MaxWidth))
            && room(Slot::MinWidth) <= UNREADABLE
            && room(Slot::PaddingLeft).max(room(Slot::PaddingRight)) <= LETTERS;
        // The reader's own style gives the body its natural height.
        let height = tiny(Slot::Height) && element.name != "body";
        let low = (height || tiny(Slot::MaxHeight))
            && room(Slot::MinHeight) <= UNREADABLE
            && room(Slot::PaddingBottom) <= LINE;
        let small = narrow || low;
        let is_box = match display {
            // What this would cut off is up to the window.
            _ if element.name == "html" => false,
            Display::Block | Display::Flex => true,
            // Sizes do not apply to these unless something makes them a block.
            Display::Inline => flag(Slot::Float) || parent.flex,
            Display::Table if element.name != "table" && get(Slot::Display).is_none() => {
                // A cell can be squeezed to nothing, if nothing asks for more.
                let squeezed = matches!(&*element.name, "td" | "th")
                    && tiny(Slot::MaxWidth)
                    && (get(Slot::Width).is_none() || tiny(Slot::Width))
                    && element.attribute("width").is_none();
                flag(Slot::Float) || (squeezed && narrow)
            }
            Display::Table | Display::None => false,
        };
        let clips = flag(Slot::OverflowX) || flag(Slot::OverflowY);
        let opacity = match get(Slot::Opacity) {
            Some(Value::Factor(opacity)) => parent.opacity * opacity,
            _ => parent.opacity,
        };
        View {
            gone: display == Display::None
                || opacity <= FAINT
                || (is_box && small && clips)
                || !self.spend(0),
            invisible: match get(Slot::Visibility) {
                Some(Value::Flag(visible)) => !visible,
                _ => parent.invisible,
            },
            font: match get(Slot::Font) {
                Some(Value::Pixels(pixels)) => pixels,
                Some(Value::Factor(factor)) => parent.font * factor,
                _ => parent.font,
            },
            opacity,
            flex: display == Display::Flex,
            small,
        }
    }
}

/// How an element appears.
#[derive(Debug, Clone, Copy)]
pub struct View {
    /// Nothing inside it can be seen, whatever its own style.
    pub gone: bool,
    /// `visibility:hidden`, which elements inside can undo.
    invisible: bool,
    font: f32,
    opacity: f32,
    flex: bool,
    /// Given a width or height of next to nothing.
    small: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            gone: false,
            invisible: false,
            font: BASE_FONT,
            opacity: 1.0,
            flex: false,
            small: false,
        }
    }
}

impl View {
    /// Whether text directly inside can be read.
    pub fn shows_text(&self) -> bool {
        !self.gone && !self.invisible && self.font > UNREADABLE
    }

    /// Whether an image with this view can be seen.
    pub fn shows_image(&self) -> bool {
        !self.gone && !self.invisible && !self.small
    }
}

#[derive(Debug)]
pub struct Element {
    name: String,
    id: String,
    classes: Vec<String>,
    attributes: Vec<(String, String)>,
    /// Length of all attributes.
    size: usize,
    pub view: View,
}

impl Element {
    fn new(name: &str, attributes: Vec<(String, String)>) -> Self {
        let mut element = Self {
            name: name.to_string(),
            id: String::new(),
            classes: Vec::new(),
            size: attributes.iter().map(|(_, value)| value.len()).sum(),
            attributes,
            view: View::default(),
        };
        element.id = element.attribute("id").unwrap_or_default().to_string();
        let mut classes: Vec<String> = element
            .attribute("class")
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(str::to_string)
            .collect();
        classes.sort_unstable();
        classes.dedup();
        element.classes = classes;
        element
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_queries() {
        for (query, want) in [
            ("screen", Scope::Always),
            ("only screen", Scope::Always),
            ("not print", Scope::Always),
            ("all and (min-width:1px)", Scope::Always),
            ("(max-width: 99999px)", Scope::Always),
            ("only screen and (min-width: 480px)", Scope::Wide),
            ("only screen and (min-width:30em)", Scope::Wide),
            ("print, screen", Scope::Always),
            ("print", Scope::Sometimes),
            ("not screen", Scope::Sometimes),
            ("only screen and (max-width:600px)", Scope::Sometimes),
            ("screen and (min-width:9999px)", Scope::Sometimes),
            ("(min-width:480px) and (max-width:600px)", Scope::Sometimes),
            ("(prefers-color-scheme: dark)", Scope::Sometimes),
        ] {
            assert_eq!(scope(query), want, "{query}");
        }
    }

    #[test]
    fn font_shorthands() {
        for (css, want) in [
            ("font:0/0 a", Some(Value::Pixels(0.0))),
            ("font:italic 700 0px/1 Arial", Some(Value::Pixels(0.0))),
            ("font:700 16px 'Some Font'", Some(Value::Pixels(16.0))),
            ("font:bold 120% serif", Some(Value::Factor(1.2))),
            // Without a family browsers ignore it.
            ("font:0", None),
            ("font-size:12", None),
            ("font-size:-1px", None),
        ] {
            let found = declarations(&mut Parser::new(css));
            assert_eq!(found.first().map(|d| d.value), want, "{css}");
        }
    }
}
