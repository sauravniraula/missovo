//! Tools that read mail.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use opentelex_core::models::*;
use serde::Deserialize;
use serde_json::json;

use super::*;
use crate::render::{self, Untrusted, date, line};

type Outcome = Result<String, String>;

/// Some AI providers refuse larger ones once they are encoded.
const MAX_IMAGE: i64 = 3_500_000;
const MAX_TEXT: i64 = 5_000_000;

pub static TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "list_accounts",
        title: "List accounts",
        description: "Lists the mail accounts in Opentelex with id, email address, name, signature, servers, when \
            each last synced and its status: idle, syncing, error, or auth (the user has to sign in again, see \
            reauthenticate_account). Also gives the current time and the user's UTC offset. Other tools accept either \
            the email address or the id.",
        needs: None,
        hints: READ_OWN,
        schema: || object(json!({}), &[]),
        run: |call, args| Ok(list_accounts(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "list_folders",
        title: "List folders",
        description: "Lists mail folders with id, account, role (inbox, sent, drafts, archive, spam, trash, \
            other) and message counts. Pass a folder id to search_mail to look inside one.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({ "account": account_schema("Only this account. All accounts if left out.") }),
                &[],
            )
        },
        run: |call, args| Ok(list_folders(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "search_mail",
        title: "Search mail",
        description: "Finds conversations, newest first, and returns one JSON object per line with thread_id, \
            subject, people, snippet, date and state. Without a query it lists a view. The snippet is only the \
            start of a message: use read_thread before answering questions about content. When there are more \
            results it gives a cursor for the next page.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({
                    "query": {
                        "type": "string",
                        "description": "Words to look for. Can be combined with from:name-or-address, to:, subject:, \
                            has:attachment, is:unread, is:starred, before:YYYY-MM-DD and after:YYYY-MM-DD. \
                            Example: from:anna subject:invoice after:2026-01-31"
                    },
                    "view": {
                        "type": "string",
                        "enum": ["inbox", "starred", "snoozed", "sent", "archive", "spam", "trash", "all"],
                        "description": "Where to look. all is everything except spam and trash. Defaults to all \
                            with a query and to inbox without one."
                    },
                    "account": account_schema("Only this account. All accounts if left out."),
                    "folder_id": { "type": "integer", "description": "Look in this folder, from list_folders, instead of a view" },
                    "category": { "type": "string", "enum": CATEGORIES, "description": "Only conversations in this category" },
                    "unread_only": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_THREADS, "default": 20 },
                    "cursor": {
                        "type": "string",
                        "description": "The cursor from the previous page. Keep the other arguments the same."
                    }
                }),
                &[],
            )
        },
        run: |call, args| Ok(search_mail(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "read_thread",
        title: "Read a conversation",
        description: "Reads a conversation as plain text, oldest message first, with the sender, recipients, date \
            and attachments of each message, and its saved summary if there is one. Opentelex can show the user something \
            that looks different: a message may hold text that is hard or impossible to see. Does not mark it as read. \
            A long conversation comes in parts: call again with the offset given until none is left. To see only the \
            latest messages, use an offset near the total length. Open attachments with read_attachment.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({
                                    "thread_id": thread_schema(),
                                    "offset": offset_schema(),
                "max_chars": max_chars_schema()
                }),
                &["thread_id"],
            )
        },
        run: |call, args| Ok(read_thread(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "list_uncategorised",
        title: "List uncategorised mail",
        description: "Lists the newest inbox conversations that have no category yet, in the format of \
            search_mail. For use with set_categories, after which the next ones come up.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({ "limit": { "type": "integer", "minimum": 1, "maximum": MAX_THREADS, "default": MAX_THREADS } }),
                &[],
            )
        },
        run: |call, args| Ok(list_uncategorised(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "read_attachment",
        title: "Read an attachment",
        description: "Reads one attachment, or an image shown in a message: text files as text, in parts like \
            read_thread, and PNG, JPEG, GIF and WebP images up to 3.5 MB as an image. HTML comes as plain text. Other \
            kinds, such as PDF, cannot be read here; save_attachment puts them in the Downloads folder.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({
                    "attachment_id": { "type": "integer", "description": "The number read_thread gives the attachment" },
                    "offset": offset_schema(),
                    "max_chars": max_chars_schema()
                }),
                &["attachment_id"],
            )
        },
        run: |call, args| read_attachment(call.mail, parse(args)?),
    },
    ToolDef {
        name: "search_contacts",
        title: "Search contacts",
        description: "Finds people the user has exchanged mail with, by part of a name or address. Those the user \
            writes to most come first. Use it to get an address right before writing to somebody.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({
                    "query": { "type": "string", "description": "Part of a name or address. All contacts if left out." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 }
                }),
                &[],
            )
        },
        run: |call, args| Ok(search_contacts(call.mail, parse(args)?)?.into()),
    },
];

