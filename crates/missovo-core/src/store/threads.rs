//! What a thread consists of, and the derived rows that depend on it.
//!
//! After changing messages, call `settle` when folders or UIDs changed, then
//! `ops::reconcile`, then `refresh`; `Changes::finish` does this in order.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{json, now, ops, role_from, to_json};
use crate::Result;
use crate::models::*;

/// How long an emptied thread waits for its mail to turn up elsewhere.
const KEEP_EMPTY: i64 = 7 * 86_400;
const MAX_PARTICIPANTS: usize = 20;

/// The `thread_index` bucket of a view. Folders use their positive id.
pub(super) fn view_bucket(view: View) -> i64 {
    match view {
        View::Inbox => -1,
        View::Starred => -2,
        View::Snoozed => -3,
        View::Sent => -4,
        View::Archive => -5,
        View::Spam => -6,
        View::Trash => -7,
        View::All => -8,
    }
}

/// One visible row of `messages`.
pub(super) struct Copy {
    pub id: i64,
    pub content_id: i64,
    pub folder_id: i64,
    pub role: FolderRole,
    pub seen: bool,
    pub flagged: bool,
    pub outgoing: bool,
    pub moved_from: Option<i64>,
    from: Address,
    date: i64,
    has_attachments: bool,
}

/// A message of the thread with all its copies, best one first.
pub(super) struct Entry(pub Vec<Copy>);

impl Entry {
    /// The copy that stands for the message.
    pub fn main(&self) -> &Copy {
        &self.0[0]
    }
    pub fn has(&self, role: FolderRole) -> bool {
        self.0.iter().any(|c| c.role == role)
    }
    pub fn is_live(&self) -> bool {
        !matches!(self.main().role, FolderRole::Spam | FolderRole::Trash)
    }
}

/// Decides which copy stands for a message. Archive comes after the folders
/// that Gmail also shows in All Mail; trash and spam come last.
fn rank(role: FolderRole) -> u8 {
    match role {
        FolderRole::Inbox => 0,
        FolderRole::Other => 1,
        FolderRole::Sent => 2,
        FolderRole::Drafts => 3,
        FolderRole::Archive => 4,
        FolderRole::Spam => 5,
        FolderRole::Trash => 6,
    }
}

/// The messages of a thread, oldest first, each counted once.
pub(super) fn entries(c: &Connection, thread_id: i64) -> Result<Vec<Entry>> {
    let mut stmt = c.prepare_cached(
        "SELECT m.id, m.content_id, m.folder_id, f.role, m.seen, m.flagged, c.outgoing, m.moved_from,
                c.from_name, c.from_email, c.date, c.has_attachments
         FROM contents c
         CROSS JOIN messages m ON m.content_id = c.id
         CROSS JOIN folders f ON f.id = m.folder_id
         WHERE c.thread_id = ?1 AND m.hidden = 0
         ORDER BY c.date, m.id",
    )?;
    let copies = stmt.query_map([thread_id], |r| {
        Ok(Copy {
            id: r.get(0)?,
            content_id: r.get(1)?,
            folder_id: r.get(2)?,
            role: role_from(r.get_ref(3)?.as_str()?),
            seen: r.get(4)?,
            flagged: r.get(5)?,
            outgoing: r.get(6)?,
            moved_from: r.get(7)?,
            from: Address {
                name: r.get(8)?,
                email: r.get(9)?,
            },
            date: r.get(10)?,
            has_attachments: r.get(11)?,
        })
    })?;
    // Only equal content makes two copies one message. Going by Message-ID or
    // sender would let a forged message take the place of a genuine one.
    let mut entries: Vec<Entry> = Vec::new();
    let mut known: HashMap<i64, usize> = HashMap::new();
    for copy in copies {
        let copy = copy?;
        let at = *known.entry(copy.content_id).or_insert(entries.len());
        match entries.get_mut(at) {
            Some(entry) => entry.0.push(copy),
            None => entries.push(Entry(vec![copy])),
        }
    }
    for entry in &mut entries {
        entry.0.sort_by_key(|c| (rank(c.role), c.id));
    }
    entries.sort_by_key(|e| (e.main().date, e.main().id));
    Ok(entries)
}

