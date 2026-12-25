//! Header fields: splitting them from the body and decoding their values.
//! mail-parser decodes single fields; the tolerant splitting is done here.

use mail_parser::decoders::charsets::map::charset_decoder;
use mail_parser::parsers::MessageStream;
use mail_parser::{ContentType, HeaderValue};
use opentelex_core::models::Address;

use crate::text::{clean_line, clean_name};

/// More than this many addresses in one message are not kept.
const MAX_ADDRESSES: usize = 2000;
const MAX_FIELDS: usize = 5000;

pub struct Headers {
    /// Lower-case name and undecoded value, in message order.
    fields: Vec<(String, Vec<u8>)>,
}

/// The name of the header field starting at `line`.
fn field_name(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|b| *b == b':')?;
    let name = line[..colon].trim_ascii_end();
    let valid = !name.is_empty() && name.len() <= 100 && name.iter().all(|b| b.is_ascii_graphic());
    valid.then_some(name)
}

/// The line at `at` with its line ending, and the offset after it.
pub fn line_at(raw: &[u8], at: usize) -> (&[u8], usize) {
    let end = raw[at..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(raw.len(), |i| at + i + 1);
    (&raw[at..end], end)
}

/// Decodes text whose charset may be missing, unknown or wrong.
pub fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let label = charset.unwrap_or_default().trim().to_ascii_lowercase();
    let vague = matches!(
        label.as_str(),
        "" | "ascii" | "us-ascii" | "default" | "unknown" | "x-unknown" | "unknown-8bit"
    );
    let decoder = charset_decoder(label.as_bytes());
    if vague || label == "utf-8" || label == "utf8" || decoder.is_none() {
        if vague
            && bytes.windows(2).any(|w| w == b"\x1b$")
            && let Some(decoder) = charset_decoder(b"iso-2022-jp")
        {
            return decoder(bytes);
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            return text.to_string();
        }
        if label.starts_with("utf") {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        return match charset_decoder(b"windows-1252") {
            Some(decoder) => decoder(bytes),
            None => String::from_utf8_lossy(bytes).into_owned(),
        };
    }
    decoder.map_or_else(
        || String::from_utf8_lossy(bytes).into_owned(),
        |decoder| decoder(bytes),
    )
}

/// Splits `=?charset?X?data?=` at the start of `s`. Returns the parts and the rest.
fn encoded_word(s: &str) -> Option<(&str, char, &str, &str)> {
    let (charset, rest) = s.strip_prefix("=?")?.split_once('?')?;
    let (encoding, rest) = rest.split_once('?')?;
    let (data, rest) = rest.split_once("?=")?;
    let encoding = match encoding {
        "b" | "B" => 'B',
        "q" | "Q" => 'Q',
        _ => return None,
    };
    let clean = |s: &str| !s.is_empty() && !s.contains(|c: char| c.is_whitespace() || c == '=');
    (clean(charset) && !data.contains('\n')).then_some((charset, encoding, data, rest))
}

/// Joins neighbouring encoded words. Many mailers split them in the middle of a
/// multi-byte character, which cannot be decoded one word at a time.
fn join_encoded_words(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("=?") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some((charset, encoding, data, mut after)) = encoded_word(rest) else {
            out.push_str("=?");
            rest = &rest[2..];
            continue;
        };
        let mut data = data.to_string();
        while let Some((next_charset, next_encoding, next_data, next_after)) =
            encoded_word(after.trim_start())
        {
            // Base64 can only be continued after whole groups without padding.
            let joinable = encoding == 'Q' || (data.len() % 4 == 0 && !data.ends_with('='));
            if !next_charset.eq_ignore_ascii_case(charset) || next_encoding != encoding || !joinable
            {
                break;
            }
            data.push_str(next_data);
            after = next_after;
        }
        out.push_str(&format!("=?{charset}?{encoding}?{data}?="));
        rest = after;
    }
    out.push_str(rest);
    out
}

fn clean_address(address: mail_parser::Addr) -> Option<Address> {
    let email: String = address
        .address
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '<' | '>'))
        .collect();
    let mut name = clean_name(&address.name.unwrap_or_default());
    if name == email {
        name.clear();
    }
    (!email.is_empty() || !name.is_empty()).then_some(Address { name, email })
}

