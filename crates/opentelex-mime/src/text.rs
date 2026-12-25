//! Plain-text helpers: cleaning untrusted strings, format=flowed and text to HTML.

use linkify::{LinkFinder, LinkKind};

/// Deeper quoting than this is shown as literal `>` characters.
pub const MAX_QUOTE: usize = 20;
const MAX_FILENAME: usize = 200;
const FLOW_WIDTH: usize = 72;

fn is_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Characters that can make text display in another order than it is stored.
fn is_bidi(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// One line without control characters, with runs of white space collapsed.
pub fn clean_line(s: &str) -> String {
    let spaced: String = s
        .chars()
        .map(|c| if is_control(c) { ' ' } else { c })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Like `clean_line`, for names that must not be able to look like another one.
pub fn clean_name(s: &str) -> String {
    clean_line(&s.chars().filter(|c| !is_bidi(*c)).collect::<String>())
}

/// Copies of ASCII that no font shows, apart from their use in a few flags.
fn is_tag(c: char) -> bool {
    matches!(c, '\u{E0000}'..='\u{E007F}')
}

/// Characters without a glyph, e.g. the padding used after preview lines.
pub fn is_invisible(c: char) -> bool {
    is_tag(c)
        || matches!(
            c,
            '\u{200b}' | '\u{feff}' | '\u{ad}' | '\u{34f}' | '\u{2060}'
        )
}

/// Whether two versions of a text say the same, whatever their layout and quoting.
pub fn same(a: &str, b: &str) -> bool {
    fn letters(s: &str) -> impl Iterator<Item = char> {
        s.chars().filter(|c| {
            !c.is_whitespace()
                && !c.is_control()
                && !is_invisible(*c)
                && !matches!(c, '>' | '\u{200c}' | '\u{200d}')
        })
    }
    letters(a).eq(letters(b))
}

/// Body text with `\n` line endings and no control characters.
pub fn tidy(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s: String = s
        .chars()
        .filter(|c| (!c.is_control() && !is_tag(*c)) || matches!(c, '\n' | '\t'))
        .collect();
    s.trim_start_matches('\n').trim_end().to_string()
}

/// The last path component, safe to use as a file name. Empty when nothing is left.
pub fn filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !is_control(*c) && !is_bidi(*c))
        .collect();
    let base = cleaned.rsplit(['/', '\\']).next().unwrap_or_default();
    let base: String = base
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let base = base.trim().trim_end_matches(['.', ' ']);
    if base.len() <= MAX_FILENAME {
        return base.to_string();
    }
    let ext = match base.rfind('.') {
        Some(dot) if base.len() - dot <= 20 => &base[dot..],
        _ => "",
    };
    let stem = truncate(&base[..base.len() - ext.len()], MAX_FILENAME - ext.len());
    format!("{stem}{ext}")
}

/// At most `max` bytes, cut at a character boundary.
pub fn truncate(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

/// Splits leading `>` marks, with or without spaces between them, from a line.
fn split_quote(line: &str) -> (usize, &str) {
    let (mut depth, mut rest) = (0, line);
    while depth < MAX_QUOTE {
        let Some(after) = rest.strip_prefix('>') else {
            break;
        };
        depth += 1;
        rest = after;
        // "> > text" is depth two, ">  text" is depth one and an indent.
        if let Some(spaced) = rest.strip_prefix(' ') {
            rest = spaced;
        }
    }
    (depth, rest)
}

/// Undoes format=flowed (RFC 3676). Expects `\n` or CRLF line endings.
pub fn unflow(s: &str, delsp: bool) -> String {
    let mut out = String::with_capacity(s.len());
    // Quote depth of the paragraph the next line may continue.
    let mut open: Option<usize> = None;
    for (i, line) in s.lines().enumerate() {
        let rest = line.trim_start_matches('>');
        let depth = line.len() - rest.len();
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        let signature = rest == "-- ";
        if open != Some(depth) || signature {
            if i > 0 {
                out.push('\n');
            }
            for _ in 0..depth {
                out.push('>');
            }
            if depth > 0 && !rest.is_empty() {
                out.push(' ');
            }
        }
        open = None;
        if rest.ends_with(' ') && !signature {
            open = Some(depth);
            out.push_str(if delsp { &rest[..rest.len() - 1] } else { rest });
        } else {
            out.push_str(rest);
        }
    }
    out
}

/// Encodes plain text as format=flowed with `\n` line endings.
pub fn flow(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 32);
    for line in s.lines() {
        let (depth, rest) = split_quote(line);
        let rest = if rest == "-- " {
            rest
        } else {
            rest.trim_end_matches(' ')
        };
        let width = FLOW_WIDTH.saturating_sub(depth + 1).max(20);
        let mut start = 0;
        loop {
            let (end, next) = wrap(&rest[start..], width);
            for _ in 0..depth {
                out.push('>');
            }
            let piece = &rest[start..start + end];
            let stuffed = piece.starts_with([' ', '>']) || piece.starts_with("From ");
            if stuffed || (depth > 0 && !piece.is_empty()) {
                out.push(' ');
            }
            out.push_str(piece);
            out.push('\n');
            match next {
                Some(next) => start += next,
                None => break,
            }
        }
    }
    out
}

/// Where to cut `s`: the end of the first line, including the space that marks
/// it as flowed, and the start of the next one.
fn wrap(s: &str, width: usize) -> (usize, Option<usize>) {
    if s == "-- " {
        return (s.len(), None);
    }
    let mut cut = None;
    for (count, (i, c)) in s.char_indices().enumerate() {
        if count >= width && cut.is_some() {
            break;
        }
        // Cut after the last space of a run, never inside the leading indent.
        if c == ' '
            && !s[i + 1..].starts_with(' ')
            && !s[..i].trim_start().is_empty()
            && &s[..=i] != "-- "
        {
            cut = Some(i + 1);
        }
        if count + 1 == width && s[i + c.len_utf8()..].is_empty() {
            return (s.len(), None);
        }
    }
    match cut {
        Some(cut) if s.chars().count() > width && cut < s.len() => (cut, Some(cut)),
        _ => (s.len(), None),
    }
}

