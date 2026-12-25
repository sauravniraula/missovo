//! CSS filtering. The input is tokenised, checked against allowlists and written
//! out again from the tokens, so escapes and comments cannot hide anything.

use cssparser::{Delimiter, ParseError, Parser, ToCss, Token, TokenSerializationType};

type Css<T> = Result<T, ParseError<()>>;

const MAX_NESTING: usize = 8;
/// Longest distance in pixels content may be pulled or painted out of place.
const MAX_ESCAPE: f32 = 50.0;

const PROPERTIES: &[&str] = &[
    "aspect-ratio",
    "box-shadow",
    "box-sizing",
    "caption-side",
    "clear",
    "color",
    "color-scheme",
    "column-gap",
    "column-count",
    "column-width",
    "columns",
    "content",
    "cursor",
    "direction",
    "display",
    "empty-cells",
    "float",
    "gap",
    "height",
    "hyphens",
    "letter-spacing",
    "line-break",
    "line-height",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "object-fit",
    "object-position",
    "opacity",
    "order",
    "orphans",
    "position",
    "quotes",
    "row-gap",
    "tab-size",
    "table-layout",
    "unicode-bidi",
    "vertical-align",
    "visibility",
    "white-space",
    "widows",
    "width",
    "word-break",
    "word-spacing",
    "word-wrap",
    "writing-mode",
    "-ms-text-size-adjust",
    "-webkit-text-size-adjust",
    "-webkit-font-smoothing",
];

const PROPERTY_FAMILIES: &[&str] = &[
    "align",
    "background",
    "border",
    "flex",
    "font",
    "grid",
    "justify",
    "list-style",
    "margin",
    "overflow",
    "padding",
    "text",
];

/// Functions that load, or could load, an image. Replaced with `none`.
const IMAGE_FUNCTIONS: &[&str] = &[
    "src",
    "image",
    "image-set",
    "-webkit-image-set",
    "cross-fade",
    "-webkit-cross-fade",
    "element",
    "-moz-element",
    "paint",
];

const VALUE_FUNCTIONS: &[&str] = &[
    "rgb",
    "rgba",
    "hsl",
    "hsla",
    "hwb",
    "lab",
    "lch",
    "oklab",
    "oklch",
    "color",
    "color-mix",
    "light-dark",
    "linear-gradient",
    "radial-gradient",
    "conic-gradient",
    "repeating-linear-gradient",
    "repeating-radial-gradient",
    "counter",
    "counters",
    "minmax",
    "repeat",
    "fit-content",
];

const MATH_FUNCTIONS: &[&str] = &["calc", "min", "max", "clamp"];

fn reject<T>() -> Css<T> {
    Err(ParseError::unexpected_token())
}

