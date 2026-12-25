//! Actions on threads and the queue that replays them on the server.
//!
//! The queue is derived: `reconcile` compares what the user sees with what
//! the server has, after the ops already handed out, and queues the
//! difference. Opposite actions therefore cancel out by themselves.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension, Transaction, params};

use super::threads::{self, Changes, Copy, Entry};
use super::{OpKind, PendingOp, Store, bulk, now};
use crate::models::*;
use crate::{Error, Result};

/// Messages in one op, so that naming them always fits into one command. Each
/// op then succeeds or fails as a whole, and a slow or strict server gets
/// thousands of changes in portions that are retried on their own.
const MAX_OP: usize = 250;

/// Brings the queue in line with the current state of these messages.
pub(super) fn reconcile(tx: &Transaction, messages: impl IntoIterator<Item = i64>) -> Result<()> {
    /// Folder, seen, flagged.
    type State = (i64, bool, bool);
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Job {
        Flags {
            folder: i64,
            seen: Option<bool>,
            flagged: Option<bool>,
        },
        Move {
            from: i64,
            to: i64,
        },
    }
    let mut jobs: BTreeMap<Job, Vec<i64>> = BTreeMap::new();
    for id in messages {
        // Whatever the engine has not seen yet can still be changed.
        tx.prepare_cached(
            "DELETE FROM op_messages WHERE message_id = ?1 AND op_id IN (SELECT id FROM ops WHERE issued = 0)",
        )?
        .execute([id])?;
        let row: Option<[State; 2]> = tx
            .prepare_cached(
                "SELECT folder_id, seen, flagged, srv_folder_id, srv_seen, srv_flagged FROM messages WHERE id = ?1",
            )?
            .query_row([id], |r| {
                Ok([(r.get(0)?, r.get(1)?, r.get(2)?), (r.get(3)?, r.get(4)?, r.get(5)?)])
            })
            .optional()?;
        let Some([wanted, server]) = row else {
            continue;
        };
        let mut expected = server;
        let mut issued = tx.prepare_cached(
            "SELECT o.to_folder, o.seen, o.flagged FROM op_messages om JOIN ops o ON o.id = om.op_id
             WHERE om.message_id = ?1 ORDER BY o.id",
        )?;
        let mut rows = issued.query([id])?;
        while let Some(op) = rows.next()? {
            expected.0 = op.get::<_, Option<i64>>(0)?.unwrap_or(expected.0);
            expected.1 = op.get::<_, Option<bool>>(1)?.unwrap_or(expected.1);
            expected.2 = op.get::<_, Option<bool>>(2)?.unwrap_or(expected.2);
        }
        let seen = (wanted.1 != expected.1).then_some(wanted.1);
        let flagged = (wanted.2 != expected.2).then_some(wanted.2);
        if seen.is_some() || flagged.is_some() {
            jobs.entry(Job::Flags {
                folder: server.0,
                seen,
                flagged,
            })
            .or_default()
            .push(id);
        }
        if wanted.0 != expected.0 {
            jobs.entry(Job::Move {
                from: expected.0,
                to: wanted.0,
            })
            .or_default()
            .push(id);
        }
    }
    for (job, messages) in jobs {
        let (folder, kind, seen, flagged, to) = match job {
            Job::Flags {
                folder,
                seen,
                flagged,
            } => (folder, "flags", seen, flagged, None),
            Job::Move { from, to } => (from, "move", None, None, Some(to)),
        };
        for messages in messages.chunks(MAX_OP) {
            tx.prepare_cached(
                "INSERT INTO ops (account_id, kind, seen, flagged, to_folder)
                 SELECT account_id, ?2, ?3, ?4, ?5 FROM folders WHERE id = ?1",
            )?
            .execute(params![folder, kind, seen, flagged, to])?;
            assign(tx, tx.last_insert_rowid(), messages)?;
        }
    }
    drop_empty(tx)
}

fn assign(tx: &Transaction, op: i64, messages: &[i64]) -> Result<()> {
    let mut insert =
        tx.prepare_cached("INSERT INTO op_messages (op_id, message_id) VALUES (?1, ?2)")?;
    for id in messages {
        insert.execute([op, *id])?;
    }
    Ok(())
}

pub(super) fn drop_empty(tx: &Transaction) -> Result<()> {
    tx.prepare_cached(
        "DELETE FROM ops WHERE NOT EXISTS (SELECT 1 FROM op_messages om WHERE om.op_id = ops.id)",
    )?
    .execute([])?;
    Ok(())
}

