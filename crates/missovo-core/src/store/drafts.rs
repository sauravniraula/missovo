//! Drafts and the outbox.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use super::{Store, accounts, files, json, lock, now, sibling, storage, to_json, write_on};
use crate::models::*;
use crate::{Error, Result};

/// No send takes this long; an older claim was abandoned.
const STALE_CLAIM: i64 = 30 * 60;
const INTERRUPTED: &str = "Sending was interrupted, so it may have gone out. Check your Sent folder before sending it again";

/// A file this process keeps locked while it lives. The system releases the
/// lock when the process dies, which tells others that its claims are void.
pub(super) struct Sender {
    token: String,
    path: PathBuf,
    _lock: File,
}

impl Sender {
    /// Call while holding the database write lock.
    fn register(dir: &Path) -> std::io::Result<Sender> {
        files::create_dir(dir)?;
        for entry in fs::read_dir(dir)?.flatten() {
            if !is_alive(&entry.path()) {
                fs::remove_file(entry.path())?;
            }
        }
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let token = format!("{}-{random:016x}", std::process::id());
        let path = dir.join(&token);
        let file = files::private(OpenOptions::new().write(true).create_new(true)).open(&path)?;
        file.lock()?;
        Ok(Sender {
            token,
            path,
            _lock: file,
        })
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        // Left-over files are cleaned up by the next one to register.
        let _ = fs::remove_file(&self.path);
    }
}

fn is_alive(path: &Path) -> bool {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => file.try_lock().is_err(),
        Err(_) => false,
    }
}

/// Seconds a draft has to stay as it is before it is uploaded.
const QUIET: i64 = 15;

/// Drafts with their outbox items. `filter` and `order` see the columns named here.
fn draft_sql(filter: &str, order: &str) -> String {
    format!(
        "SELECT x.*, (SELECT c.thread_id FROM messages m JOIN contents c ON c.id = m.content_id
                      WHERE m.id = x.parent) AS thread_id
         FROM ({DRAFT_SQL}) x WHERE {filter} ORDER BY {order}"
    )
}

const DRAFT_SQL: &str = "
    SELECT d.id, d.account_id, d.recipients, d.cc, d.bcc, d.subject, d.body, d.attachments, d.updated_at,
           d.formatted, coalesce(
               (SELECT m.id FROM messages m WHERE m.id = d.in_reply_to),
               (SELECT m.id FROM accounts a
                CROSS JOIN contents c ON c.account_id = a.id AND c.message_id = d.reply_message
                CROSS JOIN messages m ON m.content_id = c.id
                ORDER BY a.id = d.account_id DESC, m.hidden, m.id LIMIT 1)
           ) AS parent,
           o.id AS outbox_id, o.send_at, o.attempts, o.last_error
    FROM drafts d LEFT JOIN outbox o ON o.draft_id = d.id";

fn draft_row(row: &Row) -> rusqlite::Result<Draft> {
    Ok(Draft {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        to: json(row, "recipients")?,
        cc: json(row, "cc")?,
        bcc: json(row, "bcc")?,
        subject: row.get("subject")?,
        body: row.get("body")?,
        in_reply_to: row.get("parent")?,
        attachments: json(row, "attachments")?,
        updated_at: row.get("updated_at")?,
        formatted: row.get("formatted")?,
        thread_id: row.get("thread_id")?,
    })
}

fn outbox_row(row: &Row) -> rusqlite::Result<OutboxItem> {
    Ok(OutboxItem {
        id: row.get("outbox_id")?,
        draft: draft_row(row)?,
        send_at: row.get("send_at")?,
        attempts: row.get("attempts")?,
        last_error: row.get("last_error")?,
    })
}

pub(super) fn load(c: &Connection, id: i64) -> Result<Draft> {
    c.prepare_cached(&draft_sql("x.id = ?1", "x.id"))?
        .query_row([id], draft_row)
        .optional()?
        .ok_or(Error::NotFound("Draft"))
}

fn load_item(c: &Connection, id: i64) -> Result<OutboxItem> {
    c.prepare_cached(&draft_sql("x.outbox_id = ?1", "x.id"))?
        .query_row([id], outbox_row)
        .optional()?
        .ok_or(Error::NotFound("Outgoing message"))
}

/// "queued", "sending" or "failed" while the draft is in the outbox.
pub(super) fn outbox_state(tx: &Transaction, draft_id: i64) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT state FROM outbox WHERE draft_id = ?1",
            [draft_id],
            |r| r.get(0),
        )
        .optional()?)
}

fn check_not_sending(tx: &Transaction, draft_id: i64) -> Result<()> {
    match outbox_state(tx, draft_id)?.as_deref() {
        Some("sending") => Err(Error::Invalid("This message is already being sent".into())),
        _ => Ok(()),
    }
}

