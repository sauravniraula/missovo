//! Walking the MIME tree. Accepts anything; bad structure degrades to text.

use std::time::{Duration, Instant};

use mail_parser::ContentType;
use opentelex_core::store::{ParsedAttachment, ParsedMessage};
use sha2::{Digest, Sha256};

use crate::headers::{Headers, decode, line_at};
use crate::text::{self, clean_name, tidy};
use crate::visible::Sheet;
use crate::{html, media};

const MAX_DEPTH: usize = 32;
const MAX_PARTS: usize = 1000;

/// One stretch of the message body.
enum Piece {
    Text(String),
    Html {
        /// Sanitised.
        html: String,
        /// What the sender says is the same as plain text.
        plain: Option<String>,
    },
}

/// What one part contributes to the message body.
type Content = Vec<Piece>;

/// How a part relates to its parent.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// The message itself, or the first child of its parent.
    First,
    /// One of the versions in multipart/alternative.
    Choice,
    Later,
}

struct Walker {
    attachments: Vec<ParsedAttachment>,
    parts: usize,
    /// Time left for cleaning HTML. Ordinary mail needs milliseconds.
    html_time: Duration,
}

pub fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A stable stand-in for a missing Message-ID.
fn synthetic_id(raw: &[u8]) -> String {
    format!("{}@missovo.invalid", hex_digest(raw))
}

/// Last resort for input that breaks a decoder.
pub fn fallback(raw: &[u8]) -> ParsedMessage {
    ParsedMessage {
        message_id: synthetic_id(raw),
        text: tidy(&String::from_utf8_lossy(raw)),
        ..Default::default()
    }
}

pub fn parse(raw: &[u8]) -> ParsedMessage {
    let (headers, body) = Headers::split(raw);
    let mut walker = Walker {
        attachments: Vec::new(),
        parts: 0,
        html_time: Duration::from_secs(5),
    };
    let content = walker.part(&headers, &raw[body..], 0, Place::First, false);

    let mut attachments = walker.attachments;
    let html = join_html(&content);
    let page = html::inspect(html.as_deref().unwrap_or_default(), None);
    for attachment in &mut attachments {
        // Images the HTML does not use would otherwise be invisible.
        attachment.inline = attachment
            .content_id
            .as_deref()
            .is_some_and(|id| page.cids.contains(&html::content_id(id)));
    }
    ParsedMessage {
        message_id: headers
            .ids("message-id")
            .into_iter()
            .next()
            .unwrap_or_else(|| synthetic_id(raw)),
        in_reply_to: headers.ids("in-reply-to").into_iter().next(),
        references: headers.ids("references"),
        from: headers.author(),
        to: headers.addresses("to"),
        cc: headers.addresses("cc"),
        reply_to: headers.addresses("reply-to"),
        subject: headers.text("subject").unwrap_or_default(),
        date: headers.date(),
        text: join_text(content, html.is_some().then(|| Sheet::new(&page.css))),
        html,
        remote_images: page.remote_images,
        unsubscribe: headers.unsubscribe(),
        bulk: headers.bulk(),
        attachments,
    }
}