/// The server has carried out the move of this message.
pub(super) fn mark_moved(tx: &Transaction, op: i64, message: i64, uid: Option<u32>) -> Result<()> {
    let to: i64 = tx
        .prepare_cached("SELECT to_folder FROM ops WHERE id = ?1")?
        .query_row([op], |r| r.get(0))?;
    // When a sync was faster, that row holds the UID; settle joins the two.
    let taken: bool = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM messages WHERE srv_folder_id = ?1 AND uid = ?2 AND id <> ?3)")?
        .query_row(params![to, uid, message], |r| r.get(0))?;
    let uid = uid.filter(|_| !taken);
    tx.prepare_cached(
        "UPDATE messages SET srv_folder_id = ?2, uid = ?3, moved_at = ?4 WHERE id = ?1",
    )?
    .execute(params![message, to, uid, now()])?;
    tx.prepare_cached("DELETE FROM op_messages WHERE op_id = ?1 AND message_id = ?2")?
        .execute([op, message])?;
    Ok(())
}

/// The folder is about to go: mail on its way there returns to where it was.
pub(super) fn cancel_moves_to(tx: &Transaction, folder_id: i64) -> Result<()> {
    let ids: BTreeSet<i64> = tx
        .prepare("SELECT id FROM messages WHERE folder_id = ?1")?
        .query_map([folder_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute("DELETE FROM ops WHERE to_folder = ?1", [folder_id])?;
    for id in &ids {
        tx.execute(
            "UPDATE messages SET folder_id = srv_folder_id, hidden = 0, twin = NULL WHERE id = ?1",
            [id],
        )?;
    }
    Changes {
        moved: ids,
        ..Changes::default()
    }
    .finish(tx)
}

struct OpRow {
    id: i64,
    is_move: bool,
    seen: Option<bool>,
    flagged: Option<bool>,
    to: Option<i64>,
    attempts: i64,
}

const OP_COLUMNS: &str = "id, kind = 'move', seen, flagged, to_folder, attempts";

fn op_row(r: &rusqlite::Row) -> rusqlite::Result<OpRow> {
    Ok(OpRow {
        id: r.get(0)?,
        is_move: r.get(1)?,
        seen: r.get(2)?,
        flagged: r.get(3)?,
        to: r.get(4)?,
        attempts: r.get(5)?,
    })
}

fn op_with_messages(tx: &Transaction, id: i64) -> Result<Option<(OpRow, Vec<i64>)>> {
    let op = tx
        .prepare_cached(&format!("SELECT {OP_COLUMNS} FROM ops WHERE id = ?1"))?
        .query_row([id], op_row)
        .optional()?;
    let Some(op) = op else { return Ok(None) };
    let messages = tx
        .prepare_cached("SELECT message_id FROM op_messages WHERE op_id = ?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some((op, messages)))
}

/// Moves some messages of an op to a new op that is otherwise equal.
fn split(tx: &Transaction, op: i64, messages: &[i64]) -> Result<i64> {
    tx.prepare_cached(
        "INSERT INTO ops (account_id, kind, seen, flagged, to_folder, issued, attempts, retry_at, last_error)
         SELECT account_id, kind, seen, flagged, to_folder, issued, attempts, retry_at, last_error
         FROM ops WHERE id = ?1",
    )?
    .execute([op])?;
    let new = tx.last_insert_rowid();
    let mut remove =
        tx.prepare_cached("DELETE FROM op_messages WHERE op_id = ?1 AND message_id = ?2")?;
    for id in messages {
        remove.execute([op, *id])?;
    }
    assign(tx, new, messages)?;
    Ok(new)
}

impl Store {
    /// Changes that can be replayed now, in the order to replay them. More can
    /// become ready once these are finished, so ask again until none are left.
    /// An op waits while a UID it needs is unknown.
    pub fn pending_ops(&self, account_id: i64, now: i64) -> Result<Vec<PendingOp>> {
        let any: bool = self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM ops WHERE account_id = ?1 AND (retry_at IS NULL OR retry_at <= ?2))",
            )?
            .query_row([account_id, now], |r| r.get(0))?)
        })?;
        if !any {
            return Ok(Vec::new());
        }
        self.write(|tx| {
            // Flags go first: a move takes the UIDs away.
            let ops: Vec<OpRow> = tx
                .prepare_cached(&format!(
                    "SELECT {OP_COLUMNS} FROM ops WHERE account_id = ?1 AND (retry_at IS NULL OR retry_at <= ?2)
                     ORDER BY kind = 'move', id"
                ))?
                .query_map([account_id, now], op_row)?
                .collect::<rusqlite::Result<_>>()?;
            let mut ready = Vec::new();
            for op in ops {
                hand_out(tx, account_id, &op, &mut ready)?;
            }
            Ok(ready)
        })
    }

    /// For moves, `new_uids` holds (database id, UID in the target) when known.
    pub fn finish_op(&self, id: i64, new_uids: &[(i64, u32)]) -> Result<()> {
        self.write(|tx| {
            let Some((op, messages)) = op_with_messages(tx, id)? else { return Ok(()) };
            let mut changes = Changes::default();
            if op.is_move {
                let uids: BTreeMap<i64, u32> = new_uids.iter().copied().collect();
                for message in messages {
                    mark_moved(tx, id, message, uids.get(&message).copied())?;
                    changes.moved.insert(message);
                }
            } else {
                for message in messages {
                    tx.prepare_cached(
                        "UPDATE messages SET srv_seen = coalesce(?2, srv_seen), srv_flagged = coalesce(?3, srv_flagged)
                         WHERE id = ?1",
                    )?
                    .execute(params![message, op.seen, op.flagged])?;
                    changes.flagged.insert(message);
                }
            }
            tx.execute("DELETE FROM ops WHERE id = ?1", [id])?;
            changes.finish(tx)
        })
    }

    /// `retry_at` None gives up and restores the state the server has.
    pub fn fail_op(&self, id: i64, error: &str, retry_at: Option<i64>) -> Result<()> {
        self.write(|tx| {
            if retry_at.is_some() {
                tx.execute(
                    "UPDATE ops SET attempts = attempts + 1, retry_at = ?2, last_error = ?3 WHERE id = ?1",
                    params![id, retry_at, error],
                )?;
                return Ok(());
            }
            let Some((op, messages)) = op_with_messages(tx, id)? else { return Ok(()) };
            bulk::note_failure(tx, op.to, op.seen, &messages, error)?;
            tx.execute("DELETE FROM ops WHERE id = ?1", [id])?;
            let mut changes = Changes::default();
            for message in messages {
                // Where the user has changed their mind since, that stands.
                if op.is_move {
                    tx.prepare_cached(
                        "UPDATE messages SET folder_id = srv_folder_id, hidden = 0, twin = NULL WHERE id = ?1 AND folder_id = ?2",
                    )?
                    .execute(params![message, op.to])?;
                    changes.moved.insert(message);
                } else {
                    tx.prepare_cached(
                        "UPDATE messages SET seen = CASE WHEN seen IS ?2 THEN srv_seen ELSE seen END,
                                flagged = CASE WHEN flagged IS ?3 THEN srv_flagged ELSE flagged END WHERE id = ?1",
                    )?
                    .execute(params![message, op.seen, op.flagged])?;
                    changes.flagged.insert(message);
                }
            }
            changes.finish(tx)
        })
    }

    /// Accounts whose folder for this action does not exist yet but can be
    /// created, with the role it needs.
    pub fn missing_folders(
        &self,
        thread_ids: &[i64],
        action: &ThreadAction,
    ) -> Result<Vec<(i64, FolderRole)>> {
        let role = match action {
            ThreadAction::Archive => FolderRole::Archive,
            ThreadAction::Trash => FolderRole::Trash,
            _ => return Ok(Vec::new()),
        };
        self.read(|c| {
            let mut missing = BTreeSet::new();
            for id in thread_ids {
                let account: Option<i64> = c
                    .prepare_cached(
                        "SELECT account_id FROM threads t WHERE id = ?1 AND message_count > 0
                           AND NOT EXISTS (SELECT 1 FROM folders f
                                           WHERE f.account_id = t.account_id AND f.role = ?2)",
                    )?
                    .query_row(params![id, super::role_name(role)], |r| r.get(0))
                    .optional()?;
                missing.extend(account);
            }
            Ok(missing.into_iter().map(|account| (account, role)).collect())
        })
    }

    pub(super) fn apply_action(&self, thread_ids: &[i64], action: &ThreadAction) -> Result<()> {
        if thread_ids.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut changes = Changes::default();
            let mut found = false;
            for id in thread_ids.iter().collect::<BTreeSet<_>>() {
                let account: Option<i64> = tx
                    .prepare_cached(
                        "SELECT account_id FROM threads WHERE id = ?1 AND message_count > 0",
                    )?
                    .query_row([id], |r| r.get(0))
                    .optional()?;
                // One vanished thread must not block the rest of a selection.
                if let Some(account) = account {
                    found = true;
                    act(tx, *id, account, action, &mut changes)?;
                }
            }
            if !found {
                return Err(Error::NotFound("Conversation"));
            }
            changes.finish(tx)
        })
    }

    /// Threads whose snooze ended by `now`; they are back in the inbox, unread.
    pub fn wake_snoozed(&self, now: i64) -> Result<Vec<i64>> {
        let due = "SELECT id FROM threads WHERE snoozed_until <= ?1 ORDER BY snoozed_until, id";
        let any = self.read(|c| Ok(c.prepare_cached(due)?.exists([now])?))?;
        if !any {
            return Ok(Vec::new());
        }
        self.write(|tx| {
            let ids: Vec<i64> = tx
                .prepare_cached(due)?
                .query_map([now], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut changes = Changes::default();
            let mut woken = Vec::new();
            for id in ids {
                set_snooze(tx, id, None, &mut changes)?;
                let entries = threads::entries(tx, id)?;
                // Deleted on another device meanwhile: let it rest.
                if !entries.iter().any(Entry::is_live) {
                    continue;
                }
                if !entries.iter().any(|e| e.has(FolderRole::Inbox)) {
                    let account =
                        tx.query_row("SELECT account_id FROM threads WHERE id = ?1", [id], |r| {
                            r.get(0)
                        })?;
                    act(tx, id, account, &ThreadAction::Inbox, &mut changes)?;
                }
                let received = entries.iter().rfind(|e| e.is_live() && !e.main().outgoing);
                if let Some(entry) = received.or(entries.last()) {
                    set_flags(tx, &entry.0, Some(false), None, &mut changes)?;
                }
                woken.push(id);
            }
            changes.finish(tx)?;
            Ok(woken)
        })
    }
}