/// Spells out raw 8-bit bytes inside Q encoded words. They are in the charset of
/// the word, not in that of the header around it.
fn escape_encoded_words(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    // How many question marks of the current encoded word were seen.
    let mut marks = 0;
    for (i, &b) in value.iter().enumerate() {
        if marks == 3 && !b.is_ascii() {
            out.extend_from_slice(format!("={b:02X}").as_bytes());
            continue;
        }
        out.push(b);
        match (b, marks) {
            (b'?', 0) if i > 0 && value[i - 1] == b'=' => marks = 1,
            (b'?', 2) if !matches!(value[i - 1], b'q' | b'Q') => marks = 0,
            (b'?', 3) => marks = 0,
            (b'?', 1 | 2) => marks += 1,
            (b'\n', _) => marks = 0,
            _ => {}
        }
    }
    out
}

impl Headers {
    /// Splits a message or body part. Returns the offset of the body.
    pub fn split(raw: &[u8]) -> (Headers, usize) {
        let mut fields: Vec<(String, Vec<u8>)> = Vec::new();
        let mut at = 0;
        // mbox separator or stray blank lines before the first field.
        while at < raw.len() {
            let (line, next) = line_at(raw, at);
            let mbox = line.starts_with(b"From ") || line.starts_with(b">From ");
            if !(mbox || line.trim_ascii().is_empty()) || field_name(line).is_some() && !mbox {
                break;
            }
            at = next;
            if !mbox
                && raw
                    .get(at)
                    .is_none_or(|_| field_name(line_at(raw, at).0).is_none())
            {
                // A blank line and then no field: there are no headers.
                return (Headers { fields }, at);
            }
        }
        while at < raw.len() {
            let (line, next) = line_at(raw, at);
            if matches!(line, b"\n" | b"\r\n") {
                at = next;
                break;
            }
            if line.starts_with(b" ") || line.starts_with(b"\t") {
                match fields.last_mut() {
                    Some((_, value)) => value.extend_from_slice(line),
                    None => break,
                }
            } else if let Some(name) = field_name(line) {
                if fields.len() < MAX_FIELDS {
                    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
                    let colon = line.iter().position(|b| *b == b':').unwrap_or(0);
                    fields.push((name, line[colon + 1..].to_vec()));
                }
            } else {
                // A broken line between fields is skipped, otherwise the body starts.
                let more = next < raw.len() && field_name(line_at(raw, next).0).is_some();
                if fields.is_empty() || !more {
                    break;
                }
            }
            at = next;
        }
        for (_, value) in &mut fields {
            let end = value.trim_ascii_end().len();
            value.truncate(end);
        }
        let mut headers = Headers { fields };
        headers.make_utf8();
        (headers, at)
    }

    /// Raw 8-bit headers are not legal but common; assume the body's charset.
    fn make_utf8(&mut self) {
        let charset = self
            .content_type("content-type")
            .and_then(|c| c.attribute("charset").map(str::to_string));
        for (_, value) in &mut self.fields {
            let text = match String::from_utf8(escape_encoded_words(value)) {
                Ok(text) => text,
                Err(e) => decode(e.as_bytes(), charset.as_deref()),
            };
            *value = join_encoded_words(&text).into_bytes();
        }
    }

    fn all<'a>(&'a self, name: &'a str) -> impl DoubleEndedIterator<Item = &'a [u8]> {
        self.fields
            .iter()
            .filter(move |(field, _)| field == name)
            .map(|(_, value)| value.as_slice())
    }

    fn values<'a, T>(
        &'a self,
        name: &'a str,
        parse: fn(&mut MessageStream<'_>) -> HeaderValue<'static>,
        pick: fn(HeaderValue<'static>) -> Option<T>,
    ) -> impl DoubleEndedIterator<Item = T> + use<'a, T> {
        self.all(name).filter_map(move |value| {
            let line = [value, b"\n"].concat();
            pick(parse(&mut MessageStream::new(&line)))
        })
    }

