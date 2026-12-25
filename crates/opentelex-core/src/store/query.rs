//! Reading threads and messages.

use std::path::PathBuf;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use super::threads::{self, view_bucket};
use super::{Store, json, search, to_json};
use crate::models::*;
use crate::{Error, Result};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

const SUMMARY_COLUMNS: &str =
    "t.id, t.account_id, t.subject, t.participants, t.snippet, t.date, t.message_count,
    t.unread, t.starred, t.has_attachments, t.category, t.gist, t.snoozed_until";

fn summary_row(row: &Row) -> rusqlite::Result<ThreadSummary> {
    Ok(ThreadSummary {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        subject: row.get("subject")?,
        participants: json(row, "participants")?,
        snippet: row.get("snippet")?,
        date: row.get("date")?,
        message_count: row.get("message_count")?,
        unread: row.get("unread")?,
        starred: row.get("starred")?,
        has_attachments: row.get("has_attachments")?,
        category: row.get("category")?,
        gist: row.get("gist")?,
        snoozed_until: row.get("snoozed_until")?,
    })
}

fn parse_cursor(cursor: &str) -> Result<(i64, i64)> {
    cursor
        .split_once('.')
        .and_then(|(date, id)| Some((date.parse().ok()?, id.parse().ok()?)))
        .ok_or_else(|| Error::Invalid("Unknown page".into()))
}

/// The message that says who a conversation is from: the latest one received,
/// or the latest of all when only the user wrote. `i` is a row of thread_index.
pub(super) const SENDER: &str = "(SELECT s.id FROM contents s WHERE s.thread_id = i.thread_id
      ORDER BY s.outgoing, s.date DESC, s.id DESC LIMIT 1)";

/// Everything received in the conversation went to a list. One message without
/// those headers, or not looked at yet, is enough to say no.
pub(super) const IS_BULK: &str = "(EXISTS (SELECT 1 FROM contents b WHERE b.thread_id = i.thread_id AND b.outgoing = 0)
      AND NOT EXISTS (SELECT 1 FROM contents b WHERE b.thread_id = i.thread_id AND b.outgoing = 0 AND b.bulk IS NOT 1))";

/// The conversations a query asks for, each once: `FROM {from} WHERE 1{filter}`,
/// where `i` is the row of thread_index.
pub(super) struct Matching {
    pub from: String,
    pub filter: String,
    pub args: Vec<Value>,
}

/// None when nothing can match.
pub(super) fn matching(query: &ThreadQuery) -> Result<Option<Matching>> {
    let search = search::parse(query.search.as_deref().unwrap_or_default());
    // Also reports a bad cursor.
    let matching = conditions(query, &search)?;
    Ok((!search.nothing).then_some(matching))
}