fn allowed_property(name: &str) -> bool {
    if name.starts_with("border-image") {
        return false;
    }
    PROPERTIES.contains(&name)
        || PROPERTY_FAMILIES.iter().any(|family| {
            name.strip_prefix(family)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
}

/// Properties that can move or paint content outside its own box.
fn moves_content(name: &str) -> bool {
    name.starts_with("margin")
        || name.ends_with("-spacing")
        || matches!(
            name,
            "text-indent"
                | "vertical-align"
                | "box-shadow"
                | "text-shadow"
                | "text-underline-offset"
        )
}

/// Whether strings in the value are names. In `content`, `quotes`, `list-style`
/// and the like they are text to show, which the document does not contain: a
/// link could show another address than the one the reader checks.
fn takes_names(property: &str) -> bool {
    property.starts_with("font") || property.starts_with("grid")
}

/// An image that needs no network: `cid:` or a raster `data:` URL.
pub fn local_image(url: &str) -> Option<String> {
    let url: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    if let Some((scheme, id)) = url.split_once(':')
        && scheme.eq_ignore_ascii_case("cid")
        && !id.is_empty()
    {
        return Some(format!("cid:{id}"));
    }
    let (kind, data) = url.split_once(',')?;
    let kind = kind.to_ascii_lowercase();
    let subtype = kind.strip_prefix("data:image/")?.split(';').next()?;
    let raster = matches!(subtype, "png" | "jpeg" | "jpg" | "gif" | "webp");
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"+/=-_.~%".contains(&b);
    (raster && data.bytes().all(plain)).then(|| format!("{kind},{data}"))
}

fn push_url(url: &str, out: &mut String) {
    match local_image(url) {
        Some(url) => {
            out.push_str("url(");
            let _ = Token::QuotedString(url.into()).to_css(out);
            out.push(')');
        }
        None => out.push_str("none"),
    }
}

/// Roughly how many pixels a length is.
pub fn pixels(value: f32, unit: &str) -> f32 {
    value
        * match unit.to_ascii_lowercase().as_str() {
            "px" => 1.0,
            "pt" => 4.0 / 3.0,
            "pc" | "em" | "rem" | "ex" | "ch" => 16.0,
            "in" => 96.0,
            "cm" => 38.0,
            "mm" | "q" => 3.8,
            _ => 10.0,
        }
}

fn check_length(property: &str, value: f32, unit: Option<&str>) -> Css<()> {
    if !value.is_finite() {
        return reject();
    }
    let Some(unit) = unit else { return Ok(()) };
    if property.starts_with("background") || property == "object-position" {
        return Ok(());
    }
    let pixels = pixels(value, unit);
    if pixels < -MAX_ESCAPE || (property.ends_with("shadow") && pixels > MAX_ESCAPE) {
        return reject();
    }
    Ok(())
}

/// Copies one property value, or one function's arguments, token by token.
fn value(p: &mut Parser, property: &str, depth: usize, out: &mut String) -> Css<()> {
    let mut previous = TokenSerializationType::Nothing;
    while let Ok(token) = p.next_including_whitespace() {
        let token = token.clone();
        let kind = token.serialization_type();
        if previous.needs_separator_when_before(kind) {
            out.push(' ');
        }
        previous = kind;
        match &token {
            Token::WhiteSpace(_) => {
                if !out.is_empty() && !out.ends_with([' ', '(']) {
                    out.push(' ');
                }
            }
            Token::UnquotedUrl(url) => {
                push_url(url, out);
                previous = TokenSerializationType::Nothing;
            }
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                previous = TokenSerializationType::Nothing;
                if name == "url" {
                    let url = p.parse_nested_block(|p| -> Css<String> {
                        Ok(p.expect_string()?.to_string())
                    });
                    push_url(&url.unwrap_or_default(), out);
                } else if IMAGE_FUNCTIONS.contains(&name.as_str()) {
                    out.push_str("none");
                } else if VALUE_FUNCTIONS.contains(&name.as_str())
                    || (MATH_FUNCTIONS.contains(&name.as_str()) && !moves_content(property))
                {
                    out.push_str(&name);
                    nested(p, property, depth, out)?;
                } else {
                    return reject();
                }
            }
            Token::ParenthesisBlock => {
                nested(p, property, depth, out)?;
                previous = TokenSerializationType::Nothing;
            }
            Token::Number { value, .. } => {
                check_length(property, *value, None)?;
                let _ = token.to_css(out);
            }
            Token::Percentage { unit_value, .. } => {
                check_length(property, *unit_value * 100.0, Some("%"))?;
                let _ = token.to_css(out);
            }
            Token::Dimension { value, unit, .. } => {
                check_length(property, *value, Some(unit))?;
                let _ = token.to_css(out);
            }
            Token::QuotedString(text) if !text.is_empty() && !takes_names(property) => {
                return reject();
            }
            Token::Ident(_)
            | Token::Hash(_)
            | Token::IDHash(_)
            | Token::QuotedString(_)
            | Token::Comma
            | Token::Delim('+' | '-' | '*' | '/' | '!') => {
                let _ = token.to_css(out);
            }
            _ => return reject(),
        }
    }
    Ok(())
}

fn nested(p: &mut Parser, property: &str, depth: usize, out: &mut String) -> Css<()> {
    if depth >= MAX_NESTING {
        return reject();
    }
    out.push('(');
    p.parse_nested_block(|p| value(p, property, depth + 1, out))?;
    out.push(')');
    Ok(())
}

fn declaration(p: &mut Parser, property: &str) -> Css<String> {
    p.expect_colon()?;
    if !allowed_property(property) {
        return reject();
    }
    let mut out = String::new();
    value(p, property, 0, &mut out)?;
    let out = out.trim_end();
    if out.is_empty() {
        return reject();
    }
    let keywords: &[&str] = match property {
        "position" => &["static", "relative"],
        "content" => &["none", "normal", "\"\""],
        _ => return Ok(out.to_string()),
    };
    let keyword = out.split('!').next().unwrap_or_default().trim();
    if !keywords.contains(&keyword.to_ascii_lowercase().as_str()) {
        return reject();
    }
    Ok(out.to_string())
}

/// What a block does to move its content off the screen.
#[derive(Default)]
struct Away {
    /// `left` and the like only work on positioned elements.
    positioned: bool,
    offset: bool,
    moved: bool,
    important: bool,
}

impl Away {
    /// Reads the value after a property name.
    fn look(&mut self, p: &mut Parser, property: &str) -> Css<()> {
        p.expect_colon()?;
        let mut far = Vec::new();
        while let Ok(token) = p.next() {
            match token.clone() {
                Token::Ident(word) if property == "position" => {
                    self.positioned = !word.eq_ignore_ascii_case("static");
                }
                Token::Delim('!') => {
                    self.important = true;
                    break;
                }
                Token::Function(_) | Token::ParenthesisBlock => {
                    far.push(p.parse_nested_block(|p| -> Css<bool> {
                        let mut found = false;
                        while let Ok(token) = p.next() {
                            found |= is_far(token);
                        }
                        Ok(found)
                    })?);
                }
                token => far.push(is_far(&token)),
            }
        }
        let any = far.contains(&true);
        match property {
            "left" | "right" | "top" | "bottom" => self.offset |= any,
            _ if property.starts_with("inset") => self.offset |= any,
            "text-indent" | "margin-left" | "margin-top" | "transform" | "translate" => {
                self.moved |= any;
            }
            // Only up and to the left: a large negative margin below or to the
            // right is how columns get the same height.
            "margin" => {
                let left = far.get(3).or(far.get(1)).or(far.first());
                self.moved |= far.first() == Some(&true) || left == Some(&true);
            }
            _ => {}
        }
        Ok(())
    }
}

fn is_far(token: &Token) -> bool {
    match token {
        Token::Dimension { value, unit, .. } => {
            let screens = matches!(
                unit.to_ascii_lowercase().as_str(),
                "vw" | "vh" | "vmin" | "vmax"
            );
            pixels(*value, unit) <= if screens { -1000.0 } else { -900.0 }
        }
        Token::Percentage { unit_value, .. } => *unit_value <= -5.0,
        _ => false,
    }
}

/// The allowed declarations of a block. Those that would move content far off
/// the screen are not allowed, so such a block hides its content instead.
/// Otherwise text meant to stay unseen would turn up in the message.
fn block(p: &mut Parser) -> String {
    let start = p.state();
    let mut away = Away::default();
    loop {
        let property = match p.next() {
            Err(_) => break,
            Ok(Token::Ident(name)) => name.to_ascii_lowercase(),
            Ok(_) => continue,
        };
        let _ = p.parse_until_after(Delimiter::Semicolon, |p| away.look(p, &property));
    }
    p.reset(&start);
    let mut out = declaration_list(p);
    if away.moved || (away.offset && away.positioned) {
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str("display:none");
        if away.important {
            out.push_str("!important");
        }
    }
    out
}

fn declaration_list(p: &mut Parser) -> String {
    let mut out = String::new();
    loop {
        let property = match p.next() {
            Err(_) => return out,
            Ok(Token::Semicolon) => continue,
            Ok(Token::Ident(name)) => name.to_ascii_lowercase(),
            // Never allowed, so what follows is skipped up to the semicolon.
            Ok(_) => String::new(),
        };
        let value = p.parse_until_after(Delimiter::Semicolon, |p| declaration(p, &property));
        if let Ok(value) = value {
            if !out.is_empty() {
                out.push(';');
            }
            out.push_str(&property);
            out.push(':');
            out.push_str(&value);
        }
    }
}

/// Copies a selector or a media query.
fn prelude(p: &mut Parser, depth: usize, out: &mut String) -> Css<()> {
    if depth > MAX_NESTING {
        return reject();
    }
    let mut previous = TokenSerializationType::Nothing;
    while let Ok(token) = p.next_including_whitespace() {
        let token = token.clone();
        let kind = token.serialization_type();
        if previous.needs_separator_when_before(kind) {
            out.push(' ');
        }
        previous = kind;
        let close = match &token {
            Token::WhiteSpace(_) => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                continue;
            }
            Token::Function(_) | Token::ParenthesisBlock => ')',
            Token::SquareBracketBlock => ']',
            Token::Ident(_)
            | Token::Hash(_)
            | Token::IDHash(_)
            | Token::QuotedString(_)
            | Token::Number { .. }
            | Token::Percentage { .. }
            | Token::Dimension { .. }
            | Token::Colon
            | Token::Comma
            | Token::IncludeMatch
            | Token::DashMatch
            | Token::PrefixMatch
            | Token::SuffixMatch
            | Token::SubstringMatch
            | Token::Delim('.' | '*' | '>' | '+' | '~' | '|' | '=' | '/') => {
                let _ = token.to_css(out);
                continue;
            }
            _ => return reject(),
        };
        let _ = token.to_css(out);
        p.parse_nested_block(|p| prelude(p, depth + 1, out))?;
        out.push(close);
        previous = TokenSerializationType::Nothing;
    }
    Ok(())
}