impl Walker {
    fn part(
        &mut self,
        headers: &Headers,
        body: &[u8],
        depth: usize,
        place: Place,
        digest: bool,
    ) -> Content {
        self.parts += 1;
        let declared = headers.content_type("content-type");
        let mime_type = match &declared {
            Some(c) => mime_type(c),
            None if digest => "message/rfc822".to_string(),
            None if looks_like_html(body) => "text/html".to_string(),
            None => "text/plain".to_string(),
        };
        let parameter = |name: &str| declared.as_ref().and_then(|c| c.attribute(name));

        if let Some(kind) = mime_type.strip_prefix("multipart/")
            && depth < MAX_DEPTH
        {
            let decoded;
            let mut parts = split_multipart(body, parameter("boundary"));
            if parts.is_empty() {
                // Not legal, but some mailers encode the whole multipart.
                decoded = transfer_decode(headers, body);
                parts = split_multipart(&decoded, parameter("boundary"));
            }
            if !parts.is_empty() {
                return self.multipart(kind, parts, depth);
            }
        }

        let data = transfer_decode(headers, body);
        let disposition = headers.content_type("content-disposition");
        let named = disposition
            .as_ref()
            .and_then(|d| d.attribute("filename"))
            .or(parameter("name"));
        let attached = disposition
            .as_ref()
            .is_some_and(|d| d.ctype().eq_ignore_ascii_case("attachment"));

        // Multiparts get here when no boundary was found in them.
        let broken = mime_type.starts_with("multipart/") && depth < MAX_DEPTH;
        let is_html = mime_type == "text/html";
        let readable =
            broken || mime_type == "text/plain" || (is_html && !self.html_time.is_zero());
        if readable && !attached && (named.is_none() || place != Place::Later) {
            let charset = parameter("charset").map(str::to_string);
            if is_html {
                let html = decode(&data, charset.or(meta_charset(&data)).as_deref());
                let started = Instant::now();
                let safe = html::sanitise(&html, self.html_time);
                self.html_time = self.html_time.saturating_sub(started.elapsed());
                return safe
                    .map(|html| Piece::Html { html, plain: None })
                    .into_iter()
                    .collect();
            }
            let mut text = decode(&data, charset.as_deref());
            if parameter("format").is_some_and(|f| f.eq_ignore_ascii_case("flowed")) {
                let delsp = parameter("delsp").is_some_and(|d| d.eq_ignore_ascii_case("yes"));
                text = text::unflow(&text, delsp);
            }
            let text = tidy(&text);
            return if text.is_empty() {
                Content::new()
            } else {
                vec![Piece::Text(text)]
            };
        }
        if mime_type == "text/x-amp-html" && place == Place::Choice {
            // A scripted copy of the HTML version.
            return Content::new();
        }

        let mut filename = text::filename(named.unwrap_or_default());
        if filename.is_empty() {
            filename = default_name(&mime_type, &data);
        }
        self.attachments.push(ParsedAttachment {
            filename,
            content_id: headers.ids("content-id").into_iter().next().or_else(|| {
                let id = headers.text("content-id")?;
                let id = id.trim_matches(['<', '>', ' ']).to_string();
                (!id.is_empty()).then_some(id)
            }),
            mime_type,
            inline: false,
            data,
        });
        Content::new()
    }

    fn multipart(&mut self, kind: &str, parts: Vec<&[u8]>, depth: usize) -> Content {
        let mut contents = Vec::new();
        for (i, part) in parts.into_iter().enumerate() {
            if self.parts >= MAX_PARTS {
                break;
            }
            let place = match (kind, i) {
                ("alternative", _) => Place::Choice,
                (_, 0) => Place::First,
                _ => Place::Later,
            };
            let (headers, body) = Headers::split(part);
            contents.push(self.part(&headers, &part[body..], depth + 1, place, kind == "digest"));
        }
        if kind == "alternative" {
            choose(contents)
        } else {
            // Shown one after the other, e.g. a message and a mailing list footer.
            contents.into_iter().flatten().collect()
        }
    }
}

/// The versions of a multipart/alternative run from plainest to richest.
fn choose(contents: Vec<Content>) -> Content {
    let is_html = |piece: &Piece| matches!(piece, Piece::Html { .. });
    let (rich, plain): (Vec<_>, Vec<_>) = contents
        .into_iter()
        .filter(|content| !content.is_empty())
        .partition(|content| content.iter().any(is_html));
    let first_plain = plain.into_iter().next();
    let Some(mut chosen) = rich.into_iter().next_back() else {
        return first_plain.unwrap_or_default();
    };
    if let ([Piece::Html { plain, .. }], Some(text)) = (chosen.as_mut_slice(), first_plain)
        && plain.is_none()
    {
        *plain = Some(join_text(text, None));
    }
    chosen
}

/// None when all of the message is plain text.
fn join_html(content: &[Piece]) -> Option<String> {
    let any_html = content.iter().any(|p| matches!(p, Piece::Html { .. }));
    any_html.then(|| {
        content
            .iter()
            .map(|piece| match piece {
                Piece::Html { html, .. } => html.clone(),
                Piece::Text(text) => text::to_html(text),
            })
            .collect()
    })
}

