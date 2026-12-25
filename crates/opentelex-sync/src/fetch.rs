//! Downloading messages and handing them to the store.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, RandomState};
use std::panic::{AssertUnwindSafe, catch_unwind};

use opentelex_core::Error;
use opentelex_core::store::{Flags, ParsedMessage};

use crate::client::{Fail, Res, sets};
use crate::session::{MAX_STRIKES, Session, to_flags};
use crate::wire::{Body, Fetch, Value};

/// Messages above this are stored without their attachments.
const MAX_MESSAGE: u64 = 30 * 1024 * 1024;
/// Target size of one download, so that queued changes never wait long.
const MAX_GROUP: u64 = 8 * 1024 * 1024;
/// How much of each text part of a huge message is fetched.
const MAX_TEXT: u32 = 1024 * 1024;

struct Raw {
    uid: u32,
    flags: Flags,
    data: Vec<u8>,
    note: Option<String>,
}

impl Session<'_> {
    /// Downloads and stores messages of the selected mailbox, in the order given.
    pub async fn fetch_batch(&mut self, i: usize, uids: &[u32], announce: bool) -> Res<()> {
        let folder = self.boxes[i].folder.id;
        let mut sizes: BTreeMap<u32, Fetch> = BTreeMap::new();
        let mut uids = uids.to_vec();
        uids.retain(|uid| !self.memory.given_up(folder, *uid));
        // Those that made trouble are asked for one by one.
        let (alone, together): (Vec<u32>, Vec<u32>) = uids
            .iter()
            .partition(|uid| self.memory.strikes(folder, **uid) >= 2);
        for set in sets(&together)
            .into_iter()
            .chain(alone.iter().map(u32::to_string))
        {
            let (found, refusal) = self.client.fetch(&set, "(UID FLAGS RFC822.SIZE)").await?;
            sizes.extend(found);
            if let Some(refusal) = refusal {
                let missing = uids
                    .iter()
                    .filter(|uid| in_set(&set, **uid) && !sizes.contains_key(uid));
                self.memory
                    .refused(folder, missing.copied().collect(), refusal)?;
            }
        }
        let mut group: Vec<u32> = Vec::new();
        let mut total = 0;
        for uid in &uids {
            // Absent means it was deleted in the meantime.
            let Some(meta) = sizes.get(uid) else { continue };
            if meta.has_flag("\\Deleted") {
                continue;
            }
            // A message that keeps breaking the connection is tried on its
            // own, then without attachments, then given up on.
            let strikes = self.memory.strikes(folder, *uid);
            let size = meta.size.unwrap_or(64 * 1024);
            if strikes >= 2 || size > MAX_MESSAGE {
                let whole = strikes < 4 && size <= MAX_MESSAGE;
                self.fetch_group(i, &[*uid], &sizes, whole, announce)
                    .await?;
                continue;
            }
            if !group.is_empty() && total + size > MAX_GROUP {
                self.fetch_group(i, &std::mem::take(&mut group), &sizes, true, announce)
                    .await?;
                total = 0;
            }
            group.push(*uid);
            total += size;
        }
        if !group.is_empty() {
            self.fetch_group(i, &group, &sizes, true, announce).await?;
        }
        Ok(())
    }

    async fn fetch_group(
        &mut self,
        i: usize,
        uids: &[u32],
        sizes: &BTreeMap<u32, Fetch>,
        whole: bool,
        announce: bool,
    ) -> Res<()> {
        let folder = self.boxes[i].folder.id;
        for uid in uids {
            self.memory.strike(folder, *uid);
        }
        let mut raws = Vec::new();
        let mut found: BTreeMap<u32, Fetch> = BTreeMap::new();
        let mut refused = None;
        if whole {
            for set in sets(uids) {
                let (part, refusal) = self.client.fetch(&set, "(UID FLAGS BODY.PEEK[])").await?;
                found.extend(part);
                refused = refused.or(refusal);
            }
        }
        let mut missing = Vec::new();
        for uid in uids {
            let mut fetched = found.remove(uid).unwrap_or_default();
            let body = fetched.take_body("");
            let meta = if fetched.flags.is_some() {
                &fetched
            } else {
                &sizes[uid]
            };
            let flags = to_flags(meta);
            match body {
                Some(Body::Data(data)) => raws.push(Raw {
                    uid: *uid,
                    flags,
                    data,
                    note: None,
                }),
                // Not a reason to store it without its attachments: the server
                // may just be busy.
                None if refused.is_some() => missing.push(*uid),
                _ => {
                    let size = sizes[uid].size.unwrap_or(0);
                    if let Some((data, note)) = self.fetch_text(folder, *uid, size).await? {
                        raws.push(Raw {
                            uid: *uid,
                            flags,
                            data,
                            note: Some(note),
                        });
                    } else {
                        // Its strikes stay, so that it is given up on for now.
                        missing.push(*uid);
                    }
                }
            }
        }
        for uid in uids.iter().filter(|uid| !missing.contains(uid)) {
            self.memory.strikes.remove(&(folder, *uid));
        }
        self.store(folder, raws, announce).await?;
        match refused {
            Some(refusal) if !missing.is_empty() => {
                if refusal.temporary() {
                    // A busy server says nothing about the messages.
                    self.memory
                        .strikes
                        .retain(|(f, uid), _| *f != folder || !missing.contains(uid));
                }
                Err(Fail::Lost(Error::Server(refusal.text)))
            }
            _ => Ok(()),
        }
    }

    async fn store(&mut self, folder: i64, raws: Vec<Raw>, announce: bool) -> Res<()> {
        if raws.is_empty() {
            return Ok(());
        }
        let account = self.ctx.id;
        let new = self
            .ctx
            .db(move |s| {
                let batch: Vec<_> = raws
                    .into_iter()
                    .map(|r| (r.uid, r.flags, read(&r)))
                    .collect();
                let ids = s.insert_messages(folder, &batch)?;
                let unread = |id: &i64| s.message(*id).is_ok_and(|m| m.unread && !m.outgoing);
                Ok(if announce {
                    ids.into_iter().filter(unread).collect()
                } else {
                    Vec::new()
                })
            })
            .await?;
        self.ctx.out.mail();
        if !new.is_empty() {
            self.ctx.out.new_mail(account, new);
        }
        Ok(())
    }

    /// The header and the readable parts of a message, as a smaller message.
    async fn fetch_text(
        &mut self,
        folder: i64,
        uid: u32,
        size: u64,
    ) -> Res<Option<(Vec<u8>, String)>> {
        let set = uid.to_string();
        // On the last try whatever can be had is better than nothing.
        let last_try = self.memory.strikes(folder, uid) >= MAX_STRIKES;
        let mut one = async |what: &str| match self.client.fetch(&set, what).await? {
            (mut found, None) => Ok(found.remove(&uid)),
            (mut found, Some(refusal)) => match found.remove(&uid) {
                None if !last_try => Err(Fail::Lost(Error::Server(refusal.text))),
                found => Ok(found),
            },
        };
        let Some(mut head) = one("(UID BODY.PEEK[HEADER])").await? else {
            return Ok(None);
        };
        let Some(Body::Data(header)) = head.take_body("HEADER") else {
            return Ok(None);
        };
        let structure = one("(UID BODYSTRUCTURE)").await?.and_then(|f| f.structure);
        let mut parts = Vec::new();
        if let Some(structure) = &structure {
            text_parts(structure, "", &mut parts);
        }
        let mut texts = Vec::new();
        for kind in ["plain", "html"] {
            let Some(part) = parts.iter().find(|p| p.subtype == kind) else {
                continue;
            };
            let section = part.section.clone();
            let fetched = one(&format!("(UID BODY.PEEK[{section}]<0.{MAX_TEXT}>)")).await?;
            if let Some(Body::Data(data)) = fetched.and_then(|mut f| f.take_body(&section)) {
                texts.push((part, data));
            }
        }
        let note = if size > MAX_MESSAGE {
            let mb = size / (1024 * 1024);
            format!(
                "This message is too large to download ({mb} MB). Its attachments are still on the mail server."
            )
        } else {
            "This message could not be downloaded in full. Its attachments are still on the mail server.".into()
        };
        Ok(Some((assemble(&header, &texts), note)))
    }
}