fn whole_prelude(p: &mut Parser) -> Css<String> {
    let mut out = String::new();
    prelude(p, 0, &mut out)?;
    Ok(out.trim_end().to_string())
}

fn rule_list(p: &mut Parser, depth: usize, out: &mut String) {
    loop {
        p.skip_whitespace();
        let start = p.state();
        let at_rule = match p.next() {
            Err(_) => return,
            Ok(Token::CDO | Token::CDC) => continue,
            Ok(Token::AtKeyword(name)) => Some(name.to_ascii_lowercase()),
            Ok(_) => {
                p.reset(&start);
                None
            }
        };
        let stop = match at_rule {
            Some(_) => Delimiter::Semicolon | Delimiter::CurlyBracketBlock,
            None => Delimiter::CurlyBracketBlock,
        };
        let head = p.parse_until_before(stop, whole_prelude);
        if !matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
            continue;
        }
        let mut body = String::new();
        // @import, @font-face, @namespace, @keyframes and the rest are dropped.
        let keep = at_rule.as_deref().is_none_or(|name| name == "media");
        if let (true, Ok(head)) = (keep, head) {
            let _ = p.parse_nested_block(|p| -> Css<()> {
                if at_rule.is_none() {
                    body = block(p);
                } else if depth < MAX_NESTING {
                    rule_list(p, depth + 1, &mut body);
                }
                Ok(())
            });
            if !body.is_empty() && !head.is_empty() {
                if at_rule.is_some() {
                    out.push_str("@media ");
                }
                out.push_str(&head);
                out.push('{');
                out.push_str(&body);
                out.push_str("}\n");
            }
        }
    }
}

