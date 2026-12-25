//! Snippets.

const SNIPPET_CHARS: usize = 200;

/// The first words the sender wrote: no quoted lines, no signature, white
/// space collapsed, about 200 characters.
pub(super) fn snippet(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut kept = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('>') {
            drop_attribution(&mut lines);
            continue;
        }
        if line == "-- " || trimmed.starts_with("-----Original Message") {
            break;
        }
        // Enough for the cut, plus room for an attribution to be dropped.
        if kept > SNIPPET_CHARS * 4 {
            break;
        }
        kept += trimmed.chars().count();
        if !trimmed.is_empty() {
            lines.push(trimmed);
        }
    }

    let mut out = String::new();
    let mut count = 0;
    for word in lines.iter().flat_map(|l| l.split(is_blank)) {
        if word.is_empty() {
            continue;
        }
        let word: String = word.chars().filter(|c| !is_invisible(*c)).collect();
        let len = word.chars().count();
        if len == 0 {
            continue;
        }
        let gap = usize::from(count > 0);
        if count + gap + len > SNIPPET_CHARS {
            // Only a very long word is cut in the middle.
            if count < SNIPPET_CHARS / 2 {
                if gap == 1 {
                    out.push(' ');
                }
                out.extend(word.chars().take(SNIPPET_CHARS - count - gap));
            }
            break;
        }
        if gap == 1 {
            out.push(' ');
        }
        out.push_str(&word);
        count += gap + len;
    }
    out
}

fn is_blank(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

/// Padding that newsletters put in their preview text.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{200b}'..='\u{200c}' | '\u{200e}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Removes "On Monday, Ann wrote:" once the quote it introduces is reached.
fn drop_attribution(lines: &mut Vec<&str>) {
    let Some(last) = lines.last() else { return };
    let wrote = last.ends_with("wrote:");
    let dated = last.ends_with(':') && last.contains(|c: char| c == '@' || c.is_ascii_digit());
    if !wrote && !dated {
        return;
    }
    let wrapped = !last.starts_with("On ");
    lines.pop();
    if wrote && wrapped && lines.last().is_some_and(|l| l.starts_with("On ")) {
        lines.pop();
    }
}