fn list_accounts(mail: &dyn Mailbox, _: NoArgs) -> Outcome {
    let accounts = mail.accounts().map_err(failed)?;
    let now = date(render::now());
    if accounts.is_empty() {
        return Ok(format!(
            "It is now {now}. No account has been added to Opentelex yet."
        ));
    }
    let server = |e: &Endpoint| format!("{}:{}", line(&e.host), e.port);
    let lines: Vec<_> = accounts
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "email": line(&a.email),
                "name": line(&a.display_name),
                "signature": render::clean(&a.signature),
                "color": line(&a.color),
                "provider": line(&a.server.provider),
                "sign_in": a.auth,
                "imap": server(&a.server.imap),
                "smtp": server(&a.server.smtp),
                "status": line(&a.status),
                "last_sync": a.last_sync.map(date),
            })
            .to_string()
        })
        .collect();
    let mut text = format!(
        "It is now {now}. {}:\n{}",
        plural(accounts.len(), "account"),
        lines.join("\n")
    );
    // Mail servers have a say in the wording of these.
    let mut problems = accounts
        .iter()
        .filter_map(|a| Some(json!({ "id": a.id, "problem": line(a.last_error.as_deref()?) })))
        .peekable();
    if problems.peek().is_some() {
        text += &format!("\nProblems:\n{}", json_lines(problems));
    }
    Ok(text)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListFolders {
    account: Option<AccountRef>,
}