/// Filters a list of declarations.
pub fn declarations(css: &str) -> String {
    declaration_list(&mut Parser::new(css))
}

/// Filters the value of a `style` attribute.
pub fn inline(css: &str) -> String {
    block(&mut Parser::new(css))
}

/// Filters the content of a `<style>` element. The result has no `<` in it, so
/// it cannot end the element.
pub fn stylesheet(css: &str) -> String {
    let mut out = String::new();
    rule_list(&mut Parser::new(css), 0, &mut out);
    out.replace('<', "\\3c ")
}

/// Filters the value of a `media` attribute. Like a style sheet, the result has
/// no `<` in it.
pub fn media(query: &str) -> Option<String> {
    whole_prelude(&mut Parser::new(query))
        .ok()
        .filter(|q| !q.is_empty())
        .map(|q| q.replace('<', "\\3c "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_ordinary_mail_css() {
        assert_eq!(
            declarations("color: #FF0000; margin:0 auto!important; FONT-family:'Segoe UI', Arial"),
            "color:#FF0000;margin:0 auto!important;font-family:\"Segoe UI\", Arial"
        );
        assert_eq!(
            declarations("margin-left:-5.4pt;width:calc(100% - 20px)"),
            "margin-left:-5.4pt;width:calc(100% - 20px)"
        );
        assert_eq!(
            stylesheet(
                "<!-- .a > p, td[class=\"x\"]:hover{color:red}\n@media only screen and (max-width:600px){.b{width:100%!important}} -->"
            ),
            ".a > p, td[class=\"x\"]:hover{color:red}\n@media only screen and (max-width:600px){.b{width:100%!important}\n}\n"
        );
    }

    #[test]
    fn remote_references_become_none() {
        for css in [
            "background:#fff url(http://t.example/a.png) no-repeat",
            "background:#fff url( 'http://t.example/a.png' ) no-repeat",
            "background:#fff u\\72l(http://t.example/a.png) no-repeat",
            "background:#fff \\75 \\72 \\6c (\"//t.example/a.png\") no-repeat",
            "background:#fff UR/**/L(x) url(//t.example) no-repeat",
            "back/**/ground:x; background:#fff/**/image-set('http://t.example/a' 1x) no-repeat",
            "background:#fff src(\"http://t.example\") no-repeat",
            "background:#fff url(data:image/svg+xml,<svg/>) no-repeat",
        ] {
            let out = declarations(css);
            assert!(!out.contains("t.example") && !out.contains("svg"), "{out}");
            assert!(
                out.is_empty() || out == "background:#fff none no-repeat",
                "{out}"
            );
        }
        assert_eq!(
            declarations("background:url(cid:logo@x)"),
            "background:url(\"cid:logo@x\")"
        );
        assert_eq!(
            declarations("background-image:url(data:image/png;base64,AAAA)"),
            "background-image:url(\"data:image/png;base64,AAAA\")"
        );
    }

    #[test]
    fn overlays_are_dropped() {
        for css in [
            "position:fixed",
            "position:absolute!important",
            "position:sticky",
            "p\\6f sition:fi\\78 ed",
            "position:/**/fixed",
            "position:var(--p)",
            "--p:fixed",
            "top:0",
            "inset:0",
            "z-index:9999",
            "transform:translate(-100vw)",
            "margin-top:-5000px",
            "margin:calc(0px - 5000px)",
            "margin:-100%",
            "margin-left:-100vw",
            "box-shadow:0 0 0 9999px red",
            "text-shadow:0 9999px red",
            "outline:9999px solid red",
            "text-indent:-9999px",
            "behavior:url(x.htc)",
            "-moz-binding:url(x)",
            "width:expression(alert(1))",
            "animation:x 1s",
            "margin:1e99px",
        ] {
            assert_eq!(declarations(css), "", "{css}");
        }
        assert_eq!(
            declarations("position:Relative;color:red"),
            "position:Relative;color:red"
        );
    }

    #[test]
    fn generated_text_is_dropped() {
        for css in [
            "content:\"https://paypal.com\"",
            "content:'https://paypal.com'!important",
            "CONTENT:\"x\"",
            "c\\6fntent:\"x\"",
            "\\63 ontent:\"x\"",
            "\\000063\\00006fntent:'x'",
            "con/**/tent:\"x\";content/**/:/**/\"x\"",
            "content:\"\" \"x\"",
            "content:\"\" / \"x\"",
            "content:\"\\70 aypal\"",
            "content:\" \"",
            "content:x",
            "content:counter(x)",
            "content:counter(x, \"paypal.com\")",
            "content:open-quote",
            "content:attr(title)",
            "content:url(cid:a)",
            "content:var(--x)",
            // Other ways to the same end.
            "quotes:\"https://paypal.com\" \"\"",
            "list-style:\"https://paypal.com\" inside",
            "list-style-type:'https://paypal.com'",
            "text-overflow:\"paypal.com\"",
        ] {
            assert_eq!(declarations(css), "", "{css}");
            assert_eq!(stylesheet(&format!("a::before{{{css}}}")), "", "{css}");
        }
        for (css, want) in [
            ("content:''", "content:\"\""),
            ("content:\"\" !important", "content:\"\" !important"),
            ("content:none", "content:none"),
            ("c\\6fntent:Normal", "content:Normal"),
            ("quotes:none", "quotes:none"),
            ("list-style:none inside", "list-style:none inside"),
            ("grid-template-areas:\"a b\"", "grid-template-areas:\"a b\""),
        ] {
            assert_eq!(declarations(css), want);
        }
    }

    #[test]
    fn content_moved_off_the_screen_is_hidden() {
        for css in [
            "text-indent:-9999px",
            "text-indent:-999em",
            "position:absolute;left:-9999px",
            "left:-10000px;position:absolute",
            "position:fixed;top:-100vh",
            "position:absolute;inset:-5000px auto auto 0",
            "margin-left:-9999px",
            "margin:-9999px 0 0",
            "margin:0 0 0 -9999px",
            "transform:translateX(-9999px)",
            "t\\65xt-indent:-9999px",
        ] {
            let out = inline(css);
            assert_eq!(out.split(';').next_back(), Some("display:none"), "{css}");
            assert_eq!(inline(&out), out);
        }
        assert_eq!(
            inline("display:block!important;text-indent:-9999px"),
            "display:block!important;display:none!important"
        );
        for css in [
            "left:-9999px",
            "position:static;left:-9999px",
            "position:absolute;left:-20px",
            "text-indent:-18pt;margin-left:36pt",
            "margin-bottom:-9999px;padding-bottom:9999px",
            "margin:0 0 -9999px",
            "margin-left:-100%;float:left",
            "background-position:-9999px 0",
        ] {
            assert!(!inline(css).contains("none"), "{css}");
        }
    }

    #[test]
    fn at_rules_are_dropped() {
        for css in [
            "@import url(http://t.example/a.css);",
            "@import 'http://t.example/a.css' screen;",
            "@\\69mport \"http://t.example/a.css\";",
            "@font-face{font-family:x;src:url(http://t.example/f)}",
            "@namespace url(http://t.example);",
            "@keyframes x{to{color:red}}",
            "@supports (color:red){a{color:red}}",
        ] {
            assert_eq!(
                stylesheet(&format!("{css} p{{color:red}}")),
                "p{color:red}\n",
                "{css}"
            );
        }
    }

    #[test]
    fn output_cannot_close_the_style_element() {
        let out = stylesheet(
            "p{font-family:\"</style><img src=x onerror=alert(1)>\"} a[title=\"</style>\"]{color:red}",
        );
        assert!(!out.contains('<'), "{out}");
        assert_eq!(out.lines().count(), 2, "{out}");
    }

    #[test]
    fn filtering_is_stable() {
        for css in [
            "color:red;background:url(x) , url('cid:a\"b')",
            "content:'';font:12px/1.5 '\\201C \\a  x', \"A B\"",
            "width:calc((1px + 2px)*3);color:#abc",
            "a:b;;;{};color:\\72 ed",
        ] {
            let once = declarations(css);
            assert_eq!(declarations(&once), once);
        }
    }

    #[test]
    fn deep_nesting_is_harmless() {
        for open in ["(", "calc(", "[", "{", "@media x{", ":not("] {
            let css = open.repeat(50_000);
            stylesheet(&css);
            declarations(&format!("width:{css}"));
        }
    }
}