/// The text a person reads in the message. `sheet` holds the style rules of all
/// its parts, since each of them applies to the whole page. Plain text only
/// stands in for HTML that says the same: it keeps the layout better, but the
/// reader shows the HTML, and nobody would notice other words in it.
fn join_text(content: Content, sheet: Option<Sheet>) -> String {
    let seen = |html: &str| html::inspect(html, sheet.as_ref()).text;
    let texts: Vec<String> = content
        .into_iter()
        .map(|piece| {
            let (plain, seen) = match piece {
                Piece::Text(text) if sheet.is_none() => return text,
                Piece::Text(text) => {
                    let seen = seen(&text::to_html(&text));
                    (Some(text), seen)
                }
                Piece::Html { html, plain } => (plain, seen(&html)),
            };
            plain
                .filter(|plain| text::same(plain, &seen))
                .unwrap_or(seen)
        })
        .filter(|text| !text.is_empty())
        .collect();
    texts.join("\n\n")
}

fn mime_type(declared: &ContentType) -> String {
    let main = declared.ctype().to_ascii_lowercase();
    let sub = declared.subtype().unwrap_or_default().to_ascii_lowercase();
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    match (main.as_str(), sub.as_str()) {
        ("text", "") => "text/plain".to_string(),
        ("html", "") => "text/html".to_string(),
        ("multipart", "") => "multipart/mixed".to_string(),
        (main, sub) if token(main) && token(sub) => format!("{main}/{sub}"),
        _ => "application/octet-stream".to_string(),
    }
}

fn default_name(mime_type: &str, data: &[u8]) -> String {
    match mime_type {
        "application/ms-tnef" | "application/vnd.ms-tnef" => "winmail.dat".to_string(),
        "text/calendar" => "invite.ics".to_string(),
        "message/rfc822" | "message/global" => {
            let (headers, _) = Headers::split(data);
            let subject = headers.text("subject").unwrap_or_default();
            let subject = clean_name(&subject).replace(['/', '\\'], "-");
            let name = text::filename(text::truncate(&subject, 100));
            format!("{}.eml", if name.is_empty() { "message" } else { &name })
        }
        _ => {
            let stem = if mime_type.starts_with("image/") {
                "image"
            } else {
                "attachment"
            };
            match media::extension(mime_type) {
                Some(ext) => format!("{stem}.{ext}"),
                None => stem.to_string(),
            }
        }
    }
}

fn looks_like_html(body: &[u8]) -> bool {
    let start = body.trim_ascii_start();
    let start = start[..start.len().min(14)].to_ascii_lowercase();
    start.starts_with(b"<!doctype html") || start.starts_with(b"<html")
}

/// The charset an HTML document declares for itself.
fn meta_charset(html: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&html[..html.len().min(2048)]).to_ascii_lowercase();
    let (_, rest) = head.split_once("charset=")?;
    let label: String = rest
        .trim_start_matches(['"', '\'', ' '])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
        .collect();
    // A document readable enough to find this was not UTF-16.
    (!label.is_empty() && !label.starts_with("utf-16")).then_some(label)
}

/// The parts between boundary lines. Empty when there is no boundary.
fn split_multipart<'a>(body: &'a [u8], boundary: Option<&str>) -> Vec<&'a [u8]> {
    let guessed;
    let boundary = match boundary {
        Some(boundary) if !boundary.trim_end().is_empty() => boundary.trim_end().as_bytes(),
        _ => match guess_boundary(body) {
            Some(boundary) => {
                guessed = boundary;
                guessed
            }
            None => return Vec::new(),
        },
    };
    let mut parts = Vec::new();
    let mut start = None;
    let mut at = 0;
    while at < body.len() {
        let (line, next) = line_at(body, at);
        let rest = line
            .strip_prefix(b"--")
            .and_then(|line| line.strip_prefix(boundary));
        let closing = rest.is_some_and(|rest| rest.starts_with(b"--"));
        if closing || rest.is_some_and(|rest| rest.trim_ascii().is_empty()) {
            if let Some(start) = start {
                parts.push(strip_line_end(&body[start..at]));
            }
            start = (!closing).then_some(next);
            if closing || parts.len() >= MAX_PARTS {
                start = None;
                break;
            }
        }
        at = next;
    }
    // A truncated message has no closing line.
    if let Some(start) = start
        && start < body.len()
    {
        parts.push(&body[start..]);
    }
    parts
}

