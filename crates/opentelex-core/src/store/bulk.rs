//! Looking at and changing many conversations at once, without listing them.
//!
//! A change starts as a preview, which freezes the conversations it is about.
//! Applying it uses the same moves and flags as a single conversation, so the
//! op queue brings it to the server. What was changed is remembered per
//! message: for undo, and to tell how far the server has got.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};

use super::ops::{act, role_folder, set_flags, set_snooze, take_back};
use super::query::{IS_BULK, SENDER, bucket, matching, next_cursor, page_sql};
use super::threads::{self, Changes, Entry};
use super::{Store, now};
use crate::models::*;
use crate::{Error, Result};

/// How long a preview can be applied.
const PREVIEW_TIME: i64 = 30 * 60;
/// How long an expired preview is remembered, to say so instead of "not found".
const KEEP_EXPIRED: i64 = 86_400;
/// How long a batch can be undone. Many servers empty the trash after this.
const KEEP_BATCH: i64 = 30 * 86_400;
const MAX_SAMPLE: usize = 10;
const MAX_FAILURES: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Address,
    Domain,
}

/// Conversations by the sender of their latest received message.
#[derive(Debug, Clone, PartialEq)]
pub struct SenderGroup {
    /// Lower-case address or domain. `ThreadQuery::senders` finds the same mail.
    pub sender: String,
    /// The most recent display name.
    pub name: String,
    pub conversations: i64,
    pub unread: i64,
    /// How many of them `is:bulk` finds.
    pub bulk: i64,
    /// Dates of the latest message of a conversation.
    pub oldest: i64,
    pub newest: i64,
    /// Up to two different ones, newest first.
    pub subjects: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MailSummary {
    /// The largest first.
    pub groups: Vec<SenderGroup>,
    pub conversations: i64,
    pub unread: i64,
    pub bulk: i64,
    /// Stored messages whose headers have not been looked at yet, so `bulk`
    /// may be too low.
    pub unchecked: i64,
}

/// A conversation in as few words as possible.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadLine {
    pub id: i64,
    pub sender: String,
    pub subject: String,
    pub date: i64,
    pub messages: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Trash,
    Archive,
    Read,
}

impl BulkAction {
    fn name(self) -> &'static str {
        match self {
            Self::Trash => "trash",
            Self::Archive => "archive",
            Self::Read => "read",
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "trash" => Self::Trash,
            "archive" => Self::Archive,
            _ => Self::Read,
        }
    }

    fn action(self) -> ThreadAction {
        match self {
            Self::Trash => ThreadAction::Trash,
            Self::Archive => ThreadAction::Archive,
            Self::Read => ThreadAction::Read,
        }
    }

    /// The folder it needs, with what to call it.
    fn needs(self) -> Option<(FolderRole, &'static str)> {
        match self {
            Self::Trash => Some((FolderRole::Trash, "a trash")),
            Self::Archive => Some((FolderRole::Archive, "an archive")),
            Self::Read => None,
        }
    }

    /// SQL telling whether it would change the conversation `i`.
    fn changes(self) -> &'static str {
        match self {
            Self::Read => "i.unread",
            Self::Trash => {
                "EXISTS (SELECT 1 FROM contents c JOIN messages m ON m.content_id = c.id JOIN folders f ON f.id = m.folder_id
                         WHERE c.thread_id = i.thread_id AND m.hidden = 0 AND f.role <> 'trash')"
            }
            Self::Archive => {
                "EXISTS (SELECT 1 FROM contents c JOIN messages m ON m.content_id = c.id JOIN folders f ON f.id = m.folder_id
                         WHERE c.thread_id = i.thread_id AND m.hidden = 0 AND f.role IN ('inbox', 'other', 'spam', 'trash'))"
            }
        }
    }
}

/// Conversations that are left alone unless asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Include {
    pub starred: bool,
    pub attachments: bool,
    /// The user wrote in it.
    pub replied: bool,
}