fn conditions(query: &ThreadQuery, search: &search::Search) -> Result<Matching> {
    let mut args: Vec<Value> = Vec::new();
    let mut arg = |value: Value| {
        args.push(value);
        format!("?{}", args.len())
    };
    let text = |s: &String| Value::Text(s.clone());

    // Conditions that one message of the thread has to meet all together.
    let mut message = String::new();
    // Midnight where the user is.
    if let Some(day) = &search.before {
        message += &format!(" AND c.date < unixepoch({}, 'utc')", arg(text(day)));
    }
    if let Some(day) = &search.after {
        message += &format!(" AND c.date >= unixepoch({}, 'utc')", arg(text(day)));
    }
    if search.attachment == Some(true) {
        message += " AND c.has_attachments = 1";
    }

    let mut from = String::from("thread_index i");
    let mut filter = String::new();
    if let Some(fts) = &search.fts {
        // CROSS JOIN fixes the order: matches first, then their threads.
        from = format!(
            "(SELECT DISTINCT c.thread_id FROM fts CROSS JOIN contents c INDEXED BY contents_search ON c.id = fts.rowid
              WHERE fts MATCH {}{message}) hit
             CROSS JOIN thread_index i ON i.thread_id = hit.thread_id",
            arg(text(fts))
        );
    } else if !message.is_empty() {
        filter += &format!(
            " AND EXISTS (SELECT 1 FROM contents c WHERE c.thread_id = i.thread_id{message})"
        );
    }
    // From here on, conditions on the conversation as a whole.
    if let Some(fts) = &search.excluded {
        filter += &format!(
            " AND i.thread_id NOT IN (
                 SELECT c.thread_id FROM fts CROSS JOIN contents c INDEXED BY contents_search ON c.id = fts.rowid
                 WHERE fts MATCH {})",
            arg(text(fts))
        );
    }
    // No older thread can hold a message from after that day.
    for day in search.after.iter().chain(&search.latest_after) {
        filter += &format!(" AND i.date >= unixepoch({}, 'utc')", arg(text(day)));
    }
    if let Some(day) = &search.latest_before {
        filter += &format!(" AND i.date < unixepoch({}, 'utc')", arg(text(day)));
    }
    if let Some(day) = &search.oldest_after {
        filter += &format!(
            " AND NOT EXISTS (SELECT 1 FROM contents c WHERE c.thread_id = i.thread_id AND c.date < unixepoch({}, 'utc'))",
            arg(text(day))
        );
    }
    filter += &format!(" AND i.bucket = {}", arg(bucket(query).into()));
    if let Some(account) = query.account_id {
        filter += &format!(" AND i.account_id = {}", arg(account.into()));
    }
    if let Some(category) = &query.category {
        filter += &format!(" AND i.category = {}", arg(text(category)));
    }
    if query.unread_only || search.unread == Some(true) {
        filter += " AND i.unread = 1";
    }
    if search.unread == Some(false) {
        filter += " AND i.unread = 0";
    }
    let thread = |column: &str, yes: bool| {
        format!(
            " AND {}(SELECT s.{column} FROM threads s WHERE s.id = i.thread_id)",
            if yes { "" } else { "NOT " }
        )
    };
    if let Some(yes) = search.starred {
        filter += &thread("starred", yes);
    }
    if search.attachment == Some(false) {
        filter += &thread("has_attachments", false);
    }
    if let Some(yes) = search.bulk {
        filter += &format!(" AND {}{IS_BULK}", if yes { "" } else { "NOT " });
    }
    if !query.senders.is_empty() {
        let list: Vec<String> = query
            .senders
            .iter()
            .map(|s| arg(Value::Text(s.trim().to_ascii_lowercase())))
            .collect();
        let list = list.join(", ");
        filter += &format!(
            " AND EXISTS (SELECT 1 FROM contents k WHERE k.id = {SENDER}
                 AND (lower(k.from_email) IN ({list})
                      OR lower(substr(k.from_email, instr(k.from_email, '@') + 1)) IN ({list})))"
        );
    }
    if let Some(cursor) = &query.cursor {
        let (date, id) = parse_cursor(cursor)?;
        filter += &format!(
            " AND (i.date, i.thread_id) < ({}, {})",
            arg(date.into()),
            arg(id.into())
        );
    }
    Ok(Matching { from, filter, args })
}

pub(super) fn bucket(query: &ThreadQuery) -> i64 {
    query.folder_id.unwrap_or(view_bucket(query.view))
}

/// The ids of a page of `limit` threads, newest first.
pub(super) fn page_sql(matching: &Matching, limit: u32) -> String {
    let Matching { from, filter, .. } = matching;
    format!(
        "SELECT i.thread_id FROM {from} WHERE 1{filter}
         ORDER BY i.date DESC, i.thread_id DESC LIMIT {limit}"
    )
}

/// SQL for a page of `limit` threads, newest first.
fn list_sql(matching: &Matching, limit: u32) -> String {
    format!(
        "SELECT {SUMMARY_COLUMNS} FROM ({}) page CROSS JOIN threads t ON t.id = page.thread_id",
        page_sql(matching, limit)
    )
}

/// Cuts the extra row off a page and says where the next one starts.
pub(super) fn next_cursor<T>(
    items: &mut Vec<T>,
    limit: u32,
    place: impl Fn(&T) -> (i64, i64),
) -> Option<String> {
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let (date, id) = place(items.last().filter(|_| more)?);
    Some(format!("{date}.{id}"))
}

const MESSAGE_SQL: &str = "
    SELECT m.id, c.thread_id, c.account_id, m.folder_id, c.message_id, c.from_name, c.from_email,
           c.recipients, c.cc, c.reply_to, c.subject, c.date, b.text, b.html, c.remote_images,
           m.seen, m.flagged, c.outgoing, c.unsubscribe, m.content_id
    FROM messages m
    CROSS JOIN contents c ON c.id = m.content_id
    CROSS JOIN bodies b ON b.content_id = c.id
    WHERE m.id = ?1";

