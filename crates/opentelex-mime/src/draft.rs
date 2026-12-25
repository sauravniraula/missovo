//! What only messages in the Drafts folder have.

use opentelex_core::models::Address;

use crate::DRAFT_HEADER;
use crate::headers::{Headers, line_at};

#[derive(Default)]
pub struct Head {
    pub message_id: Option<String>,
    pub key: Option<String>,
    pub bcc: Vec<Address>,
}

pub fn head(raw: &[u8]) -> Head {
    let (headers, _) = Headers::split(raw);
    let is_key = |key: &String| {
        key.len() == 32
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    Head {
        message_id: headers.ids("message-id").into_iter().next(),
        key: headers
            .text(&DRAFT_HEADER.to_ascii_lowercase())
            .filter(is_key),
        bcc: headers.addresses("bcc"),
    }
}

/// Whether sanitised HTML shows anything that its text does not say. Webmail
/// wraps plain text in bare paragraphs, which nobody would miss.
pub fn is_formatted(html: &str) -> bool {
    html.split('<').skip(1).any(|tag| {
        let tag = tag.split('>').next().unwrap_or_default();
        let mut words = tag.trim_matches('/').split_ascii_whitespace();
        let bare = matches!(
            words.next(),
            Some("html" | "body" | "div" | "p" | "br" | "span")
        );
        !bare || words.any(|w| !matches!(w, "dir=\"ltr\"" | "dir=\"auto\"" | "/"))
    })
}

/// The content of a message, with the headers that describe it and nothing
/// else of its header.
pub fn content(raw: &[u8]) -> Vec<u8> {
    let (_, body) = Headers::split(raw);
    let mut out = Vec::with_capacity(raw.len());
    let mut keep = false;
    let mut at = 0;
    while at < body {
        let (line, next) = line_at(raw, at);
        at = next;
        if line.trim_ascii().is_empty() {
            continue;
        }
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            keep = line
                .get(..8)
                .is_some_and(|name| name.eq_ignore_ascii_case(b"content-"));
        }
        if keep {
            out.extend_from_slice(line.trim_ascii_end());
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&raw[body..]);
    out
}

/// Whether a content can go through SMTP the way it is.
pub fn is_sendable(content: &[u8]) -> bool {
    let header = content
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(content.len());
    content[..header].is_ascii()
        && content.split_inclusive(|b| *b == b'\n').all(|line| {
            let text = line.strip_suffix(b"\r\n");
            let last = !line.ends_with(b"\n");
            let text = if last { Some(line) } else { text };
            text.is_some_and(|t| t.len() <= 998 && !t.contains(&b'\r') && !t.contains(&0))
        })
}
