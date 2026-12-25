//! Splits the server's bytes into responses. Everything in here is untrusted:
//! sizes are capped, nesting is limited and whatever makes no sense becomes
//! `Response::Other` instead of an error, so one odd reply cannot stop a sync.

use bytes::{Buf, BytesMut};

/// Larger literals are read and thrown away.
pub const MAX_LITERAL: u64 = 31 * 1024 * 1024;
/// Beyond this even skipping is refused and the connection is dropped.
const MAX_SKIP: u64 = 512 * 1024 * 1024;
/// Text outside literals. A SEARCH reply for two million messages fits.
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_LITERALS_TOTAL: u64 = 2 * MAX_LITERAL;
const MAX_PARTS: usize = 20_000;
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub enum Part {
    Text(Vec<u8>),
    Literal(Vec<u8>),
    TooBig,
}

enum State {
    Line,
    Literal { left: usize, data: Vec<u8> },
    Skip { left: u64 },
}

/// Incremental, so a cancelled read never loses data.
pub struct Decoder {
    pub buf: BytesMut,
    scanned: usize,
    parts: Vec<Part>,
    text: usize,
    literals: u64,
    state: State,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder {
            buf: BytesMut::new(),
            scanned: 0,
            parts: Vec::new(),
            text: 0,
            literals: 0,
            state: State::Line,
        }
    }
}

impl Decoder {
    /// The next complete response, or None when more bytes are needed.
    pub fn next(&mut self) -> Result<Option<Vec<Part>>, &'static str> {
        loop {
            match &mut self.state {
                State::Literal { left, data } => {
                    let n = (*left).min(self.buf.len());
                    data.extend_from_slice(&self.buf[..n]);
                    self.buf.advance(n);
                    *left -= n;
                    if *left > 0 {
                        return Ok(None);
                    }
                    let data = std::mem::take(data);
                    self.parts.push(Part::Literal(data));
                    self.state = State::Line;
                }
                State::Skip { left } => {
                    let n = (*left).min(self.buf.len() as u64);
                    self.buf.advance(n as usize);
                    *left -= n;
                    if *left > 0 {
                        return Ok(None);
                    }
                    self.parts.push(Part::TooBig);
                    self.state = State::Line;
                }
                State::Line => {
                    let Some(at) = self.buf[self.scanned..].iter().position(|b| *b == b'\n') else {
                        self.scanned = self.buf.len();
                        if self.text + self.buf.len() > MAX_TEXT {
                            return Err("the server sent a line that is too long");
                        }
                        return Ok(None);
                    };
                    let end = self.scanned + at;
                    let mut line = self.buf.split_to(end + 1);
                    self.scanned = 0;
                    line.truncate(end);
                    if line.last() == Some(&b'\r') {
                        line.truncate(end - 1);
                    }
                    self.text += line.len();
                    if self.text > MAX_TEXT || self.parts.len() > MAX_PARTS {
                        return Err("the server sent a response that is too long");
                    }
                    let literal = if self.parts.is_empty() && is_status(&line) {
                        None
                    } else {
                        literal_size(&line)?
                    };
                    let Some((start, size)) = literal else {
                        self.parts.push(Part::Text(line.to_vec()));
                        self.text = 0;
                        self.literals = 0;
                        return Ok(Some(std::mem::take(&mut self.parts)));
                    };
                    self.parts.push(Part::Text(line[..start].to_vec()));
                    self.literals = self.literals.saturating_add(size);
                    if self.literals > MAX_SKIP {
                        return Err("the server sent too much data at once");
                    }
                    self.state = if size > MAX_LITERAL || self.literals > MAX_LITERALS_TOTAL {
                        State::Skip { left: size }
                    } else {
                        State::Literal {
                            left: size as usize,
                            data: Vec::with_capacity((size as usize).min(65536)),
                        }
                    };
                }
            }
        }
    }
}

