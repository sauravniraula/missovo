//! Cleaning up a large mailbox in a few calls: summarise, preview, apply, and
//! undo. No list of conversations has to pass through the model.

use opentelex_core::store::{BatchStatus, BulkAction, GroupBy, Include, SenderGroup, ThreadLine};
use serde::Deserialize;
use serde_json::json;

use super::filters::{self, Filters};
use super::*;
use crate::render::{self, date, day, line, short};

type Outcome = Result<String, String>;

const MAX_GROUPS: usize = 200;
/// Senders listed in a preview. The rest is a number.
const MAX_SHOWN: usize = 25;
const RECENT: u32 = 10;

/// Reads, but keeps the list it has made.
const PREVIEW: Hints = Hints {
    idempotent: false,
    ..READ
};

pub static TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "summarize_mail",
        title: "Summarise by sender",
        description: "Shows who fills a mailbox: counts matching conversations by sender address or domain, largest \
            first, with unread count, dates, whether it is bulk mail and sample subjects, and gives the totals. Reads \
            everything that matches, however much, so it is the place to start cleaning up. The way from here: \
            summarize_mail to see what is there, preview_bulk_update to see exactly what a change would do, \
            apply_bulk_update to do it, check_bulk_update to follow it to the mail server, and undo_bulk_update to take \
            it back. A conversation counts for the sender of its latest received message. bulk is true, false or partly.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                filters::schema(
                    "inbox",
                    json!({
                        "group_by": { "type": "string", "enum": ["sender", "domain"], "default": "sender" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": MAX_GROUPS, "default": 50, "description": "Groups to return" },
                        "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Groups to pass over, for the next page" }
                    }),
                ),
                &[],
            )
        },
        run: |call, mut args| {
            let filters = Filters::take(&mut args)?;
            Ok(summarize_mail(call.mail, filters, parse(args)?)?.into())
        },
    },
    ToolDef {
        name: "preview_bulk_update",
        title: "Preview a bulk change",
        description: "Shows what trashing, archiving or marking as read everything that matches would do, and changes \
            nothing. Any number of conversations. Gives the exact count, a breakdown by sender, a sample, and a \
            preview_id for apply_bulk_update, which changes just these conversations and never mail that arrives later. \
            Leaves out conversations that are starred, have attachments or that the user has written in, unless \
            included, and says how many. Check the senders for anything the user would miss, narrow the filters if \
            there is, and show the user the result before applying unless they have asked for exactly this.",
        needs: None,
        hints: PREVIEW,
        schema: || {
            object(
                filters::schema(
                    "inbox",
                    json!({
                        "action": {
                            "type": "string", "enum": ["trash", "archive", "read"],
                            "description": "trash moves to the trash folder and deletes nothing for good. read marks as read."
                        },
                        "include_starred": { "type": "boolean", "default": false },
                        "include_attachments": { "type": "boolean", "default": false, "description": "Also change conversations with attached files" },
                        "include_replied": { "type": "boolean", "default": false, "description": "Also change conversations the user has written in" }
                    }),
                ),
                &["action"],
            )
        },
        run: |call, mut args| {
            let filters = Filters::take(&mut args)?;
            Ok(preview(call.mail, filters, parse(args)?)?.into())
        },
    },
    ToolDef {
        name: "apply_bulk_update",
        title: "Apply a bulk change",
        description: "Carries out a preview from preview_bulk_update: changes the conversations in it and no others. \
            One that has got new mail or a star since, or was moved, is left alone. A preview works once and for 30 \
            minutes. The change is made in Opentelex at once and on the mail server over the next minutes. Returns a \
            batch_id: check_bulk_update tells how far the server is, undo_bulk_update takes all of it back.",
        needs: Some(Switch::Changes),
        hints: DESTROY,
        schema: || {
            object(
                json!({ "preview_id": { "type": "string", "description": "From preview_bulk_update" } }),
                &["preview_id"],
            )
        },
        run: |call, args| Ok(apply(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "check_bulk_update",
        title: "Check a bulk change",
        description: "Tells how far the mail server has got with a bulk change, or with undoing it: messages confirmed, \
            waiting and refused, with the reasons. Until it says finished, do not report the change as done on the \
            server. Without a batch_id it lists the latest bulk changes.",
        needs: None,
        hints: READ,
        schema: || {
            object(
                json!({ "batch_id": { "type": "string", "description": "From apply_bulk_update" } }),
                &[],
            )
        },
        run: |call, args| Ok(check(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "undo_bulk_update",
        title: "Undo a bulk change",
        description: "Takes back a whole batch of apply_bulk_update: every message returns to the folder it came from, \
            or to unread. Works once per batch, for 30 days, also while the server is still busy with the change. \
            Messages that were changed again since stay as they are. The server follows; see check_bulk_update.",
        needs: Some(Switch::Changes),
        hints: SET,
        schema: || {
            object(
                json!({ "batch_id": { "type": "string", "description": "From apply_bulk_update or check_bulk_update" } }),
                &["batch_id"],
            )
        },
        run: |call, args| Ok(undo(call.mail, parse(args)?)?.into()),
    },
];

/// `count` with its noun and the thousands apart.
fn many(count: i64, one: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{} {one}{s}", render::number(count))
}

fn senders<'a>(groups: impl Iterator<Item = &'a SenderGroup>) -> Vec<Value> {
    groups
        .map(|g| {
            let mut row = json!({
                "sender": short(&g.sender, 200),
                "conversations": g.conversations,
                "unread": g.unread,
                "oldest": day(g.oldest),
                "newest": day(g.newest),
                "bulk": match g.bulk {
                    0 => json!(false),
                    n if n == g.conversations => json!(true),
                    _ => json!("partly"),
                },
                "subjects": g.subjects.iter().map(|s| short(s, 80)).collect::<Vec<_>>(),
            });
            let name = short(&g.name, 60);
            if !name.is_empty() {
                row["name"] = name.into();
            }
            row
        })
        .collect()
}

/// The compact form of a conversation.
pub fn thread_row(t: &ThreadLine) -> Value {
    json!({
        "thread_id": t.id,
        "sender": short(&t.sender, 200),
        "subject": short(&t.subject, 120),
        "date": day(t.date),
        "messages": t.messages,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummarizeMail {
    group_by: Option<By>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum By {
    Sender,
    Domain,
}

fn summarize_mail(mail: &dyn Mailbox, filters: Filters, args: SummarizeMail) -> Outcome {
    let limit = in_range("limit", args.limit.unwrap_or(50), 1, MAX_GROUPS)?;
    let offset = args.offset.unwrap_or(0);
    let query = filters.exact(mail)?;
    let (by, noun) = match args.group_by.unwrap_or(By::Sender) {
        By::Sender => (GroupBy::Address, "sender"),
        By::Domain => (GroupBy::Domain, "domain"),
    };
    let found = mail.summarize(&query, by).map_err(failed)?;
    let place = filters::place(mail, &query)?;
    let unchecked = match found.unchecked {
        0 => String::new(),
        n => format!(
            " For {} stored by an older version of Opentelex, mailing-list headers are still being fetched, so bulk mail \
             may be undercounted.",
            many(n, "message")
        ),
    };
    let count = found.groups.len();
    if count == 0 {
        return Ok(format!("No conversations match in {place}.{unchecked}"));
    }
    if offset >= count {
        return Err(format!(
            "offset {offset} is past the end: there are {count} {noun}s"
        ));
    }
    let end = count.min(offset + limit);
    let more = if end < count {
        format!(" Continue with offset {end}.")
    } else {
        String::new()
    };
    let rows = senders(found.groups[offset..end].iter());
    Ok(format!(
        "{} from {} in {place}: {} unread, {} bulk mail.{unchecked} These are {noun}s {} to {end}, largest first.{more}\n{}",
        many(found.conversations, "conversation"),
        many(count as i64, noun),
        render::number(found.unread),
        render::number(found.bulk),
        offset + 1,
        json_lines(rows.into_iter())
    ))
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Change {
    Trash,
    Archive,
    Read,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    action: Change,
    include_starred: Option<bool>,
    include_attachments: Option<bool>,
    include_replied: Option<bool>,
}

fn preview(mail: &dyn Mailbox, filters: Filters, args: Preview) -> Outcome {
    let query = filters.exact(mail)?;
    let action = match args.action {
        Change::Trash => BulkAction::Trash,
        Change::Archive => BulkAction::Archive,
        Change::Read => BulkAction::Read,
    };
    let include = Include {
        starred: args.include_starred.unwrap_or(false),
        attachments: args.include_attachments.unwrap_or(false),
        replied: args.include_replied.unwrap_or(false),
    };
    let found = mail
        .preview_batch(&query, action, include, render::now())
        .map_err(failed)?;
    let place = filters::place(mail, &query)?;

    let mut left = String::new();
    let skipped = &found.skipped;
    if skipped.total > 0 {
        let reasons: Vec<String> = [
            (skipped.starred, "starred", "include_starred"),
            (
                skipped.attachments,
                "with attachments",
                "include_attachments",
            ),
            (
                skipped.replied,
                "the user has written in",
                "include_replied",
            ),
        ]
        .iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, why, include)| format!("{} {why} ({include})", render::number(*count)))
        .collect();
        left += &format!(
            " Skipped: {}, namely {}.",
            many(skipped.total, "matching conversation"),
            reasons.join(", ")
        );
        if reasons.len() > 1 {
            left += " One can have several of these reasons.";
        }
    }
    if skipped.unchanged > 0 {
        left += &format!(
            " {} match but would not change.",
            render::number(skipped.unchanged)
        );
    }
    let Some(id) = &found.id else {
        return Ok(format!("There is nothing to change in {place}.{left}"));
    };

    let shown = found.senders.len().min(MAX_SHOWN);
    let body = [
        vec![format!(
            "Senders, {shown} of {}, largest first:",
            found.senders.len()
        )],
        text(senders(found.senders[..shown].iter())),
        vec!["Sample, from the newest to the oldest:".into()],
        text(found.sample.iter().map(thread_row).collect()),
    ]
    .concat()
    .join("\n");
    Ok(format!(
        "Nothing has been changed yet. This would {} exactly {} in {place}, {} of them unread, from {}.{left} To do it, \
         call apply_bulk_update with preview_id {id} before {}.\n{}",
        match action {
            BulkAction::Trash => "move to the trash",
            BulkAction::Archive => "archive",
            BulkAction::Read => "mark as read",
        },
        many(found.conversations, "conversation"),
        render::number(found.unread),
        many(found.senders.len() as i64, "sender"),
        date(found.expires_at),
        Untrusted::new().wrap(&body)
    ))
}

fn text(rows: Vec<Value>) -> Vec<String> {
    rows.iter().map(Value::to_string).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    preview_id: String,
}

fn apply(mail: &dyn Mailbox, args: Apply) -> Outcome {
    let done = mail
        .apply_batch(&args.preview_id, render::now())
        .map_err(|e| match e {
            Error::NotFound("Preview") => {
                "Nothing was changed. There is no preview with this preview_id. Make one with preview_bulk_update.".into()
            }
            e => format!("Nothing was changed. {}.", failed(e)),
        })?;
    let left = match done.changed_since {
        0 => String::new(),
        n => format!(
            " {} of the preview left alone, because of new mail, a new star or a move since then.",
            if n == 1 {
                "1 conversation was".into()
            } else {
                format!("{} conversations were", render::number(n))
            }
        ),
    };
    if done.conversations == 0 {
        return Ok(format!("Nothing had to be changed.{left}"));
    }
    Ok(format!(
        "Changed {} ({}) in Opentelex.{left} The mail server has not confirmed anything yet: check_bulk_update with \
         batch_id {} tells when it has. undo_bulk_update with the same batch_id takes all of it back.",
        many(done.conversations, "conversation"),
        many(done.messages, "message"),
        line(&args.preview_id)
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    batch_id: Option<String>,
}

fn no_batch(e: Error) -> String {
    match e {
        Error::NotFound("Batch") => {
            "There is no bulk change with this batch_id. check_bulk_update without one lists the latest.".into()
        }
        e => failed(e),
    }
}

fn check(mail: &dyn Mailbox, args: Check) -> Outcome {
    if let Some(id) = args.batch_id.filter(|id| !id.trim().is_empty()) {
        let status = mail.batch_status(&id).map_err(no_batch)?;
        return progress(mail, &status);
    }
    let batches = mail.recent_batches(RECENT).map_err(failed)?;
    if batches.is_empty() {
        return Ok("There has been no bulk change in the last 30 days.".into());
    }
    let lines: Vec<String> = batches.iter().map(progress_line).collect();
    Ok(format!("The latest bulk changes:\n{}", lines.join("\n")))
}

/// Holds nothing that comes from mail or a server.
fn progress_line(s: &BatchStatus) -> String {
    let action = match s.action {
        BulkAction::Trash => "trash",
        BulkAction::Archive => "archive",
        BulkAction::Read => "read",
    };
    let undone = match s.undone_at {
        Some(at) => format!(", undone {}", date(at)),
        None => String::new(),
    };
    let what = if s.undone_at.is_some() {
        "undoing it"
    } else {
        "it"
    };
    let state = if s.waiting > 0 {
        format!("The mail server is still busy with {what}")
    } else if s.synced == s.messages {
        format!("Finished: the mail server has confirmed all of {what}")
    } else if s.failed > 0 {
        format!("Finished with failures: the mail server has refused some of {what}")
    } else {
        "Finished, except for messages that were changed or removed since".into()
    };
    let mut counts = vec![
        format!("{} confirmed", render::number(s.synced)),
        format!("{} waiting", render::number(s.waiting)),
        format!("{} refused", render::number(s.failed)),
    ];
    if s.changed_since > 0 {
        counts.push(format!(
            "{} changed again since",
            render::number(s.changed_since)
        ));
    }
    if s.gone > 0 {
        counts.push(format!(
            "{} no longer in Opentelex, so not known",
            render::number(s.gone)
        ));
    }
    format!(
        "batch_id {}: {action}, applied {}{undone}, {}. {state}. Of {}: {}.",
        line(&s.id),
        date(s.applied_at),
        many(s.conversations, "conversation"),
        many(s.messages, "message"),
        counts.join(", ")
    )
}

fn progress(mail: &dyn Mailbox, s: &BatchStatus) -> Outcome {
    let mut head = progress_line(s);
    let accounts = mail.accounts().map_err(failed)?;
    for (id, count) in &s.waiting_in {
        let Some(account) = accounts.iter().find(|a| a.id == *id) else {
            continue;
        };
        head += &format!(
            " {} waiting in {}",
            render::number(*count),
            line(&account.email)
        );
        head += match account.status.as_str() {
            "auth" => ", where the user has to sign in again first (see reauthenticate_account).",
            "error" => ", which cannot be reached at the moment (see list_accounts).",
            _ => ".",
        };
    }
    if s.waiting > 0 {
        head += " Check again in a minute.";
    }
    if s.failed > 0 {
        head += " What was refused is back where it was in Opentelex too.";
    }
    let mut body = Vec::new();
    if !s.retrying.is_empty() {
        body.push("The mail server put some off, and Opentelex will try them again:".into());
        body.extend(s.retrying.iter().map(|e| short(e, 300)));
    }
    if !s.failures.is_empty() {
        body.push("Refused, the first conversations:".into());
        body.extend(s.failures.iter().map(|f| {
            json!({
                "thread_id": f.thread_id,
                "sender": short(&f.sender, 200),
                "subject": short(&f.subject, 120),
                "error": short(&f.error, 300),
            })
            .to_string()
        }));
    }
    if body.is_empty() {
        return Ok(head);
    }
    Ok(format!(
        "{head}\n{}",
        Untrusted::new().wrap(&body.join("\n"))
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Undo {
    batch_id: String,
}

fn undo(mail: &dyn Mailbox, args: Undo) -> Outcome {
    let done = mail.undo_batch(&args.batch_id).map_err(no_batch)?;
    let left = match done.left {
        0 => String::new(),
        n => format!(
            " {} left alone: changed again since, refused by the mail server in the first place, or no longer in \
             Opentelex.",
            if n == 1 {
                "1 message was".into()
            } else {
                format!("{} messages were", render::number(n))
            }
        ),
    };
    Ok(format!(
        "Put back {} ({}) in Opentelex.{left} The mail server follows: check_bulk_update with batch_id {} tells how far \
         it is.",
        many(done.conversations, "conversation"),
        many(done.messages, "message"),
        line(&args.batch_id)
    ))
}