fn message(c: &Connection, id: i64) -> Result<Message> {
    let found = c
        .prepare_cached(MESSAGE_SQL)?
        .query_row([id], |row| {
            let content: i64 = row.get("content_id")?;
            Ok((
                content,
                Message {
                    id: row.get("id")?,
                    thread_id: row.get("thread_id")?,
                    account_id: row.get("account_id")?,
                    folder_id: row.get("folder_id")?,
                    message_id: row.get("message_id")?,
                    from: Address {
                        name: row.get("from_name")?,
                        email: row.get("from_email")?,
                    },
                    to: json(row, "recipients")?,
                    cc: json(row, "cc")?,
                    reply_to: json(row, "reply_to")?,
                    subject: row.get("subject")?,
                    date: row.get("date")?,
                    text: row.get("text")?,
                    html: row.get("html")?,
                    remote_images: row.get("remote_images")?,
                    unread: !row.get::<_, bool>("seen")?,
                    starred: row.get("flagged")?,
                    outgoing: row.get("outgoing")?,
                    unsubscribe: row.get("unsubscribe")?,
                    attachments: Vec::new(),
                },
            ))
        })
        .optional()?;
    let (content, mut message) = found.ok_or(Error::NotFound("Message"))?;
    message.attachments = c
        .prepare_cached("SELECT * FROM attachments WHERE content_id = ?1 ORDER BY id")?
        .query_map([content], attachment_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(message)
}

fn attachment_row(row: &Row) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: row.get("id")?,
        filename: row.get("filename")?,
        mime_type: row.get("mime_type")?,
        size: row.get("size")?,
        inline: row.get("inline")?,
    })
}

impl Store {
    pub(super) fn list_threads(&self, query: &ThreadQuery) -> Result<ThreadPage> {
        let limit = if query.limit == 0 {
            DEFAULT_LIMIT
        } else {
            query.limit.min(MAX_LIMIT)
        };
        let Some(matching) = matching(query)? else {
            return Ok(ThreadPage {
                items: Vec::new(),
                next_cursor: None,
            });
        };
        // One extra row tells whether there is a next page.
        let sql = list_sql(&matching, limit + 1);
        let mut items: Vec<ThreadSummary> = self.read(|c| {
            Ok(c.prepare_cached(&sql)?
                .query_map(params_from_iter(matching.args), summary_row)?
                .collect::<rusqlite::Result<_>>()?)
        })?;
        // The page was picked in this order; a join does not promise to keep it.
        items.sort_by_key(|t| std::cmp::Reverse((t.date, t.id)));
        let next_cursor = next_cursor(&mut items, limit, |t| (t.date, t.id));
        Ok(ThreadPage { items, next_cursor })
    }

    pub(super) fn list_uncategorised(&self, limit: u32) -> Result<Vec<ThreadSummary>> {
        self.read(|c| {
            Ok(c.prepare_cached(&format!(
                "SELECT {SUMMARY_COLUMNS} FROM thread_index i CROSS JOIN threads t ON t.id = i.thread_id
                 WHERE i.bucket = ?1 AND i.category IS NULL ORDER BY i.date DESC, i.thread_id DESC LIMIT ?2"
            ))?
            .query_map(params![view_bucket(View::Inbox), limit], summary_row)?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn thread_detail(&self, id: i64) -> Result<ThreadDetail> {
        self.read(|c| {
            let sql = format!(
                "SELECT {SUMMARY_COLUMNS}, t.summary, t.summary_stale FROM threads t
                 WHERE t.id = ?1 AND t.message_count > 0"
            );
            let (thread, summary, stale) = c
                .prepare_cached(&sql)?
                .query_row([id], |row| {
                    let summary: Option<String> = row.get("summary")?;
                    Ok((summary_row(row)?, summary, row.get("summary_stale")?))
                })
                .optional()?
                .ok_or(Error::NotFound("Conversation"))?;
            let summary: Option<ThreadSummaryAi> =
                summary.map(|s| serde_json::from_str(&s)).transpose()?;
            let messages = threads::entries(c, id)?
                .iter()
                .map(|e| message(c, e.main().id))
                .collect::<Result<_>>()?;
            Ok(ThreadDetail {
                thread,
                messages,
                summary: summary.map(|s| ThreadSummaryAi { stale, ..s }),
            })
        })
    }

    pub fn message(&self, id: i64) -> Result<Message> {
        self.read(|c| message(c, id))
    }

    /// Message-IDs this message refers to, oldest first, without itself.
    pub fn references(&self, message_id: i64) -> Result<Vec<String>> {
        self.read(|c| {
            c.prepare_cached("SELECT c.refs FROM messages m JOIN contents c ON c.id = m.content_id WHERE m.id = ?1")?
                .query_row([message_id], |r| json(r, "refs"))
                .optional()?
                .ok_or(Error::NotFound("Message"))
        })
    }

    /// Metadata and the file holding the content.
    pub fn attachment(&self, id: i64) -> Result<(Attachment, PathBuf)> {
        let (attachment, hash): (Attachment, String) = self.read(|c| {
            c.prepare_cached("SELECT * FROM attachments WHERE id = ?1")?
                .query_row([id], |row| Ok((attachment_row(row)?, row.get("hash")?)))
                .optional()?
                .ok_or(Error::NotFound("Attachment"))
        })?;
        let path = self.checked_blob(&hash, attachment.size)?;
        Ok((attachment, path))
    }

    /// (content id, MIME type, file) of inline images.
    pub fn inline_images(&self, message_id: i64) -> Result<Vec<(String, String, PathBuf)>> {
        self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT a.cid, a.mime_type, a.hash FROM messages m JOIN attachments a ON a.content_id = m.content_id
                 WHERE m.id = ?1 AND a.cid IS NOT NULL AND lower(a.mime_type) LIKE 'image/%' ORDER BY a.id",
            )?
            .query_map([message_id], |r| {
                Ok((r.get(0)?, r.get(1)?, self.blob_path(r.get_ref(2)?.as_str()?)))
            })?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn store_summary(&self, thread_id: i64, summary: &ThreadSummaryAi) -> Result<()> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE threads SET summary = ?2, gist = ?3, summary_stale = 0 WHERE id = ?1 AND message_count > 0",
                params![thread_id, to_json(summary)?, summary.gist],
            )?;
            if changed == 0 { Err(Error::NotFound("Conversation")) } else { Ok(()) }
        })
    }