/// Blanks out `secrets` in a refusal, before it is taken apart. Servers quote
/// the command they did not like, and that text is shown, stored and logged.
pub fn redact(parts: &mut [Part], secrets: &[String]) {
    let Some(Part::Text(line)) = parts.first_mut() else {
        return;
    };
    let word = line.split(|b| *b == b' ').nth(1).and_then(status_word);
    if !matches!(word, Some(Status::No | Status::Bad | Status::Bye)) {
        return;
    }
    // The tag and the status have to stay readable.
    let start = line
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b' ')
        .nth(1)
        .map_or(line.len(), |(i, _)| i + 1);
    let mut out = line[..start].to_vec();
    let mut rest = &line[start..];
    while !rest.is_empty() {
        let starts = |s: &&String| {
            rest.get(..s.len())
                .is_some_and(|r| r.eq_ignore_ascii_case(s.as_bytes()))
        };
        match secrets
            .iter()
            .filter(|s| !s.is_empty())
            .filter(starts)
            .map(String::len)
            .max()
        {
            Some(n) => {
                out.extend_from_slice(b"***");
                rest = &rest[n..];
            }
            None => {
                out.push(rest[0]);
                rest = &rest[1..];
            }
        }
    }
    *line = out;
}

/// Human-readable text ends these lines, so a trailing `{5}` means nothing.
fn is_status(line: &[u8]) -> bool {
    if line.first() == Some(&b'+') {
        return true;
    }
    let word = line.split(|b| *b == b' ').nth(1).unwrap_or_default();
    status_word(word).is_some()
}