fn guess_boundary(body: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    while at < body.len() {
        let (line, next) = line_at(body, at);
        let line = line.trim_ascii_end();
        if line.len() > 6
            && line.len() <= 76
            && line.starts_with(b"--")
            && line.is_ascii()
            && !line.contains(&b' ')
        {
            let is_part = next < body.len() && line_at(body, next).0.starts_with(b"Content-");
            if is_part {
                return Some(&line[2..]);
            }
        }
        at = next;
    }
    None
}

fn strip_line_end(part: &[u8]) -> &[u8] {
    let part = part.strip_suffix(b"\n").unwrap_or(part);
    part.strip_suffix(b"\r").unwrap_or(part)
}

fn transfer_decode(headers: &Headers, body: &[u8]) -> Vec<u8> {
    let encoding = headers
        .text("content-transfer-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    match encoding.split([' ', ';']).next().unwrap_or_default() {
        "base64" if is_base64(body) => base64(body),
        "quoted-printable" => quoted_printable(body),
        _ => body.to_vec(),
    }
}

fn base64_value(b: u8) -> Option<u32> {
    Some(match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    } as u32)
}

/// False for plain text that is only labelled as base64.
fn is_base64(input: &[u8]) -> bool {
    let sample = &input[..input.len().min(4096)];
    let data = sample.split(|b| *b == b'=').next().unwrap_or_default();
    let odd = |b: &&u8| base64_value(**b).is_none() && !matches!(**b, b'\r' | b'\n');
    data.trim_ascii().iter().filter(odd).count() * 20 <= data.len()
}

/// Decodes what it can. Text added after the padding, e.g. by a list, is ignored.
fn base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    let mut padded = false;
    let is_data = |b: &u8| base64_value(*b).is_some() || *b == b'=' || b.is_ascii_whitespace();
    let flush = |bits: u32, count: i32, out: &mut Vec<u8>| match count {
        2 => out.push((bits >> 4) as u8),
        3 => out.extend_from_slice(&[(bits >> 10) as u8, (bits >> 2) as u8]),
        _ => {}
    };
    for (i, &b) in input.iter().enumerate() {
        if let Some(value) = base64_value(b) {
            bits = bits << 6 | value;
            count += 1;
            if count == 4 {
                out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
                (bits, count) = (0, 0);
            }
        } else if b == b'=' && count > 0 {
            flush(bits, count, &mut out);
            (bits, count) = (0, 0);
            // Mailers may encode data in several runs, each with its padding.
            if !padded && !input[i..].iter().take(4096).all(is_data) {
                return out;
            }
            padded = true;
        }
    }
    flush(bits, count, &mut out);
    out
}

