//! What the sync engine writes: messages, flags and removals.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};

use super::threads::{self, Changes};
use super::{Flags, ParsedMessage, Store, contacts, copies, now, role_from, text, to_json};
use crate::models::*;
use crate::{Error, Result};

/// Longer reference lists are cut in the middle.
const MAX_REFS: usize = 200;
/// Text beyond this is stored but not searchable.
const MAX_INDEXED: usize = 512 * 1024;
/// How long a moved message may wait for its UID while its folder syncs.
const LOST_MOVE: i64 = 86_400;

/// The parts of a message that take time, done before the lock is taken.
struct Prepared<'a> {
    parsed: &'a ParsedMessage,
    message_id: String,
    refs: Vec<&'a str>,
    hash: String,
    snippet: String,
    files: Vec<String>,
}

fn prepare(parsed: &ParsedMessage) -> Result<Prepared<'_>> {
    let files: Vec<String> = parsed
        .attachments
        .iter()
        .map(|a| hex(&Sha256::digest(&a.data)))
        .collect();
    let mut hasher = Sha256::new();
    let mut feed = |part: &str| {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    };
    feed(&to_json(&(
        &parsed.from,
        &parsed.to,
        &parsed.cc,
        &parsed.reply_to,
        parsed.date,
    ))?);
    feed(&to_json(&(
        &parsed.in_reply_to,
        &parsed.references,
        &parsed.unsubscribe,
    ))?);
    feed(&parsed.subject);
    feed(&parsed.text);
    feed(parsed.html.as_deref().unwrap_or("\0"));
    for (attachment, file) in parsed.attachments.iter().zip(&files) {
        feed(&attachment.filename);
        feed(attachment.content_id.as_deref().unwrap_or("\0"));
        feed(file);
    }
    let hash = hex(&hasher.finalize());

    let message_id = match bare_id(&parsed.message_id) {
        // The app's first name. Stored mail has it, so it cannot change.
        "" => format!("{hash}@missovo.invalid"),
        id => id.to_owned(),
    };
    let mut refs: Vec<&str> = Vec::new();
    for id in parsed.references.iter().chain(&parsed.in_reply_to) {
        let id = bare_id(id);
        if !id.is_empty() && id != message_id && !refs.contains(&id) {
            refs.push(id);
        }
    }
    if refs.len() > MAX_REFS {
        // The root and the most recent ancestors link best.
        refs.drain(1..=refs.len() - MAX_REFS);
    }
    Ok(Prepared {
        parsed,
        message_id,
        refs,
        hash,
        snippet: text::snippet(&parsed.text),
        files,
    })
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn bare_id(id: &str) -> &str {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
}

/// A date in the future would keep a message on top for ever. The sender
/// chooses it, so it counts only up to now.
fn arrival(date: i64) -> i64 {
    date.min(now())
}

pub(super) struct Target {
    id: i64,
    pub account_id: i64,
    role: FolderRole,
    uid_next: u32,
    email: String,
}

pub(super) fn target(c: &Connection, folder_id: i64) -> Result<Target> {
    c.prepare_cached(
        "SELECT f.id, f.account_id, f.role, f.uid_next, a.email
         FROM folders f JOIN accounts a ON a.id = f.account_id WHERE f.id = ?1",
    )?
    .query_row([folder_id], |r| {
        Ok(Target {
            id: r.get(0)?,
            account_id: r.get(1)?,
            role: role_from(r.get_ref(2)?.as_str()?),
            uid_next: r.get(3)?,
            email: r.get(4)?,
        })
    })
    .optional()?
    .ok_or(Error::NotFound("Folder"))
}