/// Rewrites the aggregates and list positions of these threads.
pub(super) fn refresh(tx: &Transaction, threads: impl IntoIterator<Item = i64>) -> Result<()> {
    let mut emptied = false;
    for id in threads {
        let entries = entries(tx, id)?;
        let Some(newest) = entries.last() else {
            tx.prepare_cached("DELETE FROM thread_index WHERE thread_id = ?1")?
                .execute([id])?;
            tx.prepare_cached("UPDATE threads SET message_count = 0, emptied_at = coalesce(emptied_at, ?2) WHERE id = ?1")?
                .execute([id, now()])?;
            emptied = true;
            continue;
        };
        let any_live = entries.iter().any(Entry::is_live);
        // Trashed mail does not make the rest of a thread unread or starred.
        let counts = |e: &&Entry| e.is_live() || !any_live;
        let unread = entries.iter().filter(counts).any(|e| !e.main().seen);
        let starred = entries.iter().filter(counts).any(|e| e.main().flagged);
        let has_attachments = entries.iter().any(|e| e.main().has_attachments);
        let date = newest.main().date;

        let mut subject = String::new();
        for entry in &entries {
            subject = tx
                .prepare_cached("SELECT subject FROM contents WHERE id = ?1")?
                .query_row([entry.main().content_id], |r| r.get(0))?;
            if !subject.is_empty() {
                break;
            }
        }
        let snippet: String = tx
            .prepare_cached("SELECT snippet FROM contents WHERE id = ?1")?
            .query_row([newest.main().content_id], |r| r.get(0))?;

        let (account_id, category, snoozed): (i64, Option<String>, bool) = tx
            .prepare_cached(
                "UPDATE threads SET subject = ?2, participants = ?3, snippet = ?4, date = ?5, message_count = ?6,
                        unread = ?7, starred = ?8, has_attachments = ?9, emptied_at = NULL
                 WHERE id = ?1 RETURNING account_id, category, snoozed_until IS NOT NULL",
            )?
            .query_row(
                params![
                    id,
                    subject,
                    to_json(&participants(tx, &entries)?)?,
                    snippet,
                    date,
                    entries.len() as i64,
                    unread,
                    starred,
                    has_attachments
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;

        let buckets = buckets(&entries, any_live, starred, snoozed);
        tx.prepare_cached("DELETE FROM thread_index WHERE thread_id = ?1")?
            .execute([id])?;
        let mut insert = tx.prepare_cached(
            "INSERT INTO thread_index (bucket, date, thread_id, account_id, unread, category)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for bucket in buckets {
            insert.execute(params![bucket, date, id, account_id, unread, category])?;
        }
    }
    if emptied {
        forget_empty(tx)?;
    }
    Ok(())
}

/// Every list the thread belongs to. This is where the view rules live.
fn buckets(entries: &[Entry], any_live: bool, starred: bool, snoozed: bool) -> BTreeSet<i64> {
    let mut buckets = BTreeSet::new();
    for entry in entries {
        for copy in &entry.0 {
            if copy.role != FolderRole::Inbox || !snoozed {
                buckets.insert(copy.folder_id);
            }
        }
        let view = match entry.main().role {
            FolderRole::Inbox if snoozed => None,
            FolderRole::Inbox => Some(View::Inbox),
            FolderRole::Sent => Some(View::Sent),
            FolderRole::Spam => Some(View::Spam),
            FolderRole::Trash => Some(View::Trash),
            FolderRole::Archive => Some(View::Archive),
            // A labelled message on Gmail that has left the inbox.
            FolderRole::Other if entry.has(FolderRole::Archive) => Some(View::Archive),
            FolderRole::Other | FolderRole::Drafts => None,
        };
        buckets.extend(view.map(view_bucket));
        if entry.has(FolderRole::Sent) {
            buckets.insert(view_bucket(View::Sent));
        }
    }
    if any_live {
        buckets.insert(view_bucket(View::All));
        if starred {
            buckets.insert(view_bucket(View::Starred));
        }
        if snoozed {
            buckets.insert(view_bucket(View::Snoozed));
        }
    }
    buckets
}

/// Senders in order of appearance, or the recipients when only the user wrote.
fn participants(tx: &Transaction, entries: &[Entry]) -> Result<Vec<Address>> {
    let mut people: Vec<Address> = Vec::new();
    if entries.iter().all(|e| e.main().outgoing) {
        for entry in entries {
            let recipients: Vec<Address> = tx
                .prepare_cached("SELECT recipients FROM contents WHERE id = ?1")?
                .query_row([entry.main().content_id], |r| json(r, "recipients"))?;
            recipients.iter().for_each(|p| add_person(&mut people, p));
        }
    }
    if people.is_empty() {
        entries
            .iter()
            .for_each(|e| add_person(&mut people, &e.main().from));
    }
    Ok(people)
}

fn add_person(people: &mut Vec<Address>, person: &Address) {
    if person.email.is_empty() && person.name.is_empty() {
        return;
    }
    if let Some(known) = people
        .iter_mut()
        .find(|p| p.email.eq_ignore_ascii_case(&person.email))
    {
        if known.name.is_empty() {
            known.name.clone_from(&person.name);
        }
    } else if people.len() < MAX_PARTICIPANTS {
        people.push(person.clone());
    }
}

fn forget_empty(tx: &Transaction) -> Result<()> {
    tx.prepare_cached("DELETE FROM threads WHERE emptied_at < ?1")?
        .execute([now() - KEEP_EMPTY])?;
    Ok(())
}

pub(super) fn in_folder(tx: &Transaction, folder_id: i64) -> Result<BTreeSet<i64>> {
    Ok(tx
        .prepare_cached(
            "SELECT DISTINCT c.thread_id FROM messages m JOIN contents c ON c.id = m.content_id WHERE m.folder_id = ?1",
        )?
        .query_map([folder_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Finds or creates the thread for a message, joining threads that turn out
/// to be one. Returns it and whether the message was already known.
pub(super) fn assign(
    tx: &Transaction,
    account_id: i64,
    message_id: &str,
    linked: &[&str],
    changes: &mut Changes,
) -> Result<(i64, bool)> {
    let mut find = tx.prepare_cached(
        "SELECT thread_id, present FROM refs WHERE account_id = ?1 AND message_id = ?2",
    )?;
    let mut found = BTreeSet::new();
    let mut known = false;
    for id in linked.iter().copied().chain([message_id]) {
        let row: Option<(i64, bool)> = find
            .query_row(params![account_id, id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((thread, present)) = row {
            found.insert(thread);
            known |= present && id == message_id;
        }
    }
    let thread = match found.len() {
        0 => {
            tx.prepare_cached("INSERT INTO threads (account_id) VALUES (?1)")?
                .execute([account_id])?;
            tx.last_insert_rowid()
        }
        1 => *found.iter().next().expect("one element"),
        _ => merge(tx, &found, changes)?,
    };
    let mut insert = tx.prepare_cached(
        "INSERT INTO refs (account_id, message_id, thread_id) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?;
    for id in linked.iter().copied().chain([message_id]) {
        insert.execute(params![account_id, id, thread])?;
    }
    Ok((thread, known))
}

fn merge(tx: &Transaction, ids: &BTreeSet<i64>, changes: &mut Changes) -> Result<i64> {
    struct Part {
        id: i64,
        filled: bool,
        category: Option<String>,
        gist: Option<String>,
        summary: Option<String>,
        snoozed: Option<i64>,
    }
    let mut parts = Vec::new();
    for id in ids {
        parts.push(
            tx.prepare_cached("SELECT * FROM threads WHERE id = ?1")?
                .query_row([id], |r| {
                    Ok(Part {
                        id: r.get("id")?,
                        filled: r.get::<_, i64>("message_count")? > 0,
                        category: r.get("category")?,
                        gist: r.get("gist")?,
                        summary: r.get("summary")?,
                        snoozed: r.get("snoozed_until")?,
                    })
                })?,
        );
    }
    // Keep the thread people have been looking at, else the oldest.
    parts.sort_by_key(|p| (!p.filled, p.id));
    let keep = parts[0].id;
    // Joining a snoozed thread must not hide mail that was in plain sight.
    let snoozed = if parts
        .iter()
        .filter(|p| p.filled)
        .all(|p| p.snoozed.is_some())
    {
        parts.iter().filter_map(|p| p.snoozed).min()
    } else {
        None
    };
    let category = parts.iter_mut().find_map(|p| p.category.take());
    let gist = parts.iter_mut().find_map(|p| p.gist.take());
    let summary = parts.iter_mut().find_map(|p| p.summary.take());
    tx.prepare_cached(
        "UPDATE threads SET category = ?2, gist = ?3, summary = ?4, snoozed_until = ?5, summary_stale = 1 WHERE id = ?1",
    )?
    .execute(params![keep, category, gist, summary, snoozed])?;
    for part in &parts[1..] {
        tx.prepare_cached("UPDATE contents SET thread_id = ?2 WHERE thread_id = ?1")?
            .execute([part.id, keep])?;
        tx.prepare_cached("UPDATE refs SET thread_id = ?2 WHERE thread_id = ?1")?
            .execute([part.id, keep])?;
        tx.prepare_cached("DELETE FROM threads WHERE id = ?1")?
            .execute([part.id])?;
        changes.threads.remove(&part.id);
    }
    changes.threads.insert(keep);
    Ok(keep)
}

/// What a transaction touched and still has to bring in line.
#[derive(Default)]
pub(super) struct Changes {
    /// Messages whose folder or UID changed.
    pub moved: BTreeSet<i64>,
    /// Messages whose flags changed.
    pub flagged: BTreeSet<i64>,
    pub threads: BTreeSet<i64>,
}

impl Changes {
    pub fn finish(mut self, tx: &Transaction) -> Result<()> {
        for id in self.moved.union(&self.flagged) {
            self.threads.extend(thread_of(tx, *id)?);
        }
        settle(tx, &mut self)?;
        ops::reconcile(tx, self.moved.union(&self.flagged).copied())?;
        refresh(tx, self.threads)
    }
}

fn thread_of(tx: &Transaction, message: i64) -> Result<Option<i64>> {
    Ok(tx
        .prepare_cached("SELECT c.thread_id FROM messages m JOIN contents c ON c.id = m.content_id WHERE m.id = ?1")?
        .query_row([message], |r| r.get(0))
        .optional()?)
}

/// A row of `messages` as `settle` sees it.
struct Twin {
    id: i64,
    folder: i64,
    seen: bool,
    flagged: bool,
    srv_folder: i64,
    uid: Option<u32>,
    srv_seen: bool,
    srv_flagged: bool,
    /// The row that has taken over while this one is hidden.
    twin: Option<i64>,
}

impl Twin {
    /// The server has it where the user sees it.
    fn settled(&self) -> bool {
        self.uid.is_some() && self.folder == self.srv_folder
    }
}

/// Every copy of one message.
fn twins(tx: &Transaction, content_id: i64) -> Result<Vec<Twin>> {
    Ok(tx
        .prepare_cached(
            "SELECT id, folder_id, seen, flagged, srv_folder_id, uid, srv_seen, srv_flagged, twin
             FROM messages WHERE content_id = ?1 ORDER BY id",
        )?
        .query_map([content_id], |r| {
            Ok(Twin {
                id: r.get(0)?,
                folder: r.get(1)?,
                seen: r.get(2)?,
                flagged: r.get(3)?,
                srv_folder: r.get(4)?,
                uid: r.get(5)?,
                srv_seen: r.get(6)?,
                srv_flagged: r.get(7)?,
                twin: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Makes sure that a move into a folder which has the message already shows
/// it once. The moved row is hidden and only remembers that the server still
/// has to remove it from the old folder; its twin stands for the message from
/// then on, wherever the user puts it. When the move is done, one row is left.
fn settle(tx: &Transaction, changes: &mut Changes) -> Result<()> {
    let mut contents: BTreeSet<i64> = BTreeSet::new();
    for id in &changes.moved {
        contents.extend(
            tx.prepare_cached("SELECT content_id FROM messages WHERE id = ?1")?
                .query_row([id], |r| r.get::<_, i64>(0))
                .optional()?,
        );
    }
    for content in contents {
        let rows = twins(tx, content)?;
        if rows.len() == 1 && rows[0].twin.is_none() {
            continue;
        }
        for row in rows.iter().filter(|r| r.twin.is_some()) {
            let twin = rows.iter().find(|t| Some(t.id) == row.twin);
            match twin {
                Some(_) if row.uid.is_some() && !row.settled() => {}
                Some(_) if row.uid.is_none() => delete_row(tx, row.id)?,
                // The twin has been waiting for this very UID.
                Some(twin) if twin.uid.is_none() && twin.srv_folder == row.srv_folder => {
                    take_uid(tx, twin.id, row)?;
                    changes.moved.insert(twin.id);
                }
                // A second copy after all, or the twin is gone: show it.
                _ => show(tx, row.id)?,
            }
        }

        // The UID of a finished move is unknown, but a sync has stored the
        // message in the target already.
        let rows = twins(tx, content)?;
        let visible = |r: &&Twin| r.twin.is_none();
        for row in rows.iter().filter(visible).filter(|r| r.uid.is_none()) {
            let known = rows
                .iter()
                .filter(visible)
                .find(|t| t.settled() && t.folder == row.srv_folder);
            match known {
                Some(known) if row.folder == row.srv_folder => {
                    hand_over_origin(tx, row.id, known.id)?;
                    delete_row(tx, row.id)?;
                }
                Some(known) => {
                    take_uid(tx, row.id, known)?;
                    break;
                }
                None => {}
            }
        }

        let rows = twins(tx, content)?;
        let mut shown: BTreeMap<i64, &Twin> = BTreeMap::new();
        for row in rows.iter().filter(visible).filter(|r| r.settled()) {
            shown.entry(row.folder).or_insert(row);
        }
        for row in rows.iter().filter(visible).filter(|r| !r.settled()) {
            let other = *shown.entry(row.folder).or_insert(row);
            if other.id == row.id {
                continue;
            }
            tx.prepare_cached("UPDATE messages SET hidden = 1, twin = ?2 WHERE id = ?1")?
                .execute([row.id, other.id])?;
            hand_over_origin(tx, row.id, other.id)?;
            if other.settled() && (row.seen, row.flagged) != (other.seen, other.flagged) {
                // Gmail: the All Mail copy takes over with the flags the
                // inbox copy had, which may not have been synced there yet.
                tx.prepare_cached(
                    "UPDATE messages SET seen = ?2, flagged = ?3, srv_seen = ?4, srv_flagged = ?5 WHERE id = ?1",
                )?
                .execute(params![other.id, row.seen, row.flagged, row.srv_seen, row.srv_flagged])?;
                changes.flagged.insert(other.id);
            }
        }
    }
    Ok(())
}

pub(super) fn show(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("UPDATE messages SET hidden = 0, twin = NULL WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

/// Undo asks the row that is left where the message came from.
fn hand_over_origin(tx: &Transaction, from: i64, to: i64) -> Result<()> {
    tx.prepare_cached(
        "UPDATE messages SET moved_from = coalesce((SELECT moved_from FROM messages WHERE id = ?1), moved_from)
         WHERE id = ?2",
    )?
    .execute([from, to])?;
    Ok(())
}

fn delete_row(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM messages WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

/// `id` turns out to be the message that `from` stands for on the server.
fn take_uid(tx: &Transaction, id: i64, from: &Twin) -> Result<()> {
    delete_row(tx, from.id)?;
    tx.prepare_cached("UPDATE messages SET uid = ?2, srv_seen = ?3, srv_flagged = ?4, moved_at = NULL WHERE id = ?1")?
        .execute(params![id, from.uid, from.srv_seen, from.srv_flagged])?;
    Ok(())
}

/// Removes rows that are gone from the server.
pub(super) fn delete_messages(tx: &Transaction, ids: &[i64]) -> Result<()> {
    let mut changes = Changes::default();
    let mut contents = BTreeSet::new();
    for id in ids {
        changes.threads.extend(thread_of(tx, *id)?);
        contents.extend(
            tx.prepare_cached("DELETE FROM messages WHERE id = ?1 RETURNING content_id")?
                .query_row([id], |r| r.get::<_, i64>(0))
                .optional()?,
        );
    }
    // A hidden twin may have to show again.
    for content in contents {
        let hidden: Vec<i64> = tx
            .prepare_cached("SELECT id FROM messages WHERE content_id = ?1 AND hidden = 1")?
            .query_map([content], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        changes.moved.extend(hidden);
    }
    changes.finish(tx)?;
    ops::drop_empty(tx)
}