fn in_set(set: &str, uid: u32) -> bool {
    set.split(',').any(|range| {
        let (a, b) = range.split_once(':').unwrap_or((range, range));
        let number = |s: &str| s.parse::<u32>().unwrap_or(0);
        (number(a)..=number(b)).contains(&uid)
    })
}

/// Never fails, so that one message cannot stop a sync.
fn read(raw: &Raw) -> ParsedMessage {
    let parsed = catch_unwind(AssertUnwindSafe(|| opentelex_mime::parse(&raw.data)));
    let mut parsed = parsed.unwrap_or_else(|_| {
        log::error!("message {} could not be read", raw.uid);
        ParsedMessage {
            message_id: format!(
                "unreadable-{:016x}@missovo.invalid",
                RandomState::new().hash_one(raw.uid)
            ),
            subject: "(unreadable message)".into(),
            date: crate::session::unix_now(),
            text: "This message could not be read.".into(),
            ..Default::default()
        }
    });
    if let Some(note) = &raw.note {
        parsed.text = format!("{note}\n\n{}", parsed.text);
        parsed.html = parsed
            .html
            .map(|html| format!("<p><em>{note}</em></p>{html}"));
    }
    parsed
}

struct TextPart {
    section: String,
    subtype: String,
    charset: String,
    encoding: String,
}

