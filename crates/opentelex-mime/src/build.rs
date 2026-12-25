//! Building outgoing messages.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as Mailbox;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::mime::{MimePart, make_boundary};
use opentelex_core::models::{Account, Address, Draft, Message};
use opentelex_core::{Error, Result};

use crate::text::{self, clean_line, clean_name};
use crate::{DRAFT_HEADER, Outgoing, draft, media, mime};

/// Text and attachments before encoding, which adds about a third.
const MAX_SIZE: u64 = 25 * 1024 * 1024;
const MAX_REFERENCES: usize = 50;

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(message.into()))
}

/// Checks an address and returns the form used on the wire.
fn wire_address(raw: &str) -> Result<String> {
    let email = raw.trim();
    let bad = || {
        let shown = clean_name(text::truncate(email, 100));
        invalid(format!("\"{shown}\" is not a valid email address"))
    };
    let Some((local, domain)) = email.rsplit_once('@') else {
        return bad();
    };
    let atom = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b))
    };
    if local.len() > 64 || !local.split('.').all(atom) {
        return bad();
    }
    let domain = if domain.is_ascii() {
        domain.to_string()
    } else {
        match ammonia::url::Host::parse(domain) {
            Ok(ammonia::url::Host::Domain(ascii)) => ascii,
            _ => return bad(),
        }
    };
    let label = |s: &str| {
        (1..=63).contains(&s.len())
            && !s.starts_with('-')
            && !s.ends_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    if domain.len() > 253 || !domain.split('.').all(label) {
        return bad();
    }
    Ok(format!("{local}@{domain}"))
}

/// Validates `list`, leaving out addresses that were already `seen`.
fn mailboxes(list: &[Address], seen: &mut Vec<String>) -> Result<Vec<Mailbox<'static>>> {
    let mut keys: HashSet<String> = seen.iter().map(|email| key(email)).collect();
    let mut out = Vec::new();
    for address in list {
        let email = wire_address(&address.email)?;
        if keys.insert(key(&email)) {
            out.push(mailbox(&address.name, &email));
            seen.push(email);
        }
    }
    Ok(out)
}

/// Domains ignore case; the part before the @ belongs to the receiving server.
fn key(email: &str) -> String {
    match email.rsplit_once('@') {
        Some((local, domain)) => format!("{local}@{}", domain.to_ascii_lowercase()),
        None => email.to_string(),
    }
}

fn mailbox(name: &str, email: &str) -> Mailbox<'static> {
    let name = Some(clean_line(name)).filter(|name| !name.is_empty() && name != email);
    Mailbox::new_address(name, email.to_string())
}

/// A message id that is safe to repeat in a header.
fn wire_id(id: &str) -> Option<String> {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    let valid = !id.is_empty()
        && id.len() <= 900
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"<>".contains(&b));
    valid.then(|| id.to_string())
}

/// The message being answered and the chain that ends with it.
fn thread_ids(parent: Option<&Message>, references: &[String]) -> (Option<String>, Vec<String>) {
    let (parent, references) = match (parent, references) {
        (Some(parent), _) => (wire_id(&parent.message_id), references),
        (None, [rest @ .., last]) => (wire_id(last), rest),
        (None, []) => (None, references),
    };
    let mut chain: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = parent.iter().cloned().collect();
    for id in references.iter().filter_map(|id| wire_id(id)) {
        if seen.insert(id.clone()) {
            chain.push(id);
        }
    }
    chain.extend(parent.clone());
    if chain.len() > MAX_REFERENCES {
        // The start of the thread and its latest messages matter most.
        chain.drain(1..=chain.len() - MAX_REFERENCES);
    }
    (parent, chain)
}

fn too_large() -> Error {
    Error::Invalid(format!(
        "The message is larger than {} MB. Remove an attachment or share it as a link.",
        MAX_SIZE / 1024 / 1024
    ))
}

/// Reads one file, taking its size off `budget`.
fn attachment(path: &str, budget: &mut u64) -> Result<MimePart<'static>> {
    let path = Path::new(path);
    let shown = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let shown = clean_name(&shown);
    let failed = |e: std::io::Error| {
        Error::Invalid(match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!(
                    "The attachment \"{shown}\" no longer exists. Remove it or attach it again."
                )
            }
            _ => format!("The attachment \"{shown}\" could not be read: {e}"),
        })
    };
    let info = std::fs::metadata(path).map_err(failed)?;
    if !info.is_file() {
        return invalid(format!("The attachment \"{shown}\" is not a file"));
    }
    if info.len() > *budget {
        return Err(too_large());
    }
    // The file may have grown since; never read more than fits.
    let mut data = Vec::with_capacity(info.len() as usize);
    File::open(path)
        .and_then(|file| file.take(*budget + 1).read_to_end(&mut data))
        .map_err(failed)?;
    *budget = budget
        .checked_sub(data.len() as u64)
        .ok_or_else(too_large)?;

    let mut name = text::filename(&shown);
    if name.is_empty() {
        name = "attachment".to_string();
    }
    Ok(MimePart::new(media::mime_type(&name), data).attachment(name))
}

pub fn build(
    draft: &Draft,
    account: &Account,
    parent: Option<&Message>,
    references: &[String],
) -> Result<Outgoing> {
    outgoing(draft, account, thread_ids(parent, references), || {
        let body = text::tidy(&draft.body);
        let plain = ContentType::new("text/plain")
            .attribute("charset", "utf-8")
            .attribute("format", "flowed");
        let content = MimePart::new(
            "multipart/alternative",
            vec![
                MimePart::new(plain, text::flow(&body)),
                MimePart::new("text/html", text::to_html(&body)),
            ],
        );
        with_attachments(content, draft, body.len())
    })
}