/// Conversations that match and are left alone. One can have several reasons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    pub total: i64,
    pub starred: i64,
    pub attachments: i64,
    pub replied: i64,
    /// The change would do nothing. Not part of `total`.
    pub unchanged: i64,
}

#[derive(Debug, Clone, Default)]
pub struct BatchPreview {
    /// None when there is nothing to change.
    pub id: Option<String>,
    pub expires_at: i64,
    pub conversations: i64,
    pub unread: i64,
    pub skipped: Skipped,
    /// Who the conversations are from, the largest group first.
    pub senders: Vec<SenderGroup>,
    /// Spread evenly from the newest to the oldest.
    pub sample: Vec<ThreadLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchApplied {
    pub conversations: i64,
    pub messages: i64,
    /// Left alone: since the preview they got new mail or a star, were moved
    /// or are gone.
    pub changed_since: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchUndone {
    pub conversations: i64,
    pub messages: i64,
    /// Messages left alone: changed again since, or no longer here.
    pub left: i64,
}

#[derive(Debug, Clone)]
pub struct BatchFailure {
    pub thread_id: i64,
    pub sender: String,
    pub subject: String,
    pub error: String,
}

/// How far the server has got with a batch or with undoing it. All but
/// `conversations` count messages, each in one place.
#[derive(Debug, Clone)]
pub struct BatchStatus {
    pub id: String,
    pub action: BulkAction,
    pub applied_at: i64,
    pub undone_at: Option<i64>,
    pub conversations: i64,
    pub messages: i64,
    /// The server has confirmed the change.
    pub synced: i64,
    pub waiting: i64,
    /// The server refused, so the change was taken back here.
    pub failed: i64,
    /// Changed again since, by the user or another program.
    pub changed_since: i64,
    /// No longer here, so there is no telling.
    pub gone: i64,
    /// Accounts with waiting changes, and how many.
    pub waiting_in: Vec<(i64, i64)>,
    /// What the server said about changes that will be tried again.
    pub retrying: Vec<String>,
    /// The first few conversations with a failure.
    pub failures: Vec<BatchFailure>,
}

/// What summaries and previews need to know about a conversation.
struct Hit {
    id: i64,
    account_id: i64,
    date: i64,
    unread: bool,
    messages: i64,
    subject: String,
    starred: bool,
    attachments: bool,
    replied: bool,
    bulk: bool,
    name: String,
    email: String,
    /// The action would change something.
    changes: bool,
}

impl Hit {
    fn line(&self) -> ThreadLine {
        ThreadLine {
            id: self.id,
            sender: self.email.clone(),
            subject: self.subject.clone(),
            date: self.date,
            messages: self.messages,
        }
    }
}

const REPLIED: &str =
    "EXISTS (SELECT 1 FROM contents o WHERE o.thread_id = i.thread_id AND o.outgoing = 1)";

/// Every conversation that matches, newest first.
fn hits(c: &Connection, query: &ThreadQuery, action: Option<BulkAction>) -> Result<Vec<Hit>> {
    let query = ThreadQuery {
        cursor: None,
        ..query.clone()
    };
    let Some(m) = matching(&query)? else {
        return Ok(Vec::new());
    };
    let changes = action.map_or("1", BulkAction::changes);
    let sql = format!(
        "SELECT i.thread_id, i.account_id, i.date, i.unread, t.message_count, t.subject, t.starred,
                t.has_attachments, {REPLIED}, {IS_BULK}, k.from_name, k.from_email, {changes}
         FROM {} CROSS JOIN threads t ON t.id = i.thread_id CROSS JOIN contents k ON k.id = {SENDER}
         WHERE 1{} ORDER BY i.date DESC, i.thread_id DESC",
        m.from, m.filter
    );
    Ok(c.prepare_cached(&sql)?
        .query_map(params_from_iter(m.args), |r| {
            Ok(Hit {
                id: r.get(0)?,
                account_id: r.get(1)?,
                date: r.get(2)?,
                unread: r.get(3)?,
                messages: r.get(4)?,
                subject: r.get(5)?,
                starred: r.get(6)?,
                attachments: r.get(7)?,
                replied: r.get(8)?,
                bulk: r.get(9)?,
                name: r.get(10)?,
                email: r.get(11)?,
                changes: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// `hits` have to be newest first.
fn group<'a>(hits: impl Iterator<Item = &'a Hit>, by: GroupBy) -> Vec<SenderGroup> {
    let mut groups: HashMap<String, SenderGroup> = HashMap::new();
    for hit in hits {
        let email = hit.email.to_ascii_lowercase();
        let sender = match by {
            GroupBy::Address => email,
            GroupBy::Domain => match email.split_once('@') {
                Some((_, domain)) => domain.to_owned(),
                None => email,
            },
        };
        let group = groups
            .entry(sender)
            .or_insert_with_key(|sender| SenderGroup {
                sender: sender.clone(),
                name: String::new(),
                conversations: 0,
                unread: 0,
                bulk: 0,
                oldest: hit.date,
                newest: hit.date,
                subjects: Vec::new(),
            });
        group.conversations += 1;
        group.unread += i64::from(hit.unread);
        group.bulk += i64::from(hit.bulk);
        group.oldest = hit.date;
        if group.name.is_empty() {
            group.name.clone_from(&hit.name);
        }
        if group.subjects.len() < 2 && !group.subjects.contains(&hit.subject) {
            group.subjects.push(hit.subject.clone());
        }
    }
    let mut groups: Vec<SenderGroup> = groups.into_values().collect();
    groups.sort_by(|a, b| {
        (b.conversations, b.newest, &a.sender).cmp(&(a.conversations, a.newest, &b.sender))
    });
    groups
}

/// Some, spread evenly.
fn sample(hits: &[&Hit]) -> Vec<ThreadLine> {
    let count = hits.len().min(MAX_SAMPLE);
    (0..count)
        .map(|n| hits[n * (hits.len() - 1) / (count - 1).max(1)].line())
        .collect()
}

struct Batch {
    row: i64,
    code: String,
    action: BulkAction,
    include: Include,
    bucket: i64,
    newest: i64,
    expires_at: i64,
    applied_at: Option<i64>,
    undone_at: Option<i64>,
    conversations: i64,
    messages: i64,
}

fn batch_row(r: &rusqlite::Row) -> rusqlite::Result<Batch> {
    Ok(Batch {
        row: r.get("id")?,
        code: r.get("code")?,
        action: BulkAction::from_name(r.get_ref("action")?.as_str()?),
        include: Include {
            starred: r.get("starred")?,
            attachments: r.get("attachments")?,
            replied: r.get("replied")?,
        },
        bucket: r.get("bucket")?,
        newest: r.get("newest")?,
        expires_at: r.get("expires_at")?,
        applied_at: r.get("applied_at")?,
        undone_at: r.get("undone_at")?,
        conversations: r.get("conversations")?,
        messages: r.get("messages")?,
    })
}

fn batch(c: &Connection, code: &str) -> Result<Option<Batch>> {
    Ok(c.prepare_cached("SELECT * FROM batches WHERE code = ?1")?
        .query_row([code.trim()], batch_row)
        .optional()?)
}

fn applied(c: &Connection, code: &str) -> Result<Batch> {
    batch(c, code)?
        .filter(|b| b.applied_at.is_some())
        .ok_or(Error::NotFound("Batch"))
}

/// Says so before anything is changed, not after half of it.
fn check_folders(
    tx: &Transaction,
    action: BulkAction,
    accounts: impl IntoIterator<Item = i64>,
) -> Result<()> {
    let Some((role, name)) = action.needs() else {
        return Ok(());
    };
    for account in accounts {
        if role_folder(tx, account, role)?.is_none() {
            let email: String =
                tx.query_row("SELECT email FROM accounts WHERE id = ?1", [account], |r| {
                    r.get(0)
                })?;
            return Err(Error::Invalid(format!(
                "The account {email} does not have {name} folder. Opentelex creates it when the user does this \
                 with one conversation in its window. Or leave this account out"
            )));
        }
    }
    Ok(())
}

impl Store {
    /// Matches by sender, the largest group first.
    pub fn summarize(&self, query: &ThreadQuery, by: GroupBy) -> Result<MailSummary> {
        self.read(|c| {
            let hits = hits(c, query, None)?;
            let count = |test: fn(&Hit) -> bool| hits.iter().filter(|h| test(h)).count() as i64;
            Ok(MailSummary {
                groups: group(hits.iter(), by),
                conversations: hits.len() as i64,
                unread: count(|h| h.unread),
                bulk: count(|h| h.bulk),
                unchecked: c
                    .prepare_cached(
                        "SELECT count(*) FROM contents WHERE bulk IS NULL AND account_id = coalesce(?1, account_id)",
                    )?
                    .query_row([query.account_id], |r| r.get(0))?,
            })
        })
    }

    /// How many conversations match, on all pages together.
    pub fn count_threads(&self, query: &ThreadQuery) -> Result<i64> {
        let query = ThreadQuery {
            cursor: None,
            ..query.clone()
        };
        let Some(m) = matching(&query)? else {
            return Ok(0);
        };
        self.read(|c| {
            let sql = format!("SELECT count(*) FROM {} WHERE 1{}", m.from, m.filter);
            Ok(c.prepare_cached(&sql)?
                .query_row(params_from_iter(m.args), |r| r.get(0))?)
        })
    }

    /// The same page as `threads`, but short and with no limit on its size.
    pub fn thread_lines(&self, query: &ThreadQuery) -> Result<(Vec<ThreadLine>, Option<String>)> {
        let Some(m) = matching(query)? else {
            return Ok((Vec::new(), None));
        };
        let sql = format!(
            "SELECT t.id, k.from_email, t.subject, t.date, t.message_count
             FROM ({}) i CROSS JOIN threads t ON t.id = i.thread_id CROSS JOIN contents k ON k.id = {SENDER}",
            page_sql(&m, query.limit + 1)
        );
        let mut lines: Vec<ThreadLine> = self.read(|c| {
            Ok(c.prepare_cached(&sql)?
                .query_map(params_from_iter(m.args), |r| {
                    Ok(ThreadLine {
                        id: r.get(0)?,
                        sender: r.get(1)?,
                        subject: r.get(2)?,
                        date: r.get(3)?,
                        messages: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })?;
        lines.sort_by_key(|l| std::cmp::Reverse((l.date, l.id)));
        let next = next_cursor(&mut lines, query.limit, |l| (l.date, l.id));
        Ok((lines, next))
    }

    /// Finds what an action would change and keeps the list for `apply_batch`.
    /// Mail is not touched.
    pub fn preview_batch(
        &self,
        query: &ThreadQuery,
        action: BulkAction,
        include: Include,
        now: i64,
    ) -> Result<BatchPreview> {
        self.write(|tx| {
            forget_old(tx, now)?;
            let found = hits(tx, query, Some(action))?;
            let mut skipped = Skipped::default();
            let mut chosen: Vec<&Hit> = Vec::new();
            for hit in &found {
                if !hit.changes {
                    skipped.unchanged += 1;
                    continue;
                }
                let starred = hit.starred && !include.starred;
                let attachments = hit.attachments && !include.attachments;
                let replied = hit.replied && !include.replied;
                skipped.starred += i64::from(starred);
                skipped.attachments += i64::from(attachments);
                skipped.replied += i64::from(replied);
                if starred || attachments || replied {
                    skipped.total += 1;
                } else {
                    chosen.push(hit);
                }
            }
            let mut preview = BatchPreview {
                skipped,
                ..BatchPreview::default()
            };
            if chosen.is_empty() {
                return Ok(preview);
            }
            let accounts: BTreeSet<i64> = chosen.iter().map(|h| h.account_id).collect();
            check_folders(tx, action, accounts)?;

            preview.expires_at = now + PREVIEW_TIME;
            let (row, code): (i64, String) = tx
                .prepare_cached(
                    "INSERT INTO batches (code, action, starred, attachments, replied, bucket, newest, created_at, expires_at)
                     VALUES (lower(hex(randomblob(8))), ?1, ?2, ?3, ?4, ?5, (SELECT coalesce(max(id), 0) FROM contents), ?6, ?7)
                     RETURNING id, code",
                )?
                .query_row(
                    params![
                        action.name(),
                        include.starred,
                        include.attachments,
                        include.replied,
                        bucket(query),
                        now,
                        preview.expires_at
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO batch_threads (batch_id, thread_id, messages) VALUES (?1, ?2, ?3)",
            )?;
            for hit in &chosen {
                insert.execute([row, hit.id, hit.messages])?;
            }
            preview.id = Some(code);
            preview.conversations = chosen.len() as i64;
            preview.unread = chosen.iter().filter(|h| h.unread).count() as i64;
            preview.senders = group(chosen.iter().copied(), GroupBy::Address);
            preview.sample = sample(&chosen);
            Ok(preview)
        })
    }

    /// Changes the conversations of a preview, all or none of them. Works once.
    /// The server follows later; see `batch_status`.
    pub fn apply_batch(&self, code: &str, now: i64) -> Result<BatchApplied> {
        self.write(|tx| {
            let batch = batch(tx, code)?.ok_or(Error::NotFound("Preview"))?;
            if batch.applied_at.is_some() {
                return Err(Error::Invalid(
                    "This preview has been applied already, and works only once".into(),
                ));
            }
            if now >= batch.expires_at {
                return Err(Error::Invalid("This preview has expired. Make a new one".into()));
            }
            let frozen: Vec<(i64, i64)> = tx
                .prepare_cached(
                    "SELECT thread_id, messages FROM batch_threads WHERE batch_id = ?1",
                )?
                .query_map([batch.row], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut done = BatchApplied::default();
            let mut changes = Changes::default();
            let mut checked = BTreeSet::new();
            for (thread, messages) in frozen {
                let Some((account, snoozed)) = still_the_same(tx, &batch, thread, messages)? else {
                    done.changed_since += 1;
                    continue;
                };
                if checked.insert(account) {
                    check_folders(tx, batch.action, [account])?;
                }
                let changed = apply_to(tx, &batch, thread, account, &mut changes)?;
                if changed == 0 {
                    continue;
                }
                if snoozed.is_some() && batch.action != BulkAction::Read {
                    tx.prepare_cached(
                        "UPDATE batch_threads SET snoozed_until = ?3 WHERE batch_id = ?1 AND thread_id = ?2",
                    )?
                    .execute(params![batch.row, thread, snoozed])?;
                }
                done.conversations += 1;
                done.messages += changed;
            }
            changes.finish(tx)?;
            tx.execute(
                "UPDATE batches SET applied_at = ?2, conversations = ?3, messages = ?4 WHERE id = ?1",
                params![batch.row, now, done.conversations, done.messages],
            )?;
            Ok(done)
        })
    }

    /// Returns every message of a batch to where it was, or to unread. Leaves
    /// alone what has been changed again since.
    pub fn undo_batch(&self, code: &str) -> Result<BatchUndone> {
        self.write(|tx| {
            let batch = applied(tx, code)?;
            if batch.undone_at.is_some() {
                return Err(Error::Invalid("This batch has been undone already".into()));
            }
            /// Content, origin and where the batch put it.
            type Item = (i64, Option<i64>, Option<i64>);
            let mut threads: BTreeMap<i64, Vec<Item>> = BTreeMap::new();
            let mut stmt = tx.prepare_cached(
                "SELECT c.thread_id, b.content_id, b.from_folder, b.to_folder
                 FROM batch_items b CROSS JOIN contents c ON c.id = b.content_id WHERE b.batch_id = ?1",
            )?;
            let mut rows = stmt.query([batch.row])?;
            while let Some(r) = rows.next()? {
                let item = (r.get(1)?, r.get(2)?, r.get(3)?);
                threads.entry(r.get(0)?).or_default().push(item);
            }
            let mut changes = Changes::default();
            let mut done = BatchUndone::default();
            for (thread, items) in &threads {
                let entries = threads::entries(tx, *thread)?;
                let mut returned = 0;
                for (content, from, to) in items {
                    let entry = entries.iter().find(|e| e.main().content_id == *content);
                    if let Some(entry) = entry
                        && put_back(tx, batch.action, entry, *from, *to, &mut changes)?
                    {
                        returned += 1;
                    }
                }
                if returned > 0 {
                    done.conversations += 1;
                    done.messages += returned;
                    let snoozed: Option<i64> = tx
                        .prepare_cached(
                            "SELECT b.snoozed_until FROM batch_threads b JOIN threads t ON t.id = b.thread_id
                             WHERE b.batch_id = ?1 AND b.thread_id = ?2 AND b.snoozed_until > ?3 AND t.snoozed_until IS NULL",
                        )?
                        .query_row([batch.row, *thread, now()], |r| r.get(0))
                        .optional()?;
                    if snoozed.is_some() {
                        set_snooze(tx, *thread, snoozed, &mut changes)?;
                    }
                }
            }
            changes.finish(tx)?;
            done.left = batch.messages - done.messages;
            tx.execute(
                "UPDATE batches SET undone_at = ?2 WHERE id = ?1",
                params![batch.row, now()],
            )?;
            // From now on this is about the way back.
            tx.execute(
                "UPDATE batch_items SET error = NULL WHERE batch_id = ?1 AND error IS NOT NULL",
                [batch.row],
            )?;
            Ok(done)
        })
    }

    pub fn batch_status(&self, code: &str) -> Result<BatchStatus> {
        self.read(|c| status(c, applied(c, code)?))
    }

    /// The latest first.
    pub fn recent_batches(&self, limit: u32) -> Result<Vec<BatchStatus>> {
        self.read(|c| {
            let batches: Vec<Batch> = c
                .prepare_cached(
                    "SELECT * FROM batches WHERE applied_at IS NOT NULL ORDER BY applied_at DESC, id DESC LIMIT ?1",
                )?
                .query_map([limit], batch_row)?
                .collect::<rusqlite::Result<_>>()?;
            batches.into_iter().map(|b| status(c, b)).collect()
        })
    }
}

/// The account of a conversation and its snooze, if it is what the preview
/// showed: no new mail, still in that list, nothing in the way.
fn still_the_same(
    tx: &Transaction,
    batch: &Batch,
    thread: i64,
    messages: i64,
) -> Result<Option<(i64, Option<i64>)>> {
    let Include {
        starred,
        attachments,
        replied,
    } = batch.include;
    let sql = format!(
        "SELECT t.account_id, t.snoozed_until FROM threads t
         JOIN thread_index i ON i.thread_id = t.id AND i.bucket = ?2
         WHERE t.id = ?1 AND t.message_count <= ?3
           AND NOT EXISTS (SELECT 1 FROM contents c WHERE c.thread_id = t.id AND c.id > ?4)
           AND (?5 OR NOT t.starred) AND (?6 OR NOT t.has_attachments) AND (?7 OR NOT {REPLIED})"
    );
    Ok(tx
        .prepare_cached(&sql)?
        .query_row(
            params![
                thread,
                batch.bucket,
                messages,
                batch.newest,
                starred,
                attachments,
                replied
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Changes one conversation and remembers its messages. Returns how many.
fn apply_to(
    tx: &Transaction,
    batch: &Batch,
    thread: i64,
    account: i64,
    changes: &mut Changes,
) -> Result<i64> {
    let mut items: Vec<(i64, Option<i64>, Option<i64>)> = Vec::new();
    if batch.action == BulkAction::Read {
        let unread = |e: &&Entry| e.0.iter().any(|c| !c.seen);
        for entry in threads::entries(tx, thread)?.iter().filter(unread) {
            items.push((entry.main().content_id, None, None));
        }
    }
    act(tx, thread, account, &batch.action.action(), changes)?;
    if batch.action != BulkAction::Read {
        // Only what has just been moved has an origin now.
        for entry in threads::entries(tx, thread)? {
            if let Some(copy) = entry.0.iter().find(|c| c.moved_from.is_some()) {
                items.push((copy.content_id, copy.moved_from, Some(copy.folder_id)));
            }
        }
    }
    let mut insert = tx.prepare_cached(
        "INSERT INTO batch_items (batch_id, content_id, from_folder, to_folder) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (content, from, to) in &items {
        insert.execute(params![batch.row, content, from, to])?;
    }
    Ok(items.len() as i64)
}

/// False when the message is no longer as the batch left it.
fn put_back(
    tx: &Transaction,
    action: BulkAction,
    entry: &Entry,
    from: Option<i64>,
    to: Option<i64>,
    changes: &mut Changes,
) -> Result<bool> {
    if action == BulkAction::Read {
        let read = entry.0.iter().all(|c| c.seen);
        if read {
            set_flags(tx, &entry.0, Some(false), None, changes)?;
        }
        return Ok(read);
    }
    // Either folder may have been deleted.
    let (Some(from), Some(to)) = (from, to) else {
        return Ok(false);
    };
    let Some(copy) = entry.0.iter().find(|c| c.folder_id == to) else {
        return Ok(false);
    };
    take_back(tx, entry, copy, from, changes)?;
    tx.prepare_cached("UPDATE messages SET moved_from = NULL WHERE content_id = ?1")?
        .execute([copy.content_id])?;
    Ok(true)
}

/// The server has refused a change for good. The batch that wanted it says so.
pub(super) fn note_failure(
    tx: &Transaction,
    to: Option<i64>,
    seen: Option<bool>,
    messages: &[i64],
    error: &str,
) -> Result<()> {
    let mut update = tx.prepare_cached(
        "UPDATE batch_items SET error = ?4
         WHERE content_id = (SELECT content_id FROM messages WHERE id = ?1)
           AND batch_id = (
               SELECT max(b.id) FROM messages m
               JOIN batch_items i ON i.content_id = m.content_id JOIN batches b ON b.id = i.batch_id
               WHERE m.id = ?1 AND CASE b.action
                   WHEN 'read' THEN ?3 = (b.undone_at IS NULL)
                   ELSE ?2 = CASE WHEN b.undone_at IS NULL THEN i.to_folder ELSE i.from_folder END END)",
    )?;
    for message in messages {
        update.execute(params![message, to, seen, error])?;
    }
    Ok(())
}

/// One row per message of batch ?1, with its state and account. A row of
/// `messages` holds what the user sees next to what the server has confirmed,
/// so nothing counts as synced that the server has not taken. A moved message
/// has no UID until the server has told it or a sync has found it there.
const STATES: &str = "
    SELECT content_id, thread_id, account_id, error,
           CASE WHEN error IS NOT NULL THEN 'failed'
                WHEN copies = 0 THEN 'gone'
                WHEN waiting THEN 'waiting'
                WHEN there THEN 'synced'
                ELSE 'changed' END AS state
    FROM (
        SELECT i.content_id, c.thread_id, c.account_id, i.error, count(m.id) AS copies,
               coalesce(max(CASE b.action
                   WHEN 'read' THEN m.seen <> m.srv_seen OR EXISTS (
                       SELECT 1 FROM op_messages om JOIN ops o ON o.id = om.op_id
                       WHERE om.message_id = m.id AND o.seen IS NOT NULL)
                   ELSE m.folder_id <> m.srv_folder_id OR m.uid IS NULL OR EXISTS (
                       SELECT 1 FROM op_messages om JOIN ops o ON o.id = om.op_id
                       WHERE om.message_id = m.id AND o.kind = 'move') END), 0) AS waiting,
               coalesce(max(CASE b.action
                   WHEN 'read' THEN m.seen = (b.undone_at IS NULL)
                   ELSE m.folder_id = CASE WHEN b.undone_at IS NULL THEN i.to_folder ELSE i.from_folder END END), 0) AS there
        FROM batches b
        CROSS JOIN batch_items i ON i.batch_id = b.id
        CROSS JOIN contents c ON c.id = i.content_id
        LEFT JOIN messages m ON m.content_id = i.content_id
        WHERE b.id = ?1 GROUP BY i.content_id)";

fn status(c: &Connection, batch: Batch) -> Result<BatchStatus> {
    let mut status = BatchStatus {
        id: batch.code,
        action: batch.action,
        applied_at: batch.applied_at.unwrap_or_default(),
        undone_at: batch.undone_at,
        conversations: batch.conversations,
        messages: batch.messages,
        synced: 0,
        waiting: 0,
        failed: 0,
        changed_since: 0,
        gone: 0,
        waiting_in: Vec::new(),
        retrying: Vec::new(),
        failures: Vec::new(),
    };
    let mut stmt = c.prepare_cached(&format!(
        "SELECT state, account_id, count(*) FROM ({STATES}) GROUP BY state, account_id ORDER BY account_id"
    ))?;
    let mut rows = stmt.query([batch.row])?;
    while let Some(r) = rows.next()? {
        let (account, count): (i64, i64) = (r.get(1)?, r.get(2)?);
        match r.get::<_, String>(0)?.as_str() {
            "synced" => status.synced += count,
            "failed" => status.failed += count,
            "changed" => status.changed_since += count,
            "waiting" => {
                status.waiting += count;
                status.waiting_in.push((account, count));
            }
            _ => {}
        }
    }
    status.gone =
        status.messages - status.synced - status.failed - status.changed_since - status.waiting;
    if status.waiting > 0 {
        status.retrying = c
            .prepare_cached(
                "SELECT DISTINCT o.last_error FROM batch_items i
                 CROSS JOIN messages m ON m.content_id = i.content_id
                 CROSS JOIN op_messages om ON om.message_id = m.id
                 CROSS JOIN ops o ON o.id = om.op_id
                 WHERE i.batch_id = ?1 AND o.last_error IS NOT NULL LIMIT 3",
            )?
            .query_map([batch.row], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    if status.failed > 0 {
        status.failures = c
            .prepare_cached(&format!(
                "SELECT s.thread_id, k.from_email, t.subject, min(s.error) FROM ({STATES}) s
                 JOIN contents k ON k.id = s.content_id JOIN threads t ON t.id = s.thread_id
                 WHERE s.state = 'failed' GROUP BY s.thread_id ORDER BY s.thread_id DESC LIMIT {MAX_FAILURES}"
            ))?
            .query_map([batch.row], |r| {
                Ok(BatchFailure {
                    thread_id: r.get(0)?,
                    sender: r.get(1)?,
                    subject: r.get(2)?,
                    error: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(status)
}

fn forget_old(tx: &Transaction, now: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM batches WHERE coalesce(applied_at < ?1, expires_at < ?2)",
        [now - KEEP_BATCH, now - KEEP_EXPIRED],
    )?;
    Ok(())
}
