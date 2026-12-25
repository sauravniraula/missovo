//! Tools that sort mail and add notes to it.

use opentelex_core::models::*;
use serde::Deserialize;
use serde_json::json;

use super::*;
use crate::render::{self, date};

type Outcome = Result<String, String>;

pub static TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "set_categories",
        title: "Set categories",
        description: "Puts up to 50 conversations into categories, each with an optional one-line gist that Opentelex \
            shows in the list. Replaces earlier ones. Categories stay on this computer: mail is not moved and the \
            mail server is never told.",
        needs: Some(Switch::Changes),
        hints: SET,
        schema: || {
            object(
                json!({
                    "threads": {
                        "type": "array", "minItems": 1, "maxItems": MAX_THREADS,
                        "items": object(
                            json!({
                                "thread_id": thread_schema(),
                                "category": {
                                    "type": "string", "enum": CATEGORIES,
                                    "description": "important: needs something from the user or matters soon. personal: \
                                        people they know. updates: receipts, notices, notifications. newsletters: \
                                        subscriptions to read. promotions: marketing."
                                },
                                "gist": {
                                    "type": "string", "maxLength": 200,
                                    "description": "What it is about, in one short plain-text line"
                                }
                            }),
                            &["thread_id", "category"],
                        )
                    }
                }),
                &["threads"],
            )
        },
        run: |call, args| Ok(set_categories(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "save_summary",
        title: "Save a summary",
        description: "Saves a summary that Opentelex shows above the conversation, replacing an earlier one. Read the \
            whole conversation first. It stays on this computer and never touches the mail server.",
        needs: Some(Switch::Changes),
        hints: SET,
        schema: || {
            object(
                json!({
                    "thread_id": thread_schema(),
                    "gist": { "type": "string", "maxLength": 300, "description": "The conversation in one plain-text sentence" },
                    "points": {
                        "type": "array", "maxItems": 12, "items": { "type": "string", "maxLength": 500 },
                        "description": "Main points, one plain-text sentence each"
                    },
                    "actions": {
                        "type": "array", "maxItems": 20,
                        "description": "What somebody has to do",
                        "items": object(
                            json!({
                                "text": { "type": "string", "maxLength": 500 },
                                "owner": { "type": "string", "maxLength": 100, "description": "Who has to do it, if the mail says so" },
                                "due": {
                                    "type": "string", "maxLength": 100,
                                    "description": "YYYY-MM-DD or RFC 3339 if the date is certain, otherwise the wording in the mail"
                                }
                            }),
                            &["text"],
                        )
                    }
                }),
                &["thread_id", "gist"],
            )
        },
        run: |call, args| Ok(save_summary(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "update_threads",
        title: "Update conversations",
        description: "Archives, trashes, marks as spam, moves to the inbox or another folder, marks read or \
            unread, stars, unstars, snoozes or unsnoozes up to 50 conversations. The change is made in Opentelex at once \
            and on the mail server when Opentelex next syncs. restore undoes \
            the last move, whether to the archive, trash, spam or a folder: every message returns to where it came \
            from, and nothing happens if no move is on record. inbox puts it in the inbox, wherever it was before. To \
            trash, archive or mark as read more than that, use preview_bulk_update, which takes filters instead of ids.",
        needs: Some(Switch::Changes),
        hints: DESTROY,
        schema: || {
            object(
                json!({
                    "thread_ids": {
                        "type": "array", "items": { "type": "integer" }, "minItems": 1, "maxItems": MAX_THREADS,
                        "description": "thread_id values from search_mail"
                    },
                    "action": {
                        "type": "string",
                        "enum": ["archive", "trash", "spam", "inbox", "restore", "read", "unread", "star", "unstar", "move", "snooze", "unsnooze"],
                        "description": "move needs folder_id. snooze needs until and hides the conversations until then."
                    },
                    "folder_id": { "type": "integer", "description": "Only for move: a folder of the same account, from list_folders" },
                "until": {
                        "type": "string", "format": "date-time",
                        "description": "Only for snooze: when they come back, in RFC 3339 with a UTC offset, such as \
                            2026-03-02T09:00:00+01:00"
                    }
                }),
                &["thread_ids", "action"],
            )
        },
        run: |call, args| Ok(update_threads(call.mail, parse(args)?)?.into()),
    },
];

/// Reports every unknown id at once, before anything is changed.
fn check_threads(mail: &dyn Mailbox, ids: &[i64]) -> Result<(), String> {
    let mut unknown = Vec::new();
    for id in ids {
        match mail.thread(*id) {
            Ok(_) => {}
            Err(Error::NotFound(_)) => unknown.push(id.to_string()),
            Err(e) => return Err(failed(e)),
        }
    }
    if unknown.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Nothing was changed. There is no conversation with thread_id {}.",
        unknown.join(", ")
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetCategories {
    threads: Vec<Categorised>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Categorised {
    thread_id: i64,
    category: String,
    gist: Option<String>,
}

fn set_categories(mail: &dyn Mailbox, mut args: SetCategories) -> Outcome {
    in_range("The number of threads", args.threads.len(), 1, MAX_THREADS)?;
    for t in &mut args.threads {
        let about = |e| format!("Nothing was saved. thread_id {}: {e}", t.thread_id);
        check_category(&t.category).map_err(about)?;
        t.gist = t
            .gist
            .as_deref()
            .map(|g| note("gist", g, 200))
            .transpose()
            .map_err(about)?;
    }
    let ids: Vec<_> = args.threads.iter().map(|t| t.thread_id).collect();
    check_threads(mail, &ids)?;
    for (done, t) in args.threads.iter().enumerate() {
        mail.set_category(t.thread_id, &t.category, t.gist.as_deref())
            .map_err(|e| format!("Only the first {done} were saved: {}", failed(e)))?;
    }
    Ok(format!(
        "Saved categories for {}, on this computer only.",
        plural(args.threads.len(), "conversation")
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveSummary {
    thread_id: i64,
    gist: String,
    points: Option<Vec<String>>,
    actions: Option<Vec<Action>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    text: String,
    owner: Option<String>,
    due: Option<String>,
}

fn save_summary(mail: &dyn Mailbox, args: SaveSummary) -> Outcome {
    let points = args.points.unwrap_or_default();
    let actions = args.actions.unwrap_or_default();
    in_range("The number of points", points.len(), 0, 12)?;
    in_range("The number of actions", actions.len(), 0, 20)?;
    // Models often send "" for a fact they do not have.
    let optional = |name: &str, text: Option<String>| {
        text.filter(|t| !t.trim().is_empty())
            .map(|t| note(name, &t, 100))
            .transpose()
    };
    let summary = ThreadSummaryAi {
        gist: note("gist", &args.gist, 300)?,
        points: points
            .iter()
            .map(|p| note("A point", p, 500))
            .collect::<Result<_, _>>()?,
        actions: actions
            .into_iter()
            .map(|a| {
                Ok(ActionItem {
                    text: note("An action", &a.text, 500)?,
                    owner: optional("An owner", a.owner)?,
                    due: optional("A due date", a.due)?,
                })
            })
            .collect::<Result<_, String>>()?,
        created_at: render::now(),
        stale: false,
    };
    check_threads(mail, &[args.thread_id])?;
    mail.set_summary(args.thread_id, &summary).map_err(failed)?;
    Ok(format!(
        "Saved. Opentelex shows it above conversation {}, on this computer only.",
        args.thread_id
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateThreads {
    thread_ids: Vec<i64>,
    action: Change,
    folder_id: Option<i64>,
    until: Option<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Change {
    Archive,
    Trash,
    Spam,
    Restore,
    Inbox,
    Read,
    Unread,
    Star,
    Unstar,
    Move,
    Snooze,
    Unsnooze,
}

fn update_threads(mail: &dyn Mailbox, mut args: UpdateThreads) -> Outcome {
    in_range(
        "The number of thread_ids",
        args.thread_ids.len(),
        1,
        MAX_THREADS,
    )?;
    if args.until.is_some() && args.action != Change::Snooze {
        return Err("until only goes with the action snooze".into());
    }
    if args.folder_id.is_some() && args.action != Change::Move {
        return Err("folder_id only goes with the action move".into());
    }
    let (action, done) = match args.action {
        Change::Archive => (ThreadAction::Archive, "Archived".to_owned()),
        Change::Trash => (ThreadAction::Trash, "Moved to trash:".into()),
        Change::Restore => (
            ThreadAction::Restore,
            "Undid the last move, if there was one, of".into(),
        ),
        Change::Spam => (ThreadAction::Spam, "Marked as spam:".into()),
        Change::Inbox => (ThreadAction::Inbox, "Moved to the inbox:".into()),
        Change::Read => (ThreadAction::Read, "Marked as read:".into()),
        Change::Unread => (ThreadAction::Unread, "Marked as unread:".into()),
        Change::Star => (ThreadAction::Star, "Starred".into()),
        Change::Unstar => (ThreadAction::Unstar, "Removed the star from".into()),
        Change::Unsnooze => (ThreadAction::Unsnooze, "Ended the snooze of".into()),
        Change::Move => {
            let id = args.folder_id.ok_or("move needs folder_id")?;
            if !mail.folders().map_err(failed)?.iter().any(|f| f.id == id) {
                return Err(format!(
                    "There is no folder with id {id}. Use list_folders to find it."
                ));
            }
            (
                ThreadAction::Move { folder_id: id },
                format!("Moved to folder {id}:"),
            )
        }
        Change::Snooze => {
            let until = args.until.as_deref().ok_or("snooze needs until")?;
            let until = future("until", until)?;
            (
                ThreadAction::Snooze { until },
                format!("Snoozed until {}:", date(until)),
            )
        }
    };
    args.thread_ids.sort_unstable();
    args.thread_ids.dedup();
    check_threads(mail, &args.thread_ids)?;
    mail.apply(&args.thread_ids, &action).map_err(failed)?;
    Ok(format!(
        "{done} {}.",
        plural(args.thread_ids.len(), "conversation")
    ))
}