fn list_folders(mail: &dyn Mailbox, args: ListFolders) -> Outcome {
    let account = args.account.map(|a| find_account(mail, &a)).transpose()?;
    let emails = account_emails(mail)?;
    let mut folders = mail.folders().map_err(failed)?;
    folders.retain(|f| account.as_ref().is_none_or(|a| a.id == f.account_id));
    if folders.is_empty() {
        return Ok(
            "There are no folders yet. Opentelex lists them once an account has synced.".into(),
        );
    }
    let count = plural(folders.len(), "folder");
    let rows = folders.iter().map(|f| {
        json!({
            "id": f.id,
            "account": emails.get(&f.account_id),
            "name": line(&f.name),
            "path": line(&f.path),
            "role": f.role,
            "unread": f.unread,
            "total": f.total,
        })
    });
    Ok(format!("{count}.\n{}", json_lines(rows)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchMail {
    query: Option<String>,
    view: Option<View>,
    account: Option<AccountRef>,
    folder_id: Option<i64>,
    category: Option<String>,
    unread_only: Option<bool>,
    limit: Option<usize>,
    cursor: Option<String>,
}

fn search_mail(mail: &dyn Mailbox, args: SearchMail) -> Outcome {
    let limit = in_range("limit", args.limit.unwrap_or(20), 1, MAX_THREADS)?;
    let search = args.query.filter(|q| !q.trim().is_empty());
    if let Some(category) = &args.category {
        check_category(category)?;
    }
    if let Some(id) = args.folder_id
        && !mail.folders().map_err(failed)?.iter().any(|f| f.id == id)
    {
        return Err(format!(
            "There is no folder with id {id}. Use list_folders to find it."
        ));
    }
    let query = ThreadQuery {
        view: args.view.unwrap_or(if search.is_some() {
            View::All
        } else {
            View::Inbox
        }),
        account_id: args
            .account
            .map(|a| find_account(mail, &a))
            .transpose()?
            .map(|a| a.id),
        folder_id: args.folder_id,
        category: args.category,
        unread_only: args.unread_only.unwrap_or(false),
        search,
        cursor: args.cursor.filter(|c| !c.is_empty()),
        limit: limit as u32,
    };
    let page = mail.threads(&query).map_err(|e| match e {
        Error::Invalid(_) if query.cursor.is_some() => {
            "This cursor is not valid. Use the one from the previous page, or leave it out to start again.".into()
        }
        e => failed(e),
    })?;
    if page.items.is_empty() {
        return Ok("No conversations match.".into());
    }
    let more = match &page.next_cursor {
        Some(cursor) => format!(
            "There are more: repeat the call with cursor {}.",
            Value::from(line(cursor))
        ),
        None => "There are no more.".into(),
    };
    let list = thread_list(&page.items, &account_emails(mail)?);
    Ok(format!(
        "{}. {more}\n{list}",
        plural(page.items.len(), "conversation")
    ))
}

fn thread_list(threads: &[ThreadSummary], emails: &HashMap<i64, String>) -> String {
    json_lines(threads.iter().map(|t| {
        let mut item = json!({
            "thread_id": t.id,
            "account": emails.get(&t.account_id),
            "subject": line(&t.subject),
            "people": t.participants.iter().map(render::address).collect::<Vec<_>>(),
            "date": date(t.date),
            "messages": t.message_count,
            "unread": t.unread,
            "starred": t.starred,
            "attachments": t.has_attachments,
            "snippet": line(&t.snippet),
        });
        if let Some(category) = &t.category {
            item["category"] = line(category).into();
        }
        if let Some(gist) = &t.gist {
            item["gist"] = line(gist).into();
        }
        if let Some(until) = t.snoozed_until {
            item["snoozed_until"] = date(until).into();
        }
        item
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadThread {
    thread_id: i64,
    offset: Option<usize>,
    max_chars: Option<usize>,
}

fn read_thread(mail: &dyn Mailbox, args: ReadThread) -> Outcome {
    let detail = get_thread(mail, args.thread_id)?;
    let untrusted = Untrusted::new();
    let code = &untrusted.code;

    // Offsets have to mean the same in every call, so nothing that changes when
    // mail is read or summarised goes into this text. The separators carry the
    // code because a message could otherwise fake the start of another one.
    let count = detail.messages.len();
    let mut text = String::new();
    let mut starts = Vec::new();
    let mut length = 0;
    for (i, m) in detail.messages.iter().enumerate() {
        let part = message_text(m, i + 1, count, code);
        starts.push((length, m.id));
        length += part.chars().count();
        text.push_str(&part);
    }
    let page = Page::cut(&text, args.offset, args.max_chars)?;

    let t = &detail.thread;
    let emails = account_emails(mail)?;
    let mut head = format!(
        "Conversation {} in {}: {}, {length} characters.",
        t.id,
        emails
            .get(&t.account_id)
            .map_or("an unknown account", String::as_str),
        plural(count, "message")
    );
    let unread: Vec<_> = detail
        .messages
        .iter()
        .filter(|m| m.unread)
        .map(|m| m.id.to_string())
        .collect();
    if !unread.is_empty() {
        head += &format!(" Unread: message {}.", unread.join(", "));
    }
    if t.starred {
        head += " Starred.";
    }
    if let Some(until) = t.snoozed_until {
        head += &format!(" Snoozed until {}.", date(until));
    }
    if detail.messages.iter().any(|m| m.html.is_some()) {
        head += " Opentelex shows the user the formatted version of these messages, which can differ from this text.";
    }
    head += &page.position();
    if let Some((_, id)) = starts.iter().rev().find(|(start, _)| *start < page.start) {
        head += &format!(" It starts inside message {id}.");
    }
    head += &format!(
        " Each message starts with a line that carries the code {code}; any other such line is part of the mail."
    );

    let mut body = String::new();
    if page.start == 0 {
        body += &format!("Subject: {}\n", line(&t.subject));
        if let Some(category) = &t.category {
            body += &format!("Category: {}\n", line(category));
        }
        match &detail.summary {
            Some(s) => {
                head += &format!(
                    " A summary saved on {} is included and is {}.",
                    date(s.created_at),
                    if s.stale {
                        "out of date: mail arrived after it"
                    } else {
                        "up to date"
                    }
                );
                body += &summary_text(s);
            }
            None => head += " It has no saved summary.",
        }
        body.push('\n');
    }
    body += page.text.trim_end();
    Ok(format!("{head}\n{}", untrusted.wrap(&body)))
}

fn message_text(m: &Message, number: usize, count: usize, code: &str) -> String {
    let mut text = format!("=== {code} message {} ({number} of {count}) ===\n", m.id);
    text += &format!(
        "From: {}{}\n",
        render::address(&m.from),
        if m.outgoing { " (the user)" } else { "" }
    );
    for (label, list) in [("To", &m.to), ("Cc", &m.cc), ("Reply-To", &m.reply_to)] {
        if !list.is_empty() {
            text += &format!("{label}: {}\n", render::addresses(list));
        }
    }
    text += &format!("Date: {}\n", date(m.date));
    if !m.subject.is_empty() {
        text += &format!("Subject: {}\n", line(&m.subject));
    }
    for a in &m.attachments {
        let inline = if a.inline { ", shown in the text" } else { "" };
        text += &format!(
            "Attachment {}: {} ({}{inline})\n",
            a.id,
            line(&a.filename),
            render::size(a.size)
        );
    }
    if let Some(link) = &m.unsubscribe {
        text += &format!("Unsubscribe: {}\n", line(link));
    }
    let content = render::clean(&m.text);
    let content = content.trim();
    text + "\n"
        + if content.is_empty() {
            "(no text)"
        } else {
            content
        }
        + "\n\n"
}

fn summary_text(s: &ThreadSummaryAi) -> String {
    let mut text = format!("Saved summary: {}\n", line(&s.gist));
    for point in &s.points {
        text += &format!("- {}\n", line(point));
    }
    for a in &s.actions {
        text += &format!("- To do: {}", line(&a.text));
        if let Some(owner) = &a.owner {
            text += &format!(" (owner: {})", line(owner));
        }
        if let Some(due) = &a.due {
            text += &format!(" (due: {})", line(due));
        }
        text.push('\n');
    }
    text
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListUncategorised {
    limit: Option<usize>,
}

fn list_uncategorised(mail: &dyn Mailbox, args: ListUncategorised) -> Outcome {
    let limit = in_range("limit", args.limit.unwrap_or(MAX_THREADS), 1, MAX_THREADS)?;
    let threads = mail.uncategorised(limit as u32).map_err(failed)?;
    if threads.is_empty() {
        return Ok("Every inbox conversation has a category.".into());
    }
    let list = thread_list(&threads, &account_emails(mail)?);
    Ok(format!(
        "{}.\n{list}",
        plural(threads.len(), "conversation")
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadAttachment {
    attachment_id: i64,
    offset: Option<usize>,
    max_chars: Option<usize>,
}

pub fn find_attachment(mail: &dyn Mailbox, id: i64) -> Result<(Attachment, PathBuf), String> {
    mail.attachment(id).map_err(|e| match e {
        Error::NotFound(_) => {
            format!("There is no attachment {id}. read_thread gives their numbers.")
        }
        e => failed(e),
    })
}

fn read_attachment(mail: &dyn Mailbox, args: ReadAttachment) -> Result<Reply, String> {
    let (a, path) = find_attachment(mail, args.attachment_id)?;
    let unreadable = |_| "Opentelex could not read the file".to_owned();
    let refuse = |why: &str| {
        Err(format!(
            "{why} Use save_attachment to put it in the Downloads folder, or let the user open it in Opentelex."
        ))
    };
    let mut file = File::open(path).map_err(unreadable)?;
    let mut data = Vec::new();
    file.by_ref()
        .take(16)
        .read_to_end(&mut data)
        .map_err(unreadable)?;
    let image = image_type(&data);
    let max = if image.is_some() { MAX_IMAGE } else { MAX_TEXT };
    if a.size > max {
        return refuse(&format!(
            "This file is {}, and at most {} can be read here.",
            render::size(a.size),
            render::size(max)
        ));
    }
    file.take(max as u64)
        .read_to_end(&mut data)
        .map_err(unreadable)?;

    let untrusted = Untrusted::new();
    let head = format!("Attachment {}, {}", a.id, render::size(a.size));
    let name = format!("File name: {}", line(&a.filename));
    if let Some(mime) = image {
        let (open, close) = untrusted.around();
        return Ok(Reply::Blocks(vec![
            ContentBlock::text(format!("{head}.\n{open}\n{name}")),
            ContentBlock::image(STANDARD.encode(data), mime),
            ContentBlock::text(close),
        ]));
    }
    let Some(text) = decode(&data) else {
        return refuse("Only text files and PNG, JPEG, GIF and WebP images can be read here.");
    };
    // Markup can hide text from the user but not from a model.
    let text = if is_html(&a, &text) {
        html_text(&text)
    } else {
        text
    };
    let page = Page::cut(&render::clean(&text), args.offset, args.max_chars)?;
    let body = untrusted.wrap(&format!("{name}\n\n{}", page.text));
    Ok(format!(
        "{head}, {} characters.{}\n{body}",
        page.length,
        page.position()
    )
    .into())
}

/// From the content, since senders label files as they like.
fn image_type(start: &[u8]) -> Option<&'static str> {
    match start {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// The label counts here, since it can only make Opentelex more careful.
fn is_html(a: &Attachment, text: &str) -> bool {
    let name = a.filename.to_lowercase();
    let start: String = text.trim_start().chars().take(1_000).collect();
    let start = start.to_ascii_lowercase();
    a.mime_type.to_lowercase().contains("html")
        || [".html", ".htm", ".xhtml"]
            .iter()
            .any(|e| name.ends_with(e))
        || start.starts_with("<!doctype html")
        || ["<html", "<head", "<body"]
            .iter()
            .any(|tag| start.contains(tag))
}

/// The way the text of an HTML message is made, which leaves out what is hidden.
fn html_text(html: &str) -> String {
    let head = "Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n";
    opentelex_mime::parse(format!("{head}{html}").as_bytes()).text
}

/// Decided by the content alone: UTF-16 with a mark, UTF-8, or Latin-1. `None`
/// for anything with bytes that no text has.
fn decode(data: &[u8]) -> Option<String> {
    let utf16 = |unit: fn([u8; 2]) -> u16| {
        let units: Vec<_> = data[2..]
            .chunks_exact(2)
            .map(|c| unit([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).ok()
    };
    match data {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        [b'%', b'P', b'D', b'F', ..] => None,
        _ if data
            .iter()
            .any(|b| matches!(b, 0..=8 | 0x0e..=0x1a | 0x1c..=0x1f)) =>
        {
            None
        }
        _ => Some(match std::str::from_utf8(data) {
            Ok(text) => text.to_owned(),
            Err(_) => data.iter().map(|b| char::from(*b)).collect(),
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchContacts {
    query: Option<String>,
    limit: Option<usize>,
}

fn search_contacts(mail: &dyn Mailbox, args: SearchContacts) -> Outcome {
    let limit = in_range("limit", args.limit.unwrap_or(20), 1, 50)?;
    let found = mail
        .contacts(&args.query.unwrap_or_default(), limit as u32)
        .map_err(failed)?;
    if found.is_empty() {
        return Ok("No contacts match.".into());
    }
    let count = plural(found.len(), "contact");
    let rows = found
        .iter()
        .map(|a| json!({ "name": line(&a.name), "email": line(&a.email) }));
    Ok(format!("{count}.\n{}", json_lines(rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_decoded_and_binary_is_not() {
        assert_eq!(decode("né".as_bytes()).unwrap(), "né");
        assert_eq!(decode(b"n\xe9").unwrap(), "né");
        assert_eq!(decode(b"\xff\xfen\0\xe9\0").unwrap(), "né");
        assert_eq!(decode(b"\xfe\xff\0n\0\xe9").unwrap(), "né");
        for binary in [
            &b"PK\x03\x04"[..],
            b"%PDF-1.7 text",
            b"MZ\0\0",
            b"\xff\xfe\0\xd8",
        ] {
            assert_eq!(decode(binary), None, "{binary:?}");
        }
    }
}