impl Store {
    /// UIDs known locally with the flags last seen on the server.
    pub fn uids(&self, folder_id: i64) -> Result<Vec<(u32, Flags)>> {
        self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT uid, srv_seen, srv_flagged FROM messages
                 WHERE srv_folder_id = ?1 AND uid IS NOT NULL ORDER BY uid",
            )?
            .query_map([folder_id], |r| {
                Ok((
                    r.get(0)?,
                    Flags {
                        seen: r.get(1)?,
                        flagged: r.get(2)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Stores and threads a batch in one transaction. A row already moved here
    /// locally (same Message-ID, no UID yet) is adopted instead of duplicated.
    /// Returns the ids of messages that are new to the store.
    pub fn insert_messages(
        &self,
        folder_id: i64,
        batch: &[(u32, Flags, ParsedMessage)],
    ) -> Result<Vec<i64>> {
        let prepared = batch
            .iter()
            .map(|(_, _, parsed)| prepare(parsed))
            .collect::<Result<Vec<_>>>()?;
        self.write(|tx| {
            let folder = target(tx, folder_id)?;
            if folder.role == FolderRole::Drafts {
                // Those become drafts, see `receive_draft`.
                return Err(Error::Invalid("Drafts are not stored as mail".into()));
            }
            let mut changes = Changes::default();
            let mut new = Vec::new();
            for ((uid, flags, _), message) in batch.iter().zip(&prepared) {
                new.extend(self.insert_one(tx, &folder, *uid, *flags, message, &mut changes)?);
            }
            changes.finish(tx)?;
            Ok(new)
        })
    }

    fn insert_one(
        &self,
        tx: &Transaction,
        folder: &Target,
        uid: u32,
        flags: Flags,
        message: &Prepared,
        changes: &mut Changes,
    ) -> Result<Option<i64>> {
        let known: Option<i64> = tx
            .prepare_cached("SELECT id FROM messages WHERE srv_folder_id = ?1 AND uid = ?2")?
            .query_row(params![folder.id, uid], |r| r.get(0))
            .optional()?;
        if let Some(id) = known {
            server_flags(tx, id, flags, changes)?;
            return Ok(None);
        }
        let parsed = message.parsed;
        let from = parsed.from.clone().unwrap_or(Address {
            name: String::new(),
            email: String::new(),
        });

        // Moved here earlier; the server had not told the UID.
        let waiting: Option<i64> = tx
            .prepare_cached(
                "SELECT m.id FROM messages m CROSS JOIN contents c ON c.id = m.content_id
                 WHERE m.srv_folder_id = ?1 AND m.uid IS NULL AND c.message_id = ?2 AND c.hash = ?3
                 ORDER BY m.id LIMIT 1",
            )?
            .query_row(params![folder.id, message.message_id, message.hash], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(id) = waiting {
            tx.prepare_cached("UPDATE messages SET uid = ?2, moved_at = NULL WHERE id = ?1")?
                .execute(params![id, uid])?;
            changes.moved.insert(id);
            server_flags(tx, id, flags, changes)?;
            return Ok(None);
        }

        let outgoing =
            folder.role == FolderRole::Sent || from.email.eq_ignore_ascii_case(&folder.email);
        let (thread, was_known) = threads::assign(
            tx,
            folder.account_id,
            &message.message_id,
            &message.refs,
            changes,
        )?;
        let unwanted = matches!(folder.role, FolderRole::Spam | FolderRole::Trash);
        // Another message with the id of a known one, not a copy of it.
        let differs: bool = was_known
            && tx
                .prepare_cached(
                    "SELECT coalesce(max(hash = ?3) = 0, 0) FROM contents WHERE account_id = ?1 AND message_id = ?2",
                )?
                .query_row(params![folder.account_id, message.message_id, message.hash], |r| r.get(0))?;
        tx.prepare_cached(
            "UPDATE refs SET present = 1 WHERE account_id = ?1 AND message_id = ?2 AND present = 0",
        )?
        .execute(params![folder.account_id, message.message_id])?;
        if !was_known && !unwanted {
            contacts::learn(tx, folder.account_id, &folder.email, parsed, outgoing)?;
        }
        if (!was_known || differs) && !unwanted {
            // Backfilled mail is older than the thread and below UIDNEXT.
            let recent = folder.uid_next > 0 && uid >= folder.uid_next;
            tx.prepare_cached(
                "UPDATE threads SET summary_stale = 1,
                        snoozed_until = CASE WHEN ?4 THEN snoozed_until END
                 WHERE id = ?1 AND (date < ?2 OR (?3 AND message_count > 0))",
            )?
            .execute(params![thread, arrival(parsed.date), recent, outgoing])?;
        }

        let content = self.store_content(tx, folder, thread, &from, outgoing, message)?;
        let seen_here: bool = tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE content_id = ?1 AND folder_id = ?2)",
            )?
            .query_row([content, folder.id], |r| r.get(0))?;
        tx.prepare_cached(
            "INSERT INTO messages (content_id, folder_id, seen, flagged, srv_folder_id, uid, srv_seen, srv_flagged)
             VALUES (?1, ?2, ?3, ?4, ?2, ?5, ?3, ?4)",
        )?
        .execute(params![content, folder.id, flags.seen, flags.flagged, uid])?;
        let id = tx.last_insert_rowid();
        if was_known {
            changes.moved.insert(id);
        }
        changes.threads.insert(thread);
        let replaced = take_over(tx, id, content, folder.id, changes)?;
        // Our own move, or a second copy in the same folder, is not new mail.
        Ok((!seen_here && !replaced).then_some(id))
    }

    fn store_content(
        &self,
        tx: &Transaction,
        folder: &Target,
        thread: i64,
        from: &Address,
        outgoing: bool,
        message: &Prepared,
    ) -> Result<i64> {
        let parsed = message.parsed;
        let shared: Option<i64> = tx
            .prepare_cached(
                "SELECT id FROM contents WHERE account_id = ?1 AND message_id = ?2 AND hash = ?3",
            )?
            .query_row(
                params![folder.account_id, message.message_id, message.hash],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = shared {
            if outgoing {
                tx.prepare_cached(
                    "UPDATE contents SET outgoing = 1 WHERE id = ?1 AND outgoing = 0",
                )?
                .execute([id])?;
            }
            tx.prepare_cached("UPDATE contents SET bulk = ?2 WHERE id = ?1 AND bulk IS NULL")?
                .execute(params![id, parsed.bulk])?;
            return Ok(id);
        }
        tx.prepare_cached(
            "INSERT INTO contents (account_id, thread_id, message_id, hash, from_name, from_email, subject, date,
                    snippet, outgoing, has_attachments, remote_images, recipients, cc, reply_to, refs, unsubscribe, bulk)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?
        .execute(params![
            folder.account_id,
            thread,
            message.message_id,
            message.hash,
            from.name,
            from.email,
            parsed.subject,
            arrival(parsed.date),
            message.snippet,
            outgoing,
            parsed.attachments.iter().any(|a| !a.inline),
            parsed.remote_images,
            to_json(&parsed.to)?,
            to_json(&parsed.cc)?,
            to_json(&parsed.reply_to)?,
            to_json(&message.refs)?,
            parsed.unsubscribe,
            parsed.bulk
        ])?;
        let id = tx.last_insert_rowid();
        tx.prepare_cached("INSERT INTO bodies (content_id, text, html) VALUES (?1, ?2, ?3)")?
            .execute(params![id, parsed.text, parsed.html])?;

        let mut names = Vec::new();
        for (attachment, hash) in parsed.attachments.iter().zip(&message.files) {
            self.write_blob(tx, hash, &attachment.data)?;
            let cid = attachment
                .content_id
                .as_deref()
                .map(bare_id)
                .filter(|c| !c.is_empty());
            tx.prepare_cached(
                "INSERT INTO attachments (content_id, filename, mime_type, size, inline, cid, hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                id,
                attachment.filename,
                attachment.mime_type,
                attachment.data.len() as i64,
                attachment.inline,
                cid,
                hash
            ])?;
            names.push(attachment.filename.as_str());
        }

        let people = |list: &mut dyn Iterator<Item = &Address>| {
            list.map(|a| format!("{} {}", a.name, a.email))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let end = parsed.text.floor_char_boundary(MAX_INDEXED);
        tx.prepare_cached("INSERT INTO fts (rowid, subject, sender, recipients, body, files) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![
                id,
                parsed.subject,
                people(&mut std::iter::once(from)),
                people(&mut parsed.to.iter().chain(&parsed.cc)),
                &parsed.text[..end],
                names.join("\n")
            ])?;
        Ok(id)
    }

    /// UIDs in this folder below `below` of mail that was stored before its
    /// headers were looked at for `ParsedMessage::bulk`, highest first.
    pub fn unknown_bulk(&self, folder_id: i64, below: Option<u32>, limit: u32) -> Result<Vec<u32>> {
        self.read(|c| {
            // Once everything is known, which is soon, this costs nothing.
            let any = c
                .prepare_cached("SELECT 1 FROM contents WHERE bulk IS NULL LIMIT 1")?
                .exists([])?;
            if !any {
                return Ok(Vec::new());
            }
            Ok(c.prepare_cached(
                "SELECT m.uid FROM messages m CROSS JOIN contents c ON c.id = m.content_id
                 WHERE m.srv_folder_id = ?1 AND m.uid < ?2 AND c.bulk IS NULL ORDER BY m.uid DESC LIMIT ?3",
            )?
            .query_map(
                params![folder_id, below.map_or(i64::MAX, i64::from), limit],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// What the headers of such mail say. Never changes what is known already.
    pub fn set_bulk(&self, folder_id: i64, found: &[(u32, bool)]) -> Result<()> {
        if found.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut update = tx.prepare_cached(
                "UPDATE contents SET bulk = ?3 WHERE bulk IS NULL
                 AND id = (SELECT content_id FROM messages WHERE srv_folder_id = ?1 AND uid = ?2)",
            )?;
            for (uid, bulk) in found {
                update.execute(params![folder_id, uid, bulk])?;
            }
            Ok(())
        })
    }

    /// Server flags win, except where a queued op still covers the message.
    pub fn sync_flags(&self, folder_id: i64, flags: &[(u32, Flags)]) -> Result<bool> {
        // Most syncs change nothing, so look before taking the write lock.
        let known: HashMap<u32, Flags> = self.uids(folder_id)?.into_iter().collect();
        let differ: Vec<_> = flags
            .iter()
            .filter(|(uid, f)| known.get(uid).is_some_and(|k| k != f))
            .collect();
        if differ.is_empty() {
            return Ok(false);
        }
        self.write(|tx| {
            let mut changes = Changes::default();
            let mut changed = false;
            for (uid, flags) in differ {
                let id: Option<i64> = tx
                    .prepare_cached(
                        "SELECT id FROM messages WHERE srv_folder_id = ?1 AND uid = ?2",
                    )?
                    .query_row(params![folder_id, uid], |r| r.get(0))
                    .optional()?;
                if let Some(id) = id {
                    changed |= server_flags(tx, id, *flags, &mut changes)?;
                }
            }
            changes.finish(tx)?;
            Ok(changed)
        })
    }

    pub fn remove_uids(&self, folder_id: i64, uids: &[u32]) -> Result<()> {
        if uids.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut gone = Vec::new();
            let mut changes = Changes::default();
            for uid in uids {
                let row: Option<(i64, Option<i64>)> = tx
                    .prepare_cached(
                        "SELECT m.id, (SELECT o.id FROM op_messages om JOIN ops o ON o.id = om.op_id
                                       WHERE om.message_id = m.id AND o.issued = 1 AND o.kind = 'move')
                         FROM messages m WHERE m.srv_folder_id = ?1 AND m.uid = ?2",
                    )?
                    .query_row(params![folder_id, uid], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                match row {
                    // Our own move went through although its reply was lost.
                    Some((id, Some(op))) => {
                        super::ops::mark_moved(tx, op, id, None)?;
                        changes.moved.insert(id);
                    }
                    Some((id, None)) => gone.push(id),
                    None => {}
                }
            }
            changes.finish(tx)?;
            threads::delete_messages(tx, &gone)
        })?;
        self.purge()
    }

    /// UIDVALIDITY changed: forget the folder's messages and state.
    pub fn reset_folder(&self, folder_id: i64) -> Result<()> {
        self.folder_state(folder_id)?;
        self.clear_folder(folder_id)?;
        self.write(|tx| copies::forget_uids(tx, folder_id))?;
        self.set_folder_state(folder_id, &super::FolderState::default())?;
        self.purge()
    }

    /// After a sync of the folder, gives up on messages that were moved there
    /// long ago and never turned up: another client has deleted them.
    pub(super) fn drop_lost_moves(&self, folder_id: i64) -> Result<()> {
        let lost: Vec<i64> = self.read(|c| {
            Ok(c.prepare_cached("SELECT id FROM messages WHERE srv_folder_id = ?1 AND uid IS NULL AND moved_at < ?2")?
                .query_map([folder_id, now() - LOST_MOVE], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })?;
        if lost.is_empty() {
            return Ok(());
        }
        self.write(|tx| threads::delete_messages(tx, &lost))?;
        self.purge()
    }
}

/// A message turns up where an unconfirmed move of ours was taking it: the
/// move went through and only its answer is missing. The new row carries on
/// with whatever the user has done since; the old one stays hidden until its
/// op is finished.
fn take_over(
    tx: &Transaction,
    new: i64,
    content: i64,
    folder: i64,
    changes: &mut Changes,
) -> Result<bool> {
    let old: Option<i64> = tx
        .prepare_cached(
            "SELECT m.id FROM messages m
             CROSS JOIN op_messages om ON om.message_id = m.id
             CROSS JOIN ops o ON o.id = om.op_id
             WHERE m.content_id = ?1 AND m.id <> ?2 AND m.hidden = 0
               AND o.kind = 'move' AND o.issued = 1 AND o.to_folder = ?3 ORDER BY m.id LIMIT 1",
        )?
        .query_row([content, new, folder], |r| r.get(0))
        .optional()?;
    let Some(old) = old else { return Ok(false) };
    tx.prepare_cached(
        "UPDATE messages SET folder_id = o.folder_id, moved_from = o.moved_from,
                seen = CASE WHEN o.seen <> o.srv_seen THEN o.seen ELSE messages.seen END,
                flagged = CASE WHEN o.flagged <> o.srv_flagged THEN o.flagged ELSE messages.flagged END
         FROM messages o WHERE messages.id = ?1 AND o.id = ?2",
    )?
    .execute([new, old])?;
    tx.prepare_cached(
        "UPDATE messages SET folder_id = ?2, seen = srv_seen, flagged = srv_flagged, hidden = 1, twin = ?3 WHERE id = ?1",
    )?
    .execute([old, folder, new])?;
    changes.moved.extend([old, new]);
    Ok(true)
}

/// Records what the server says and shows it, unless a queued op is about to
/// change that very flag. Returns whether anything visible changed.
fn server_flags(tx: &Transaction, id: i64, flags: Flags, changes: &mut Changes) -> Result<bool> {
    let (seen_queued, flagged_queued): (bool, bool) = tx
        .prepare_cached(
            "SELECT coalesce(max(o.seen IS NOT NULL), 0), coalesce(max(o.flagged IS NOT NULL), 0)
             FROM op_messages om JOIN ops o ON o.id = om.op_id WHERE om.message_id = ?1",
        )?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let old: Flags = tx
        .prepare_cached("SELECT seen, flagged FROM messages WHERE id = ?1")?
        .query_row([id], |r| {
            Ok(Flags {
                seen: r.get(0)?,
                flagged: r.get(1)?,
            })
        })?;
    let shown = Flags {
        seen: if seen_queued { old.seen } else { flags.seen },
        flagged: if flagged_queued {
            old.flagged
        } else {
            flags.flagged
        },
    };
    tx.prepare_cached("UPDATE messages SET srv_seen = ?2, srv_flagged = ?3, seen = ?4, flagged = ?5 WHERE id = ?1")?
        .execute(params![id, flags.seen, flags.flagged, shown.seen, shown.flagged])?;
    changes.flagged.insert(id);
    Ok(shown != old)
}