/// Where the marker starts and the size it announces.
fn literal_size(line: &[u8]) -> Result<Option<(usize, u64)>, &'static str> {
    let Some(body) = line.strip_suffix(b"}") else {
        return Ok(None);
    };
    let Some(open) = body.iter().rposition(|b| *b == b'{') else {
        return Ok(None);
    };
    let digits = &body[open + 1..];
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Ok(None);
    }
    let size = std::str::from_utf8(digits)
        .ok()
        .and_then(|d| d.parse().ok());
    let size = size.ok_or("the server announced an impossible size")?;
    let start = if open > 0 && body[open - 1] == b'~' {
        open - 1
    } else {
        open
    };
    Ok(Some((start, size)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    No,
    Bad,
    Bye,
    Preauth,
}

#[derive(Debug, Clone)]
pub struct StatusLine {
    pub status: Status,
    /// What stood in square brackets.
    pub code: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Nil,
    Atom(String),
    Str(Vec<u8>),
    TooBig,
    List(Vec<Value>),
}

impl Value {
    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Atom(s) => Some(s.as_bytes()),
            Value::Str(b) => Some(b),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<String> {
        self.bytes()
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }
    pub fn list(&self) -> &[Value] {
        if let Value::List(l) = self { l } else { &[] }
    }
    fn number(&self) -> Option<u64> {
        self.text()?.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Data(Vec<u8>),
    TooBig,
}

#[derive(Debug, Clone, Default)]
pub struct Fetch {
    pub uid: Option<u32>,
    pub flags: Option<Vec<String>>,
    pub size: Option<u64>,
    pub structure: Option<Value>,
    /// Section name in upper case, such as "" or "HEADER", with its content.
    pub bodies: Vec<(String, Body)>,
}

impl Fetch {
    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags
            .iter()
            .flatten()
            .any(|f| f.eq_ignore_ascii_case(flag))
    }
    pub fn take_body(&mut self, section: &str) -> Option<Body> {
        let at = self.bodies.iter().position(|(s, _)| s == section)?;
        Some(self.bodies.swap_remove(at).1)
    }
}

#[derive(Debug)]
pub enum Response {
    Tagged {
        tag: String,
        line: StatusLine,
    },
    Status(StatusLine),
    Continue(Vec<u8>),
    Capability(Vec<String>),
    List {
        attrs: Vec<String>,
        delimiter: Option<char>,
        name: Vec<u8>,
    },
    Search(Vec<u32>),
    Exists(u32),
    /// EXPUNGE or VANISHED.
    Gone,
    Fetch(Fetch),
    Other,
}

fn status_word(word: &[u8]) -> Option<Status> {
    [
        (&b"OK"[..], Status::Ok),
        (b"NO", Status::No),
        (b"BAD", Status::Bad),
        (b"BYE", Status::Bye),
        (b"PREAUTH", Status::Preauth),
    ]
    .into_iter()
    .find(|(w, _)| word.eq_ignore_ascii_case(w))
    .map(|(_, s)| s)
}

fn split_word(line: &[u8]) -> (&[u8], &[u8]) {
    match line.iter().position(|b| *b == b' ') {
        Some(at) => (&line[..at], &line[at + 1..]),
        None => (line, &[]),
    }
}

fn status_line(status: Status, rest: &[u8]) -> StatusLine {
    // Servers put anything here and the text is shown to people.
    let rest: String = String::from_utf8_lossy(rest)
        .chars()
        .filter(|c| !c.is_control())
        .take(8000)
        .collect();
    let rest = rest.trim();
    if let Some((code, text)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return StatusLine {
            status,
            code: Some(code.to_owned()),
            text: text.trim().to_owned(),
        };
    }
    StatusLine {
        status,
        code: None,
        text: rest.to_owned(),
    }
}

pub fn parse(mut parts: Vec<Part>) -> Response {
    let first = match parts.first_mut() {
        Some(Part::Text(t)) => std::mem::take(t),
        _ => return Response::Other,
    };
    if first.first() == Some(&b'+') {
        return Response::Continue(first[1..].trim_ascii().to_vec());
    }
    let (tag, rest) = split_word(&first);
    let (word, rest) = split_word(rest);
    if let Some(status) = status_word(word) {
        let line = status_line(status, rest);
        return if tag == b"*" {
            Response::Status(line)
        } else {
            Response::Tagged {
                tag: String::from_utf8_lossy(tag).into_owned(),
                line,
            }
        };
    }
    if tag != b"*" {
        return Response::Other;
    }
    match word.to_ascii_uppercase().as_slice() {
        b"CAPABILITY" => return Response::Capability(words(&String::from_utf8_lossy(rest))),
        // Read straight from the text: these lines can be megabytes long.
        b"SEARCH" => {
            let numbers = rest.split(|b| *b == b' ').filter(|w| !w.is_empty());
            let numbers = numbers.map_while(|w| std::str::from_utf8(w).ok()?.parse().ok());
            return Response::Search(numbers.filter(|n| *n > 0).collect());
        }
        b"VANISHED" => return Response::Gone,
        b"LIST" | b"XLIST" => {
            parts[0] = Part::Text(rest.to_vec());
            return list(values(parts)).unwrap_or(Response::Other);
        }
        _ => {}
    }
    let Some(number) = std::str::from_utf8(word)
        .ok()
        .and_then(|w| w.parse::<u32>().ok())
    else {
        return Response::Other;
    };
    let (word, rest) = split_word(rest);
    match word.to_ascii_uppercase().as_slice() {
        b"EXISTS" => Response::Exists(number),
        b"EXPUNGE" => Response::Gone,
        b"FETCH" => {
            parts[0] = Part::Text(rest.to_vec());
            match values(parts).and_then(|v| v.into_iter().next()) {
                Some(Value::List(items)) => Response::Fetch(fetch(items)),
                _ => Response::Other,
            }
        }
        _ => Response::Other,
    }
}

pub fn words(text: &str) -> Vec<String> {
    text.split_ascii_whitespace()
        .map(str::to_ascii_uppercase)
        .collect()
}

fn list(values: Option<Vec<Value>>) -> Option<Response> {
    let values = values?;
    let attrs = values
        .first()?
        .list()
        .iter()
        .filter_map(Value::text)
        .collect();
    let delimiter = values.get(1)?.text().and_then(|d| d.chars().next());
    let name = values.get(2)?;
    // A mailbox really can be called NIL.
    let name = if *name == Value::Nil {
        b"NIL".to_vec()
    } else {
        name.bytes()?.to_vec()
    };
    Some(Response::List {
        attrs,
        delimiter,
        name,
    })
}

fn fetch(items: Vec<Value>) -> Fetch {
    let mut out = Fetch::default();
    let mut items = items.into_iter();
    while let (Some(key), Some(value)) = (items.next(), items.next()) {
        let Value::Atom(key) = key else { continue };
        let key = key.to_ascii_uppercase();
        match key.as_str() {
            "UID" => {
                out.uid = value
                    .number()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
            }
            "FLAGS" => out.flags = Some(value.list().iter().filter_map(Value::text).collect()),
            "RFC822.SIZE" => out.size = value.number(),
            "BODYSTRUCTURE" => out.structure = Some(value),
            _ => {
                let Some(section) = key.strip_prefix("BODY[").and_then(|k| k.split_once(']'))
                else {
                    continue;
                };
                let body = match value {
                    Value::Str(b) => Body::Data(b),
                    Value::Atom(s) => Body::Data(s.into_bytes()),
                    Value::TooBig => Body::TooBig,
                    _ => continue,
                };
                out.bodies.push((section.0.to_owned(), body));
            }
        }
    }
    out
}

/// None when the nesting is absurd. Unbalanced input is closed as best it can be.
fn values(parts: Vec<Part>) -> Option<Vec<Value>> {
    let mut stack: Vec<Vec<Value>> = vec![Vec::new()];
    for part in parts {
        let text = match part {
            Part::Literal(b) => {
                stack.last_mut()?.push(Value::Str(b));
                continue;
            }
            Part::TooBig => {
                stack.last_mut()?.push(Value::TooBig);
                continue;
            }
            Part::Text(t) => t,
        };
        let mut i = 0;
        while i < text.len() {
            match text[i] {
                b' ' | b'\t' => i += 1,
                b'(' => {
                    if stack.len() > MAX_DEPTH {
                        return None;
                    }
                    stack.push(Vec::new());
                    i += 1;
                }
                b')' => {
                    if stack.len() > 1 {
                        let done = stack.pop()?;
                        stack.last_mut()?.push(Value::List(done));
                    }
                    i += 1;
                }
                b'"' => {
                    i += 1;
                    let mut s = Vec::new();
                    while i < text.len() && text[i] != b'"' {
                        if text[i] == b'\\' && i + 1 < text.len() {
                            i += 1;
                        }
                        s.push(text[i]);
                        i += 1;
                    }
                    i += 1;
                    stack.last_mut()?.push(Value::Str(s));
                }
                _ => {
                    let start = i;
                    while i < text.len() && !matches!(text[i], b' ' | b'(' | b')' | b'"') {
                        // BODY[HEADER.FIELDS (DATE)] is one word.
                        if text[i] == b'['
                            && text[start..i].to_ascii_uppercase().starts_with(b"BODY")
                        {
                            i += text[i..]
                                .iter()
                                .position(|b| *b == b']')
                                .unwrap_or(text.len() - i - 1);
                        }
                        i += 1;
                    }
                    let atom = String::from_utf8_lossy(&text[start..i]).into_owned();
                    let nil = atom.eq_ignore_ascii_case("NIL");
                    stack
                        .last_mut()?
                        .push(if nil { Value::Nil } else { Value::Atom(atom) });
                }
            }
        }
    }
    while stack.len() > 1 {
        let done = stack.pop()?;
        stack.last_mut()?.push(Value::List(done));
    }
    stack.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(input: &[u8], step: usize) -> Vec<Response> {
        let mut d = Decoder::default();
        let mut out = Vec::new();
        for chunk in input.chunks(step) {
            d.buf.extend_from_slice(chunk);
            while let Some(parts) = d.next().unwrap() {
                out.push(parse(parts));
            }
        }
        out
    }

    #[test]
    fn literals_survive_any_split() {
        let input = b"* 3 FETCH (UID 9 FLAGS (\\Seen $X) BODY[] {12}\r\nab\r\n) {3}\r\n) RFC822.SIZE 12)\r\nA1 OK done {5}\r\n";
        for step in [1, 2, 7, 4096] {
            let mut got = decode(input, step);
            assert_eq!(got.len(), 2);
            assert!(
                matches!(&got[1], Response::Tagged { tag, line } if tag == "A1" && line.text == "done {5}")
            );
            let Response::Fetch(f) = &mut got[0] else {
                panic!()
            };
            assert_eq!((f.uid, f.size), (Some(9), Some(12)));
            assert!(f.has_flag("\\seen"));
            assert_eq!(
                f.take_body(""),
                Some(Body::Data(b"ab\r\n) {3}\r\n)"[..12].to_vec()))
            );
        }
    }

    #[test]
    fn oversized_literal_is_skipped() {
        let mut d = Decoder::default();
        let size = MAX_LITERAL + 1;
        d.buf
            .extend_from_slice(format!("* 1 FETCH (UID 4 BODY[] {{{size}}}\r\n").as_bytes());
        let block = vec![b'x'; 1 << 20];
        let mut left = size as usize;
        while left > 0 {
            assert!(d.next().unwrap().is_none());
            let n = left.min(block.len());
            d.buf.extend_from_slice(&block[..n]);
            left -= n;
        }
        d.buf.extend_from_slice(b")\r\n");
        let Response::Fetch(mut f) = parse(d.next().unwrap().unwrap()) else {
            panic!()
        };
        assert_eq!(f.uid, Some(4));
        assert_eq!(f.take_body(""), Some(Body::TooBig));
    }

    #[test]
    fn absurd_sizes_are_errors_not_allocations() {
        for size in ["99999999999", "99999999999999999999999999"] {
            let mut d = Decoder::default();
            d.buf
                .extend_from_slice(format!("* 1 FETCH (BODY[] {{{size}}}\r\n").as_bytes());
            assert!(d.next().is_err());
        }
        let mut d = Decoder::default();
        d.buf.extend_from_slice(&vec![b'a'; MAX_TEXT + 1]);
        assert!(d.next().is_err());
    }

    #[test]
    fn odd_replies_do_not_panic() {
        let deep = format!("* 1 FETCH {}\r\n", "(".repeat(100_000));
        let odd: &[&[u8]] = &[
            b"\r\n",
            b"*\r\n",
            b"* \r\n",
            b"+\r\n",
            b"* 1\r\n",
            b"* 1 FETCH\r\n",
            b"* 1 FETCH )))(((\r\n",
            b"* 1 FETCH (UID)\r\n",
            b"* 1 FETCH (UID 99999999999999 FLAGS NIL BODY[ \"\\\r\n",
            b"* 1 FETCH (BODY[HEADER \"x\r\n",
            b"* LIST\r\n",
            b"* LIST () NIL\r\n",
            b"* SEARCH 1 x 99999999999\r\n",
            b"* OK [\r\n",
            b"* OK [UIDNEXT\r\n",
            b"\xff\xfe\x00 \x80 \xc3\r\n",
            b"* 99999999999 EXISTS\r\n",
            deep.as_bytes(),
        ];
        for line in odd {
            assert_eq!(
                decode(line, 4096).len(),
                1,
                "{:?}",
                String::from_utf8_lossy(&line[..line.len().min(40)])
            );
        }
        // Pseudo-random noise built from the characters the grammar cares about.
        let alphabet = b"*+ ()[]{}\"\\\r\n0123FETCHUIDBODY~";
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..300_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                alphabet[(seed >> 16) as usize % alphabet.len()]
            })
            .collect();
        for chunk in noise.chunks(500) {
            let mut d = Decoder::default();
            d.buf.extend_from_slice(chunk);
            while let Ok(Some(parts)) = d.next() {
                parse(parts);
            }
        }
    }

    #[test]
    fn lists_and_searches() {
        let got = decode(
            b"* LIST (\\HasNoChildren \\Sent) \"/\" \"a \\\"b\\\\\"\r\n* LIST () NIL {3}\r\nx y\r\n* SEARCH 5 6 (MODSEQ 9)\r\n* SEARCH\r\n",
            3,
        );
        assert!(
            matches!(&got[0], Response::List { attrs, delimiter: Some('/'), name } if attrs[1] == "\\Sent" && name == b"a \"b\\")
        );
        assert!(matches!(&got[1], Response::List { delimiter: None, name, .. } if name == b"x y"));
        assert!(matches!(&got[2], Response::Search(v) if v == &[5, 6]));
        assert!(matches!(&got[3], Response::Search(v) if v.is_empty()));
    }
}