pub fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\0' => {}
            c => out.push(c),
        }
    }
}

/// Escaped text that keeps its indentation and repeated spaces.
fn escape_spaced(s: &str, out: &mut String) {
    let mut spaced = String::with_capacity(s.len());
    let mut after_space = true;
    for c in s.chars() {
        match c {
            '\t' => spaced.push_str("\u{a0}\u{a0}\u{a0} "),
            ' ' if after_space => spaced.push('\u{a0}'),
            c => spaced.push(c),
        }
        after_space = matches!(c, ' ' | '\t');
    }
    escape(&spaced, out);
}

fn link_line(line: &str, finder: &LinkFinder, out: &mut String) {
    for span in finder.spans(line) {
        let text = span.as_str();
        let lower = truncate(text, 8).to_ascii_lowercase();
        let prefix = match span.kind() {
            Some(LinkKind::Url)
                if lower.starts_with("http://") || lower.starts_with("https://") =>
            {
                ""
            }
            Some(LinkKind::Email) => "mailto:",
            _ => {
                escape_spaced(text, out);
                continue;
            }
        };
        out.push_str("<a href=\"");
        out.push_str(prefix);
        escape(text, out);
        out.push_str("\" rel=\"noreferrer noopener\">");
        escape(text, out);
        out.push_str("</a>");
    }
}

/// Simple HTML for plain text: escaped, links clickable, quotes as blockquotes.
pub fn to_html(text: &str) -> String {
    let finder = LinkFinder::new();
    let mut out = String::from("<div>");
    let mut depth = 0;
    // True where a line break would add an unwanted empty line.
    let mut fresh = true;
    for line in text.lines() {
        let (quote, rest) = split_quote(line);
        while depth < quote {
            out.push_str("<blockquote type=\"cite\" style=\"margin:0 0 0 0.8ex;border-left:1px solid #ccc;padding-left:1ex\">");
            depth += 1;
            fresh = true;
        }
        while depth > quote {
            out.push_str("</blockquote>\n");
            depth -= 1;
            fresh = true;
        }
        if !fresh {
            out.push_str("<br>\n");
        }
        fresh = false;
        link_line(rest, &finder, &mut out);
    }
    for _ in 0..depth {
        out.push_str("</blockquote>");
    }
    out.push_str("</div>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_lose_paths_controls_and_overrides() {
        for (raw, want) in [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\me\\a.doc", "a.doc"),
            ("..", ""),
            ("a/..", ""),
            ("...", ""),
            ("/", ""),
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("a\r\nBcc: x\0.txt", "aBcc_ x.txt"),
            ("file.txt:stream", "file.txt_stream"),
            ("  name.txt. ", "name.txt"),
            ("résumé 日本.pdf", "résumé 日本.pdf"),
        ] {
            assert_eq!(filename(raw), want, "{raw:?}");
        }
        let long = filename(&format!("{}.pdf", "é".repeat(500)));
        assert!(long.len() <= MAX_FILENAME && long.ends_with("é.pdf"));
    }

    #[test]
    fn unflow_joins_soft_breaks_only() {
        assert_eq!(unflow("a \nb\nc", false), "a b\nc");
        assert_eq!(unflow("a \r\nb\r\n", false), "a b");
        assert_eq!(unflow("ab \ncd", true), "abcd");
        assert_eq!(unflow("> a \n> b\nc", false), "> a b\nc");
        assert_eq!(unflow("> a \nb", false), "> a \nb");
        assert_eq!(unflow("x \n-- \nme", false), "x \n-- \nme");
        assert_eq!(
            unflow(" >not a quote\n From me", false),
            ">not a quote\nFrom me"
        );
    }

    #[test]
    fn flow_round_trips() {
        let long = "word ".repeat(60);
        for text in [
            "hello",
            "",
            "a\n\nb",
            "  indented\n    more",
            "From here\n>quoted\n>> deeper",
            "-- \nSam",
            long.trim(),
            &format!("> {}", long.trim()),
            &format!("double  {}  spaces", long.trim()),
            &format!("https://example.com/{}", "x".repeat(300)),
            "日本語のとても長い文章 と 空白",
        ] {
            let flowed = flow(text);
            for line in flowed.lines() {
                assert!(line.len() <= 80 || !line.trim().contains(' '), "{line:?}");
            }
            let back = unflow(&flowed, false);
            let squash = |s: &str| {
                s.lines()
                    .map(|l| {
                        let (depth, rest) = split_quote(l);
                        format!("{depth}|{rest}")
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(squash(&back), squash(text), "{flowed:?}");
        }
    }

    #[test]
    fn html_escapes_links_and_quotes() {
        let html = to_html("<b> & see https://a.example/?q=1&r=2.\n> hi\n>> x\nme@b.example");
        assert!(html.contains("&lt;b&gt; &amp; see <a href=\"https://a.example/?q=1&amp;r=2\""));
        assert!(html.contains("</a>."));
        assert_eq!(html.matches("<blockquote").count(), 2);
        assert_eq!(html.matches("</blockquote>").count(), 2);
        assert!(html.contains("href=\"mailto:me@b.example\""));
        assert!(!to_html("javascript://x/%0aalert(1) file:///etc/passwd").contains("<a "));
    }
}