    /// Decoded text of a field. Signatures cover the last one of duplicates.
    pub fn text(&self, name: &str) -> Option<String> {
        self.values(
            name,
            |s| s.parse_unstructured().into_owned(),
            |v| v.into_text(),
        )
        .next_back()
        .map(|text| clean_line(&text))
        .filter(|text| !text.is_empty())
    }

    pub fn content_type(&self, name: &str) -> Option<ContentType<'static>> {
        self.values(
            name,
            |s| s.parse_content_type().into_owned(),
            |v| v.into_content_type(),
        )
        .next_back()
    }

    fn address_lists(&self, name: &str) -> Vec<Vec<Address>> {
        self.values(
            name,
            |s| s.parse_address().into_owned(),
            |v| v.into_address(),
        )
        .map(|list| {
            list.into_list()
                .into_iter()
                .filter_map(clean_address)
                .collect()
        })
        .collect()
    }

    pub fn addresses(&self, name: &str) -> Vec<Address> {
        let lists = self.address_lists(name).into_iter();
        lists.flatten().take(MAX_ADDRESSES).collect()
    }

    /// The author. Like `text`, uses the last of duplicate fields.
    pub fn author(&self) -> Option<Address> {
        ["from", "sender"]
            .iter()
            .find_map(|name| self.address_lists(name).pop()?.into_iter().next())
    }

    /// Message ids without angle brackets, in order and without duplicates.
    pub fn ids(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for value in self.all(name) {
            let value = String::from_utf8_lossy(value);
            let bracketed: Vec<&str> = value
                .split('<')
                .skip(1)
                .filter_map(|part| part.split_once('>').map(|(id, _)| id))
                .collect();
            let found: Vec<&str> = if bracketed.is_empty() {
                // Broken mailers leave the brackets out.
                value
                    .split_whitespace()
                    .filter(|id| id.contains('@'))
                    .collect()
            } else {
                bracketed
            };
            for id in found {
                // Folding can put white space inside an id.
                let id: String = id
                    .chars()
                    .filter(|c| !c.is_whitespace() && !c.is_control())
                    .collect();
                if !id.is_empty() && id.len() <= 990 && out.len() < 1000 {
                    out.push(id);
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|id| seen.insert(id.clone()));
        out
    }

    /// Unix time from Date, or else from the newest Received field.
    pub fn date(&self) -> i64 {
        let own = self
            .values(
                "date",
                |s| s.parse_date().into_owned(),
                |v| v.into_datetime(),
            )
            .next_back();
        let received = self
            .values(
                "received",
                |s| s.parse_received().into_owned(),
                |v| v.into_received(),
            )
            .filter_map(|r| r.date());
        own.into_iter()
            .chain(received)
            .find(|date| date.is_valid())
            .map_or(0, |date| date.to_timestamp())
    }

    /// Whether it says that it went to a list or to many people.
    pub fn bulk(&self) -> bool {
        let precedence = self.text("precedence").unwrap_or_default();
        ["list-unsubscribe", "list-id"]
            .iter()
            .any(|name| self.all(name).any(|value| !value.trim_ascii().is_empty()))
            || matches!(
                precedence.to_ascii_lowercase().as_str(),
                "bulk" | "list" | "junk"
            )
    }

    /// The best List-Unsubscribe target: https, then http, then mailto.
    pub fn unsubscribe(&self) -> Option<String> {
        let mut found: Vec<(usize, String)> = Vec::new();
        for value in self.all("list-unsubscribe") {
            let line = [value, b"\n"].concat();
            let value = match MessageStream::new(&line).parse_unstructured() {
                HeaderValue::Text(text) => text.into_owned(),
                _ => continue,
            };
            let mut targets: Vec<&str> = value
                .split('<')
                .skip(1)
                .filter_map(|part| part.split_once('>').map(|(url, _)| url))
                .collect();
            if targets.is_empty() {
                targets = value.split(',').collect();
            }
            for target in targets {
                let target: String = target.chars().filter(|c| !c.is_whitespace()).collect();
                let Ok(url) = ammonia::Url::parse(&target) else {
                    continue;
                };
                let rank = match url.scheme() {
                    "https" => 0,
                    "http" => 1,
                    "mailto" => 2,
                    _ => continue,
                };
                found.push((rank, url.to_string()));
            }
        }
        found
            .into_iter()
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, url)| url)
    }
}