/// What waits in the outbox is what the user approved, so it cannot change.
fn check_not_in_outbox(tx: &Transaction, draft_id: i64) -> Result<()> {
    check_not_sending(tx, draft_id)?;
    match outbox_state(tx, draft_id)? {
        Some(_) => Err(Error::Invalid(
            "This message is in the outbox. Cancel sending it first".into(),
        )),
        None => Ok(()),
    }
}

impl Store {
    /// `updated_at` must be that of the version `draft` is based on, or 0 to
    /// save whatever another window or process has done in between.
    ///
    /// Saving a draft that is stored like that already says that its editor
    /// was closed: it stays the same version and is uploaded without waiting.
    pub(super) fn store_draft(&self, draft: &Draft) -> Result<Draft> {
        let saved = self.write(|tx| {
            accounts::account(tx, draft.account_id)?;
            let mut updated_at = now();
            let mut formatted = false;
            let mut parent: Option<String> = tx
                .query_row(
                    "SELECT c.message_id FROM messages m JOIN contents c ON c.id = m.content_id WHERE m.id = ?1",
                    [draft.in_reply_to],
                    |r| r.get(0),
                )
                .optional()?;
            if draft.id != 0 {
                check_not_in_outbox(tx, draft.id)?;
                // Rises with every save, so it also tells versions apart that
                // were saved within the same second.
                let stored = load(tx, draft.id)?;
                if draft.updated_at != 0 && draft.updated_at != stored.updated_at {
                    return Err(Error::Invalid("This draft was changed somewhere else in the meantime".into()));
                }
                // An editor may still hold the id of a parent row that was
                // replaced; the Message-ID stored earlier then stays valid. A
                // draft from the server only ever had the Message-ID.
                let (replied, had_row): (Option<String>, bool) = tx.query_row(
                    "SELECT reply_message, in_reply_to IS NOT NULL FROM drafts WHERE id = ?1",
                    [draft.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                if parent.is_none() && (draft.in_reply_to.is_some() || !had_row) {
                    parent.clone_from(&replied);
                }
                let same_body = draft.body == stored.body && draft.attachments == stored.attachments;
                let same_head = (draft.account_id, &parent) == (stored.account_id, &replied)
                    && (&draft.to, &draft.cc, &draft.bcc) == (&stored.to, &stored.cc, &stored.bcc)
                    && draft.subject == stored.subject;
                if same_body && same_head {
                    tx.execute(
                        "UPDATE drafts SET upload_at = 0 WHERE id = ?1 AND upload_at IS NOT NULL AND upload_tries = 0",
                        [draft.id],
                    )?;
                    return Ok(stored);
                }
                formatted = stored.formatted && same_body;
                updated_at = updated_at.max(stored.updated_at + 1);
            }
            let fields = params![
                draft.id,
                draft.account_id,
                to_json(&draft.to)?,
                to_json(&draft.cc)?,
                to_json(&draft.bcc)?,
                draft.subject,
                draft.body,
                draft.in_reply_to,
                parent,
                to_json(&draft.attachments)?,
                updated_at,
                formatted,
                now() + QUIET
            ];
            if draft.id == 0 {
                tx.execute(
                    "INSERT INTO drafts (account_id, recipients, cc, bcc, subject, body, in_reply_to, reply_message,
                                         attachments, updated_at, formatted, upload_at, key)
                     SELECT ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, lower(hex(randomblob(16)))
                     WHERE ?1 = 0",
                    fields,
                )?;
                return load(tx, tx.last_insert_rowid());
            }
            tx.execute(
                "UPDATE drafts SET account_id = ?2, recipients = ?3, cc = ?4, bcc = ?5, subject = ?6, body = ?7,
                        in_reply_to = ?8, reply_message = ?9, attachments = ?10, updated_at = ?11, formatted = ?12,
                        original = CASE WHEN ?12 THEN original END, upload_at = ?13, upload_tries = 0
                 WHERE id = ?1",
                fields,
            )?;
            load(tx, draft.id)
        })?;
        self.purge()?;
        Ok(saved)
    }

    /// Drafts being written; queued ones are in the outbox.
    pub fn drafts(&self) -> Result<Vec<Draft>> {
        self.read(|c| {
            Ok(c.prepare_cached(&draft_sql(
                "x.outbox_id IS NULL",
                "x.updated_at DESC, x.id DESC",
            ))?
            .query_map([], draft_row)?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Its copy on the server is removed as soon as the account is online.
    pub fn delete_draft(&self, id: i64) -> Result<()> {
        self.write(|tx| {
            check_not_in_outbox(tx, id)?;
            tx.execute("DELETE FROM drafts WHERE id = ?1", [id])?;
            Ok(())
        })?;
        self.purge()
    }

    /// Refused while the draft has an outbox item of any kind: it may be about
    /// to go, or gone already without an answer. `cancel_send` comes first.
    pub(super) fn enqueue_send(&self, draft_id: i64, send_at: i64) -> Result<OutboxItem> {
        self.write(|tx| {
            let draft = load(tx, draft_id)?;
            check_not_in_outbox(tx, draft_id)?;
            if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
                return Err(Error::Invalid("Add at least one recipient".into()));
            }
            tx.execute(
                "INSERT INTO outbox (draft_id, send_at) VALUES (?1, ?2)",
                [draft_id, send_at],
            )?;
            load_item(tx, tx.last_insert_rowid())
        })
    }

    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        self.read(|c| {
            Ok(c.prepare_cached(&draft_sql(
                "x.outbox_id IS NOT NULL",
                "x.send_at, x.outbox_id",
            ))?
            .query_map([], outbox_row)?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Fails once sending has started.
    pub fn cancel_send(&self, id: i64) -> Result<Draft> {
        self.write(|tx| {
            let item = load_item(tx, id)?;
            check_not_sending(tx, item.draft.id)?;
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
            Ok(item.draft)
        })
    }

    /// Atomically claims due items so that two processes never send one twice.
    /// Items left claimed by a crash become failed, not resent.
    pub fn claim_sends(&self, now: i64) -> Result<Vec<OutboxItem>> {
        let any: bool = self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM outbox WHERE state = 'sending' OR (state = 'queued' AND send_at <= ?1))",
            )?
            .query_row([now], |r| r.get(0))?)
        })?;
        if !any {
            return Ok(Vec::new());
        }
        let mut writer = lock(&self.writer);
        // A claim must survive a power cut, or the mail would go out again.
        writer.execute_batch("PRAGMA synchronous = FULL; PRAGMA fullfsync = ON")?;
        let result = write_on(&mut writer, |tx| self.claim(tx, now));
        writer.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA fullfsync = OFF")?;
        result
    }

    fn claim(&self, tx: &Transaction, now: i64) -> Result<Vec<OutboxItem>> {
        let dir = sibling(&self.path, "senders");
        let mut sender = lock(&self.sender);
        if sender.is_none() {
            *sender = Some(Sender::register(&dir).map_err(storage)?);
        }
        let own = sender.as_ref().map_or("", |s| s.token.as_str());

        let claims: Vec<(i64, i64, String)> = tx
            .prepare("SELECT id, claimed_at, claimed_by FROM outbox WHERE state = 'sending'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut alive: HashSet<&str> = HashSet::from([own]);
        for (id, claimed_at, by) in &claims {
            if !alive.contains(by.as_str()) && is_alive(&dir.join(by)) {
                alive.insert(by);
            }
            if !alive.contains(by.as_str()) || *claimed_at <= now - STALE_CLAIM {
                tx.execute(
                    "UPDATE outbox SET state = 'failed', attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
                    params![id, INTERRUPTED],
                )?;
            }
        }

        let due: Vec<i64> = tx
            .prepare("SELECT id FROM outbox WHERE state = 'queued' AND send_at <= ?1 ORDER BY send_at, id")?
            .query_map([now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        due.into_iter()
            .map(|id| {
                tx.execute(
                    "UPDATE outbox SET state = 'sending', claimed_at = ?2, claimed_by = ?3 WHERE id = ?1",
                    params![id, now, own],
                )?;
                load_item(tx, id)
            })
            .collect()
    }

    /// Call right before the message goes out. False when this store no longer
    /// holds the claim, because it took too long or the user took the message
    /// back; it must not be sent then.
    pub fn renew_claim(&self, id: i64) -> Result<bool> {
        self.write(|tx| {
            let sender = lock(&self.sender);
            let Some(own) = sender.as_ref().map(|s| s.token.as_str()) else {
                return Ok(false);
            };
            // An id is never used again, so this is the claim it was then.
            let renewed = tx.execute(
                "UPDATE outbox SET claimed_at = max(claimed_at, ?2)
                 WHERE id = ?1 AND state = 'sending' AND claimed_by = ?3",
                params![id, now(), own],
            )?;
            Ok(renewed > 0)
        })
    }

    /// Removes the item and its draft, and with it the copy on the server.
    pub fn finish_send(&self, id: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM drafts WHERE id = (SELECT draft_id FROM outbox WHERE id = ?1)",
                [id],
            )?;
            Ok(())
        })?;
        self.purge()
    }

    /// `retry_at` None keeps it in the outbox until the user acts.
    pub fn fail_send(&self, id: i64, error: &str, retry_at: Option<i64>) -> Result<()> {
        self.write(|tx| {
            // An item no longer being sent was given up on or taken back.
            tx.execute(
                "UPDATE outbox SET state = CASE WHEN ?3 IS NULL THEN 'failed' ELSE 'queued' END,
                        send_at = coalesce(?3, send_at), attempts = attempts + 1, last_error = ?2
                 WHERE id = ?1 AND state = 'sending'",
                params![id, error, retry_at],
            )?;
            Ok(())
        })
    }
}