/// Adds the part of `op` that can run now to `ready`. Messages that are
/// elsewhere or still waiting for a UID continue in ops of their own.
fn hand_out(
    tx: &Transaction,
    account_id: i64,
    op: &OpRow,
    ready: &mut Vec<PendingOp>,
) -> Result<()> {
    let mut by_folder: BTreeMap<i64, Vec<(i64, u32)>> = BTreeMap::new();
    let mut waiting = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT m.id, m.srv_folder_id, m.uid,
                    o.issued = 0 AND EXISTS (
                        SELECT 1 FROM op_messages om2 JOIN ops o2 ON o2.id = om2.op_id
                        WHERE om2.message_id = m.id AND o2.id <> o.id AND o2.issued = 1
                          AND o2.kind IN ('move', o.kind))
             FROM ops o CROSS JOIN op_messages om ON om.op_id = o.id CROSS JOIN messages m ON m.id = om.message_id
             WHERE o.id = ?1 ORDER BY m.uid",
        )?;
        let mut rows = stmt.query([op.id])?;
        while let Some(r) = rows.next()? {
            let id = r.get(0)?;
            match r.get::<_, Option<u32>>(2)? {
                Some(uid) if !r.get::<_, bool>(3)? => {
                    by_folder.entry(r.get(1)?).or_default().push((id, uid))
                }
                _ => waiting.push(id),
            }
        }
    }
    if by_folder.is_empty() {
        return Ok(());
    }
    if !waiting.is_empty() {
        split(tx, op.id, &waiting)?;
    }
    let path = |id: i64| -> Result<String> {
        Ok(tx
            .prepare_cached("SELECT path FROM folders WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?)
    };
    for (i, (folder, messages)) in by_folder.into_iter().enumerate() {
        let id = if i == 0 {
            op.id
        } else {
            split(tx, op.id, &messages.iter().map(|m| m.0).collect::<Vec<_>>())?
        };
        tx.prepare_cached("UPDATE ops SET issued = 1 WHERE id = ?1 AND issued = 0")?
            .execute([id])?;
        let kind = match op.to {
            Some(to) => OpKind::Move {
                from: path(folder)?,
                to: path(to)?,
                messages,
            },
            None => OpKind::SetFlags {
                folder: path(folder)?,
                uids: messages.into_iter().map(|m| m.1).collect(),
                seen: op.seen,
                flagged: op.flagged,
            },
        };
        ready.push(PendingOp {
            id,
            account_id,
            attempts: op.attempts,
            kind,
        });
    }
    Ok(())
}

pub(super) fn role_folder(
    tx: &Transaction,
    account_id: i64,
    role: FolderRole,
) -> Result<Option<i64>> {
    Ok(tx
        .prepare_cached(
            "SELECT id FROM folders WHERE account_id = ?1 AND role = ?2 ORDER BY id LIMIT 1",
        )?
        .query_row(params![account_id, super::role_name(role)], |r| r.get(0))
        .optional()?)
}

fn required_folder(tx: &Transaction, account_id: i64, role: FolderRole) -> Result<i64> {
    role_folder(tx, account_id, role)?.ok_or_else(|| {
        let name = match role {
            FolderRole::Archive => "an archive",
            FolderRole::Trash => "a trash",
            FolderRole::Spam => "a spam",
            _ => "an inbox",
        };
        Error::Invalid(format!("This account does not have {name} folder"))
    })
}

pub(super) fn act(
    tx: &Transaction,
    thread: i64,
    account: i64,
    action: &ThreadAction,
    changes: &mut Changes,
) -> Result<()> {
    let entries = threads::entries(tx, thread)?;
    let target = match action {
        ThreadAction::Read => {
            return entries
                .iter()
                .try_for_each(|e| set_flags(tx, &e.0, Some(true), None, changes));
        }
        ThreadAction::Unstar => {
            return entries
                .iter()
                .try_for_each(|e| set_flags(tx, &e.0, None, Some(false), changes));
        }
        ThreadAction::Unread => {
            return in_view(&entries)
                .iter()
                .try_for_each(|e| set_flags(tx, &e.0, Some(false), None, changes));
        }
        ThreadAction::Star => {
            return in_view(&entries)
                .iter()
                .try_for_each(|e| set_flags(tx, &e.0, None, Some(true), changes));
        }
        ThreadAction::Snooze { until } if *until <= 0 => {
            return Err(Error::Invalid("Choose a time to snooze until".into()));
        }
        ThreadAction::Snooze { until } => return set_snooze(tx, thread, Some(*until), changes),
        ThreadAction::Unsnooze => return set_snooze(tx, thread, None, changes),
        ThreadAction::Restore => {
            for entry in &entries {
                if let Some(from) = entry.main().moved_from {
                    take_back(tx, entry, entry.main(), from, changes)?;
                }
            }
            return forget_origins(tx, thread);
        }
        ThreadAction::Archive => (
            required_folder(tx, account, FolderRole::Archive)?,
            FolderRole::Archive,
        ),
        ThreadAction::Trash => (
            required_folder(tx, account, FolderRole::Trash)?,
            FolderRole::Trash,
        ),
        ThreadAction::Spam => (
            required_folder(tx, account, FolderRole::Spam)?,
            FolderRole::Spam,
        ),
        ThreadAction::Inbox => (
            required_folder(tx, account, FolderRole::Inbox)?,
            FolderRole::Inbox,
        ),
        ThreadAction::Move { folder_id } => {
            let (owner, role): (i64, String) = tx
                .prepare_cached("SELECT account_id, role FROM folders WHERE id = ?1")?
                .query_row([folder_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or(Error::NotFound("Folder"))?;
            if owner != account {
                return Err(Error::Invalid(
                    "Mail cannot be moved to a folder of another account".into(),
                ));
            }
            let role = super::role_from(&role);
            if role == FolderRole::Drafts {
                return Err(Error::Invalid(
                    "Mail cannot be moved to the drafts folder".into(),
                ));
            }
            (*folder_id, role)
        }
    };
    set_snooze(tx, thread, None, changes)?;
    // Only the last move can be undone, so what others left goes first.
    forget_origins(tx, thread)?;
    move_entries(tx, account, &entries, target, changes)
}

fn forget_origins(tx: &Transaction, thread: i64) -> Result<()> {
    tx.prepare_cached(
        "UPDATE messages SET moved_from = NULL
         WHERE moved_from IS NOT NULL AND content_id IN (SELECT id FROM contents WHERE thread_id = ?1)",
    )?
    .execute([thread])?;
    Ok(())
}

/// The messages Star and Unread apply to: what arrived in the inbox, else
/// other received mail, else whatever there is.
fn in_view(entries: &[Entry]) -> Vec<&Entry> {
    let pick =
        |test: &dyn Fn(&Entry) -> bool| entries.iter().filter(|e| test(e)).collect::<Vec<_>>();
    let inbox = pick(&|e| e.has(FolderRole::Inbox));
    if !inbox.is_empty() {
        return inbox;
    }
    let received = pick(&|e| e.is_live() && !is_own(e));
    if !received.is_empty() {
        return received;
    }
    let live = pick(&Entry::is_live);
    if live.is_empty() {
        entries.iter().collect()
    } else {
        live
    }
}

/// Written by the user, going by the folder it is in.
fn is_own(entry: &Entry) -> bool {
    matches!(entry.main().role, FolderRole::Sent | FolderRole::Drafts)
}

fn move_entries(
    tx: &Transaction,
    account: i64,
    entries: &[Entry],
    (target, role): (i64, FolderRole),
    changes: &mut Changes,
) -> Result<()> {
    use FolderRole::*;
    let outside: Vec<&Entry> = entries
        .iter()
        .filter(|e| !e.0.iter().any(|c| c.folder_id == target))
        .collect();
    // Tries each group of roles in turn; the first with any mail is it.
    let first = |groups: &[&[FolderRole]]| -> Vec<&Entry> {
        let of = |roles: &&[FolderRole]| {
            let hit = |e: &&Entry| roles.contains(&e.main().role);
            outside.iter().copied().filter(hit).collect::<Vec<_>>()
        };
        groups
            .iter()
            .map(of)
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    };
    match role {
        // Every copy goes, or Gmail would keep it under its other labels.
        Trash => {
            for entry in entries {
                for row in rows(tx, entry)? {
                    move_row(tx, entry, &row, target, changes)?;
                }
            }
        }
        Spam => {
            for entry in first(&[&[Inbox, Other, Archive], &[Trash]]) {
                for row in rows(tx, entry)?
                    .iter()
                    .filter(|r| !matches!(r.role, Sent | Drafts))
                {
                    move_row(tx, entry, row, target, changes)?;
                }
            }
        }
        Archive => {
            // Mail that is in All Mail as well only has to leave the inbox.
            let in_inbox: Vec<&Entry> = entries.iter().filter(|e| e.has(Inbox)).collect();
            for entry in &in_inbox {
                for row in rows(tx, entry)?.iter().filter(|r| r.role == Inbox) {
                    move_row(tx, entry, row, target, changes)?;
                }
            }
            if in_inbox.is_empty() {
                for entry in first(&[&[Other], &[Spam, Trash]]) {
                    let to = own_folder(tx, account, entry)?.unwrap_or(target);
                    take_back(tx, entry, entry.main(), to, changes)?;
                }
            }
        }
        Inbox => {
            for entry in first(&[&[Archive, Other], &[Spam, Trash]]) {
                // On Gmail the All Mail copy can go to the inbox without
                // losing a label; a labelled copy could not.
                let copy = entry
                    .0
                    .iter()
                    .find(|c| c.role == Archive)
                    .unwrap_or(entry.main());
                let to = own_folder(tx, account, entry)?.unwrap_or(target);
                take_back(tx, entry, copy, to, changes)?;
            }
        }
        Sent | Drafts | Other => {
            for entry in first(&[&[Inbox, Other, Archive], &[Spam, Trash], &[Sent, Drafts]]) {
                if entry.is_live() {
                    let from = entry.main().role;
                    for row in rows(tx, entry)?.iter().filter(|r| r.role == from) {
                        move_row(tx, entry, row, target, changes)?;
                    }
                } else {
                    take_back(tx, entry, entry.main(), target, changes)?;
                }
            }
        }
    }
    Ok(())
}

/// Any copy of a message, including hidden ones. Not those whose move has been
/// handed to the server already: it has to run its course, and then they go.
struct AnyRow {
    id: i64,
    folder_id: i64,
    role: FolderRole,
    srv_folder_id: i64,
}

fn rows(tx: &Transaction, entry: &Entry) -> Result<Vec<AnyRow>> {
    Ok(tx
        .prepare_cached(
            "SELECT m.id, m.folder_id, f.role, m.srv_folder_id
             FROM messages m CROSS JOIN folders f ON f.id = m.folder_id
             WHERE m.content_id = ?1
               AND NOT (m.hidden AND EXISTS (SELECT 1 FROM op_messages om JOIN ops o ON o.id = om.op_id
                                             WHERE om.message_id = m.id AND o.kind = 'move' AND o.issued = 1))
             ORDER BY m.id",
        )?
        .query_map([entry.main().content_id], |r| {
            Ok(AnyRow {
                id: r.get(0)?,
                folder_id: r.get(1)?,
                role: super::role_from(r.get_ref(2)?.as_str()?),
                srv_folder_id: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn move_row(
    tx: &Transaction,
    entry: &Entry,
    row: &AnyRow,
    to: i64,
    changes: &mut Changes,
) -> Result<()> {
    if row.folder_id != to {
        // Which copy survives in the target is open, so all know the origin.
        tx.prepare_cached("UPDATE messages SET folder_id = ?2, moved_from = ?3 WHERE id = ?1")?
            .execute(params![row.id, to, entry.main().folder_id])?;
        changes.moved.insert(row.id);
    }
    Ok(())
}

/// Moves a message out of the folder of `copy`. Copies that only just moved
/// there first return to where the server still has them; often that is all
/// it takes. Without this, taking back a deletion on Gmail would leave the
/// All Mail copy on its way to the trash, which deletes the message.
pub(super) fn take_back(
    tx: &Transaction,
    entry: &Entry,
    copy: &Copy,
    to: i64,
    changes: &mut Changes,
) -> Result<()> {
    let mut rows = rows(tx, entry)?;
    let left = copy.folder_id;
    for row in rows
        .iter_mut()
        .filter(|r| r.folder_id == left && r.srv_folder_id != left)
    {
        let back = AnyRow { ..*row };
        move_row(tx, entry, &back, row.srv_folder_id, changes)?;
        threads::show(tx, row.id)?;
        row.folder_id = row.srv_folder_id;
        row.role = tx
            .prepare_cached("SELECT role FROM folders WHERE id = ?1")?
            .query_row([row.folder_id], |r| {
                Ok(super::role_from(r.get_ref(0)?.as_str()?))
            })?;
    }
    let settled = rows.iter().any(|r| r.folder_id == left);
    let arrived = rows.iter().any(|r| r.folder_id == to);
    for row in &rows {
        let stayed = if settled {
            row.folder_id == left
        } else {
            row.id == copy.id
        };
        if (stayed && !arrived) || row.role == FolderRole::Inbox {
            move_row(tx, entry, row, to, changes)?;
        }
    }
    Ok(())
}

/// Mail the user wrote returns from trash or spam to Sent or Drafts.
fn own_folder(tx: &Transaction, account: i64, entry: &Entry) -> Result<Option<i64>> {
    if entry.is_live() {
        return Ok(None);
    }
    let Some(from) = entry.main().moved_from else {
        return if entry.main().outgoing {
            role_folder(tx, account, FolderRole::Sent)
        } else {
            Ok(None)
        };
    };
    Ok(tx
        .prepare_cached("SELECT id FROM folders WHERE id = ?1 AND role IN ('sent', 'drafts')")?
        .query_row([from], |r| r.get(0))
        .optional()?)
}

/// All copies change together: they are one message to the user.
pub(super) fn set_flags(
    tx: &Transaction,
    copies: &[Copy],
    seen: Option<bool>,
    flagged: Option<bool>,
    changes: &mut Changes,
) -> Result<()> {
    for copy in copies {
        if seen.is_none_or(|s| s == copy.seen) && flagged.is_none_or(|f| f == copy.flagged) {
            continue;
        }
        tx.prepare_cached("UPDATE messages SET seen = coalesce(?2, seen), flagged = coalesce(?3, flagged) WHERE id = ?1")?
            .execute(params![copy.id, seen, flagged])?;
        changes.flagged.insert(copy.id);
    }
    Ok(())
}

pub(super) fn set_snooze(
    tx: &Transaction,
    thread: i64,
    until: Option<i64>,
    changes: &mut Changes,
) -> Result<()> {
    let changed = tx
        .prepare_cached(
            "UPDATE threads SET snoozed_until = ?2 WHERE id = ?1 AND snoozed_until IS NOT ?2",
        )?
        .execute(params![thread, until])?;
    if changed > 0 {
        changes.threads.insert(thread);
    }
    Ok(())
}