/// Walks a BODYSTRUCTURE. Its depth is limited by the parser.
fn text_parts(value: &Value, path: &str, out: &mut Vec<TextPart>) {
    let items = value.list();
    if matches!(items.first(), Some(Value::List(_))) {
        for (n, part) in items
            .iter()
            .take_while(|v| matches!(v, Value::List(_)))
            .enumerate()
        {
            let n = n + 1;
            text_parts(
                part,
                &if path.is_empty() {
                    n.to_string()
                } else {
                    format!("{path}.{n}")
                },
                out,
            );
        }
        return;
    }
    let text = |n: usize| {
        items
            .get(n)
            .and_then(Value::text)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let attached = |v: &Value| {
        v.list()
            .first()
            .and_then(Value::text)
            .is_some_and(|d| d.eq_ignore_ascii_case("attachment"))
    };
    if text(0) != "text" || items.iter().skip(8).any(attached) {
        return;
    }
    let params = items.get(2).map(Value::list).unwrap_or_default();
    let charset = params.chunks_exact(2).find(|p| {
        p[0].text()
            .is_some_and(|k| k.eq_ignore_ascii_case("charset"))
    });
    let charset = charset.and_then(|p| p[1].text()).unwrap_or_default();
    // These end up in a header.
    let clean = |s: String| {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c))
            .take(40)
            .collect()
    };
    out.push(TextPart {
        section: if path.is_empty() {
            "1".into()
        } else {
            path.to_owned()
        },
        subtype: text(1),
        charset: clean(charset),
        encoding: clean(text(5)),
    });
}

fn assemble(header: &[u8], texts: &[(&TextPart, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut keep = true;
    for line in header.split_inclusive(|b| *b == b'\n') {
        if line.trim_ascii().is_empty() {
            break;
        }
        if !matches!(line[0], b' ' | b'\t') {
            let name = line
                .split(|b| *b == b':')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            keep = !name.starts_with(b"content-") && name != b"mime-version";
        }
        if keep {
            out.extend_from_slice(line);
        }
    }
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.extend_from_slice(b"\r\n");
    }
    let boundary = format!("opentelex-{:016x}", RandomState::new().hash_one(0));
    let open = format!(
        "MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n"
    );
    out.extend_from_slice(open.as_bytes());
    for (part, data) in texts {
        let charset = if part.charset.is_empty() {
            "utf-8"
        } else {
            &part.charset
        };
        let encoding = if part.encoding.is_empty() {
            "8bit"
        } else {
            &part.encoding
        };
        let head = format!(
            "--{boundary}\r\nContent-Type: text/{}; charset=\"{charset}\"\r\nContent-Transfer-Encoding: {encoding}\r\n\r\n",
            part.subtype
        );
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Part, Response, parse};

    fn structure(text: &str) -> Vec<TextPart> {
        let line = format!("* 1 FETCH (BODYSTRUCTURE {text})");
        let Response::Fetch(f) = parse(vec![Part::Text(line.into_bytes())]) else {
            panic!()
        };
        let mut out = Vec::new();
        text_parts(&f.structure.unwrap(), "", &mut out);
        out
    }

    #[test]
    fn finds_text_parts() {
        let single = structure(
            r#"("TEXT" "PLAIN" ("CHARSET" "iso-8859-1") NIL NIL "QUOTED-PRINTABLE" 10 1)"#,
        );
        assert_eq!(
            (single[0].section.as_str(), single[0].charset.as_str()),
            ("1", "iso-8859-1")
        );
        assert_eq!(single[0].encoding, "quoted-printable");
        let mixed = structure(
            r#"((("text" "plain" NIL NIL NIL "7bit" 5 1 NIL NIL NIL)("text" "html" ("charset" "utf-8") NIL NIL "base64" 5 1) "alternative" ("boundary" "x"))("text" "plain" NIL NIL NIL "7bit" 5 1 NIL ("attachment" ("filename" "a.txt")))("application" "pdf" NIL NIL NIL "base64" 99999999) "mixed")"#,
        );
        let sections: Vec<_> = mixed
            .iter()
            .map(|p| (p.section.as_str(), p.subtype.as_str()))
            .collect();
        assert_eq!(sections, [("1.1", "plain"), ("1.2", "html")]);
    }

    #[test]
    fn assembled_message_keeps_the_envelope() {
        let part = TextPart {
            section: "1".into(),
            subtype: "plain".into(),
            charset: String::new(),
            encoding: "base64".into(),
        };
        let header = b"Subject: Big\r\nContent-Type: multipart/mixed;\r\n boundary=old\r\nFrom: a@b.c\r\n\r\n";
        let text = String::from_utf8(assemble(header, &[(&part, b"aGk=".to_vec())])).unwrap();
        assert!(text.starts_with("Subject: Big\r\nFrom: a@b.c\r\nMIME-Version: 1.0\r\n"));
        assert!(!text.contains("old") && text.contains("base64\r\n\r\naGk=\r\n--opentelex-"));
    }
}