fn quoted_printable(input: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    while at < input.len() {
        let (line, next) = line_at(input, at);
        at = next;
        let content = line.trim_ascii_end();
        let mut i = 0;
        let mut soft = false;
        while i < content.len() {
            if content[i] != b'=' {
                out.push(content[i]);
                i += 1;
            } else if let (Some(high), Some(low)) =
                (hex(content.get(i + 1)), hex(content.get(i + 2)))
            {
                out.push((high * 16 + low) as u8);
                i += 3;
            } else {
                soft = i + 1 == content.len();
                if !soft {
                    out.push(b'=');
                }
                i += 1;
            }
        }
        if !soft {
            // Spaces before the line end were added in transit; the end itself stays.
            let end = line.iter().rposition(|b| !matches!(b, b'\r' | b'\n'));
            out.extend_from_slice(&line[end.map_or(0, |end| end + 1)..]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_encodings_survive_damage() {
        assert_eq!(base64(b"aGVsbG8="), b"hello");
        assert_eq!(base64(b"aGVs\r\nbG8"), b"hello");
        assert_eq!(base64(b"aGVsbG8=\r\n____\r\nlist: footer\r\n"), b"hello");
        assert_eq!(base64(b"aGk=aGk="), b"hihi");
        assert_eq!(base64(b"!!"), b"");
        assert!(is_base64(b"\r\naGVs bG8h\r\naGVsbG8haGVsbG8haGVsbG8h\r\n"));
        assert!(!is_base64(b"This was never encoded, whatever it says."));
        assert_eq!(
            quoted_printable(b"a=3Db=\r\nc  \r\n=zz=4"),
            b"a=bc\r\n=zz=4"
        );
        assert_eq!(quoted_printable(b"caf=c3=a9=20\n"), "café \n".as_bytes());
        assert_eq!(quoted_printable(b"end="), b"end");
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit.max(1) as u64) as usize
        }
    }

    const SAMPLE: &str = concat!(
        "From: =?utf-8?B?SsO8cmdlbg==?= <j@x.example>\r\nTo: a@x.example, G: b@x.example;\r\n",
        "Subject: =?iso-8859-1?Q?caf=E9?= =?utf-8?q?a?=\r\n b\r\nDate: Tue, 1 Jul 2025 10:00:00 +0200\r\n",
        "Received: from a (b [1.2.3.4]) by c with ESMTP id 1; Tue, 1 Jul 2025 10:00:01 +0200\r\n",
        "List-Unsubscribe: <mailto:u@x.example>, <https://x.example/u>\r\n",
        "Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\n",
        "Content-Type: multipart/alternative; boundary=b2\r\n\r\n--b2\r\n",
        "Content-Type: text/plain; charset=utf-8; format=flowed; delsp=yes\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n\r\n> caf=C3=A9 =\r\n\r\nx \r\ny\r\n--b2\r\n",
        "Content-Type: text/html; charset=shift_jis\r\n\r\n<style>@media x{p{color:red}}</style>",
        "<svg><p><table><tr><td background=x><img src=\"cid:a\"><a href=\"https://x\">x</a>\r\n--b2--\r\n--b1\r\n",
        "Content-Type: image/png; name*0*=utf-8''%E2%82%AC; name*1=\"x.png\"\r\nContent-ID: <a>\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--b1\r\n",
        "Content-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\nhi\r\n--b1--\r\n",
    );

    fn check(raw: &[u8]) {
        let parsed = parse(raw);
        assert!(!parsed.message_id.is_empty());
        for attachment in parsed.attachments {
            assert!(!attachment.filename.is_empty());
            assert!(!attachment.filename.contains(['/', '\\', '\n']));
        }
    }

    // These call the parser behind `crate::parse`, so a panic is not caught.
    #[test]
    fn every_truncation_parses() {
        for end in 0..=SAMPLE.len() {
            check(&SAMPLE.as_bytes()[..end]);
            check(&SAMPLE.as_bytes()[SAMPLE.len() - end..]);
        }
    }

    #[test]
    fn random_damage_parses() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let sample = SAMPLE.as_bytes();
        for _ in 0..4000 {
            let mut raw = sample.to_vec();
            for _ in 0..=random.below(12) {
                let at = random.below(raw.len());
                match random.below(4) {
                    0 => raw[at] = random.below(256) as u8,
                    1 => drop(raw.drain(at..(at + random.below(40)).min(raw.len()))),
                    2 => {
                        let from = random.below(sample.len());
                        let piece = &sample[from..(from + random.below(80)).min(sample.len())];
                        raw.splice(at..at, piece.iter().copied());
                    }
                    _ => raw.insert(at, b"\r\n\0<>\"'=?:;()\\&-\xff\x1b"[random.below(18)]),
                }
                if raw.is_empty() {
                    break;
                }
            }
            check(&raw);
        }
    }

    #[test]
    fn random_bytes_parse() {
        let mut random = Random(42);
        for _ in 0..3000 {
            let len = random.below(600);
            let raw: Vec<u8> = (0..len).map(|_| random.below(256) as u8).collect();
            check(&raw);
            // The same bytes behind headers that make each decoder see them.
            for head in [
                "Content-Type: text/html; charset=iso-2022-jp",
                "Content-Type: text/plain; charset=gb18030; format=flowed",
                "Content-Type: text/plain; charset=utf-7",
                "Content-Type: text/html; charset=utf-16",
                "Subject: =?big5?B?",
                "From: ",
                "Received: ",
                "Date: ",
                "Content-Type: multipart/mixed; boundary=",
            ] {
                check(&[head.as_bytes(), b"\r\n\r\n", &raw].concat());
                check(&[head.as_bytes(), &raw, b"\r\n\r\nx"].concat());
            }
        }
    }
}