pub fn build_formatted(
    draft: &Draft,
    account: &Account,
    parent: Option<&Message>,
    references: &[String],
    original: &[u8],
) -> Result<Outgoing> {
    outgoing(draft, account, thread_ids(parent, references), || {
        let content = draft::content(original);
        if !draft::is_sendable(&content) {
            return invalid(
                "The formatting of this draft cannot be sent. Change its text to send it as plain text.",
            );
        }
        Ok(MimePart::raw(content))
    })
}

/// Everything around the content of a message to send.
fn outgoing(
    draft: &Draft,
    account: &Account,
    thread: (Option<String>, Vec<String>),
    content: impl FnOnce() -> Result<MimePart<'static>>,
) -> Result<Outgoing> {
    let sender = wire_address(&account.email)?;
    let mut recipients = Vec::new();
    let to = mailboxes(&draft.to, &mut recipients)?;
    let cc = mailboxes(&draft.cc, &mut recipients)?;
    mailboxes(&draft.bcc, &mut recipients)?;
    if recipients.is_empty() {
        return invalid("Add at least one recipient");
    }
    let content = content()?;

    let to = if to.is_empty() && cc.is_empty() {
        // Some servers reject mail with no visible recipient field.
        Mailbox::new_group(Some("undisclosed-recipients"), Vec::new())
    } else {
        Mailbox::new_list(to)
    };
    let message_id = new_message_id(&sender);
    let message = MessageBuilder::new()
        .message_id(message_id.clone())
        .date(Date::now())
        .from(mailbox(&account.display_name, &sender));
    let raw = finish(message, to, cc, draft, thread, content)?;
    Ok(Outgoing {
        raw,
        message_id,
        sender,
        recipients,
    })
}

pub fn build_draft(
    draft: &Draft,
    account: &Account,
    key: &str,
    references: &[String],
    original: Option<&[u8]>,
) -> Result<(Vec<u8>, String)> {
    let content = match original {
        Some(original) => MimePart::raw(draft::content(original)),
        None => {
            // Text only and not flowed, so that whatever opens it next gets
            // the text exactly as it was typed.
            let body = draft.body.replace("\r\n", "\n").replace('\r', "\n");
            let plain = ContentType::new("text/plain").attribute("charset", "utf-8");
            let size = body.len();
            with_attachments(MimePart::new(plain, body), draft, size)?
        }
    };
    let list = |list: &[Address]| Mailbox::new_list(list.iter().map(unfinished).collect());
    let from = Address {
        name: account.display_name.clone(),
        email: account.email.clone(),
    };
    let message_id = new_message_id(&account.email);
    let written = draft.updated_at.min(Date::now().date);
    let mut message = MessageBuilder::new()
        .message_id(message_id.clone())
        .date(Date::new(written))
        .from(unfinished(&from))
        .header(DRAFT_HEADER, Raw::new(key.to_owned()));
    if !draft.bcc.is_empty() {
        message = message.bcc(list(&draft.bcc));
    }
    let cc = draft.cc.iter().map(unfinished).collect();
    let thread = thread_ids(None, references);
    let raw = finish(message, list(&draft.to), cc, draft, thread, content)?;
    Ok((raw, message_id))
}

/// An address as far as it was typed. Never fails.
fn unfinished(address: &Address) -> Mailbox<'static> {
    let email = address.email.trim();
    if let Ok(email) = wire_address(email) {
        return mailbox(&address.name, &email);
    }
    let harmless = |b: u8| b.is_ascii_graphic() && !b"<>()[],;:\\\"".contains(&b);
    if !email.is_empty() && email.len() <= 254 && email.bytes().all(harmless) {
        return mailbox(&address.name, email);
    }
    let name = clean_line(&format!("{} {email}", address.name));
    Mailbox::new_address(Some(name), String::new())
}

fn new_message_id(sender: &str) -> String {
    let domain = sender
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .filter(|d| wire_id(d).is_some_and(|id| id == *d))
        .unwrap_or("localhost");
    let unique = mime::hex_digest(format!("{} {sender}", make_boundary(".")).as_bytes());
    format!("{unique}@{domain}")
}

/// `size` is that of the text, which counts towards the limit.
fn with_attachments(
    content: MimePart<'static>,
    draft: &Draft,
    size: usize,
) -> Result<MimePart<'static>> {
    let mut budget = MAX_SIZE.checked_sub(size as u64).ok_or_else(too_large)?;
    let mut parts = vec![content];
    for path in &draft.attachments {
        parts.push(attachment(path, &mut budget)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        MimePart::new("multipart/mixed", parts)
    })
}

fn finish(
    mut message: MessageBuilder<'static>,
    to: Mailbox<'static>,
    cc: Vec<Mailbox<'static>>,
    draft: &Draft,
    (in_reply_to, chain): (Option<String>, Vec<String>),
    content: MimePart<'static>,
) -> Result<Vec<u8>> {
    if !matches!(&to, Mailbox::List(list) if list.is_empty()) {
        message = message.to(to);
    }
    if !cc.is_empty() {
        message = message.cc(Mailbox::new_list(cc));
    }
    message = message.subject(clean_line(&draft.subject));
    if let Some(id) = in_reply_to {
        message = message.in_reply_to(id);
    }
    if !chain.is_empty() {
        message = message.references(MessageId::new_list(chain.into_iter()));
    }
    message
        .body(content)
        .write_to_vec()
        .map_err(|e| Error::Invalid(format!("The message could not be written: {e}")))
}