    pub(super) fn store_category(
        &self,
        thread_id: i64,
        category: &str,
        gist: Option<&str>,
    ) -> Result<()> {
        if !matches!(
            category,
            "important" | "personal" | "updates" | "newsletters" | "promotions"
        ) {
            return Err(Error::Invalid(format!("Unknown category {category}")));
        }
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE threads SET category = ?2, gist = coalesce(?3, gist) WHERE id = ?1 AND message_count > 0",
                params![thread_id, category, gist],
            )?;
            if changed == 0 {
                return Err(Error::NotFound("Conversation"));
            }
            tx.execute("UPDATE thread_index SET category = ?2 WHERE thread_id = ?1", params![thread_id, category])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(store: &Store, query: &ThreadQuery) -> String {
        let matching = matching(query).unwrap().unwrap();
        let (sql, args) = (list_sql(&matching, 51), matching.args);
        store
            .read(|c| {
                let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let rows =
                    stmt.query_map(params_from_iter(args), |r| r.get::<_, String>("detail"))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.join("\n"))
            })
            .unwrap()
    }

    #[test]
    fn listing_walks_the_index_without_sorting() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("mail.db")).unwrap();
        let plain = ThreadQuery {
            cursor: Some("5.5".into()),
            ..ThreadQuery::default()
        };
        for query in [
            plain.clone(),
            ThreadQuery {
                account_id: Some(1),
                unread_only: true,
                ..plain.clone()
            },
            ThreadQuery {
                folder_id: Some(1),
                category: Some("important".into()),
                ..plain.clone()
            },
            ThreadQuery {
                search: Some("has:attachment after:2024-01-01".into()),
                ..plain.clone()
            },
            ThreadQuery {
                search: Some("is:bulk -is:starred latest_before:2024-01-01".into()),
                ..plain.clone()
            },
        ] {
            let plan = plan(&store, &query);
            assert!(
                plan.contains("SEARCH i USING PRIMARY KEY (bucket=? AND"),
                "{plan}"
            );
            assert!(
                !plan.contains("TEMP B-TREE") && !plan.replace("SCAN page", "").contains("SCAN"),
                "{plan}"
            );
        }
        let plan = plan(
            &store,
            &ThreadQuery {
                search: Some("hello".into()),
                ..plain
            },
        );
        assert!(plan.contains("SCAN fts VIRTUAL TABLE INDEX"), "{plan}");
        assert!(
            plan.contains("SEARCH c USING COVERING INDEX contents_search"),
            "{plan}"
        );
        assert!(
            plan.contains("INDEX thread_index_thread (thread_id=? AND bucket=?"),
            "{plan}"
        );
    }
}
