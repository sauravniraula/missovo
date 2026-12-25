//! Drafts and their copies in the Drafts folder of the server.
//!
//! Every copy known here is a row of `draft_copies`, written before an upload
//! starts, so whatever turns up in the folder after a crash can be told from
//! what others have put there. Deleting a draft leaves its rows behind without
//! a draft; that is the list of copies still to be removed from the server.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Row, Transaction, params};
use sha2::{Digest, Sha256};

use super::sync::{bare_id, hex, target};
use super::{ParsedDraft, Store, drafts, files, now, storage, to_json};
use crate::models::*;
use crate::{Error, Result};

/// Drafts beyond this many per account are left on the server.
const MAX_DRAFTS: i64 = 200;
/// An upload whose answer was lost may still turn up for this long.
const LATE: i64 = 86_400;
/// No upload is ever put off for longer, so a later time is from a clock that was wrong.
const FAR: i64 = 7_200;

/// A draft to upload, as it is now.
#[derive(Debug, Clone)]
pub struct DraftUpload {
    pub draft: Draft,
    pub key: String,
    /// Message-ID of the message it answers, whether or not that is here.
    pub reply_message: Option<String>,
    /// The message as it was downloaded, while the draft is formatted.
    pub original: Option<PathBuf>,
}

/// What became of a message in the Drafts folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// The drafts shown to the user changed.
    Changed,
    /// It was only noted where the copy is.
    Noted,
    /// Its draft is waiting to be sent, so it was not looked at. Ask again later.
    Busy,
    /// There are too many drafts already.
    Full,
}

/// A copy that has to be removed from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleCopy {
    pub id: i64,
    pub uid: u32,
    pub message_id: String,
}

struct Copy {
    id: i64,
    draft: Option<i64>,
    uid: Option<u32>,
    version: Option<i64>,
    confirmed: bool,
}

fn copy_row(r: &Row) -> rusqlite::Result<Copy> {
    Ok(Copy {
        id: r.get("id")?,
        draft: r.get("draft_id")?,
        uid: r.get("uid")?,
        version: r.get("version")?,
        confirmed: r.get("confirmed")?,
    })
}

/// Drafts of account ?1 that may be uploaded once their time has come.
const TO_UPLOAD: &str = "
    FROM drafts d WHERE d.account_id = ?1 AND d.upload_at IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.draft_id = d.id)
      AND (d.recipients <> '[]' OR d.cc <> '[]' OR d.bcc <> '[]' OR d.attachments <> '[]'
           OR trim(d.subject, char(9, 10, 13, 32)) <> '' OR trim(d.body, char(9, 10, 13, 32)) <> '')";

fn wait(tries: i64) -> i64 {
    5 * 4i64.pow(tries.clamp(0, 5) as u32).min(720)
}

/// Uploads it again unless it is waiting for that already.
fn upload_again(tx: &Transaction, draft: i64) -> Result<()> {
    tx.prepare_cached(
        "UPDATE drafts SET upload_at = 0, upload_tries = 0 WHERE id = ?1 AND upload_at IS NULL",
    )?
    .execute([draft])?;
    Ok(())
}

fn delete_copy(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM draft_copies WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

/// The UIDs of this folder mean nothing any more. Its copies are recognised
/// by their Message-ID when they turn up again, there or in another folder.
pub(super) fn forget_uids(tx: &Transaction, folder: i64) -> Result<()> {
    tx.prepare_cached("UPDATE draft_copies SET folder_id = NULL, uid = NULL WHERE folder_id = ?1")?
        .execute([folder])?;
    Ok(())
}

/// Notes where a copy is. When it is an upload that has just been confirmed,
/// the copies it replaces have to go.
fn locate(tx: &Transaction, copy: &Copy, folder: i64, uid: u32) -> Result<()> {
    tx.prepare_cached(
        "UPDATE draft_copies SET folder_id = ?2, uid = ?3, confirmed = 1 WHERE id = ?1",
    )?
    .execute(params![copy.id, folder, uid])?;
    let Some(draft) = copy.draft.filter(|_| !copy.confirmed) else {
        return Ok(());
    };
    let outdated: bool = tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM draft_copies WHERE draft_id = ?1 AND confirmed = 1 AND id > ?2)",
        )?
        .query_row([draft, copy.id], |r| r.get(0))?;
    if outdated {
        tx.prepare_cached("UPDATE draft_copies SET draft_id = NULL WHERE id = ?1")?
            .execute([copy.id])?;
        return Ok(());
    }
    tx.prepare_cached("UPDATE draft_copies SET draft_id = NULL WHERE draft_id = ?1 AND id < ?2")?
        .execute([draft, copy.id])?;
    // Unless it was changed while it was on its way.
    tx.prepare_cached(
        "UPDATE drafts SET upload_at = NULL, upload_tries = 0 WHERE id = ?1 AND updated_at IS ?2",
    )?
    .execute(params![draft, copy.version])?;
    Ok(())
}

impl Store {
    /// Where copies of attached files are kept, each in a folder of its own.
    /// The app deletes what no draft refers to any more.
    pub fn staged_dir(&self) -> PathBuf {
        self.path.with_file_name("staged")
    }

    /// When the next draft has to be uploaded, and when the next copy has to
    /// be removed from the server. Times that have passed are due.
    pub fn draft_work(&self, account: i64, now: i64) -> Result<(Option<i64>, Option<i64>)> {
        self.read(|c| {
            let upload = c
                .prepare_cached(&format!(
                    "SELECT min(CASE WHEN d.upload_at > ?2 + {FAR} THEN 0 ELSE d.upload_at + 1 END) {TO_UPLOAD}"
                ))?
                .query_row([account, now], |r| r.get(0))?;
            let remove = c
                .prepare_cached(
                    "SELECT min(coalesce(retry_at, 0)) FROM draft_copies
                     WHERE account_id = ?1 AND draft_id IS NULL AND uid IS NOT NULL",
                )?
                .query_row([account], |r| r.get(0))?;
            Ok((upload, remove))
        })
    }

    // From the server

    /// How many more drafts may be taken in from the server.
    pub fn draft_room(&self, account: i64) -> Result<i64> {
        self.read(|c| {
            let count: i64 = c
                .prepare_cached("SELECT count(*) FROM drafts WHERE account_id = ?1")?
                .query_row([account], |r| r.get(0))?;
            Ok((MAX_DRAFTS - count).max(0))
        })
    }

    /// UIDs in this folder that are accounted for.
    pub fn draft_uids(&self, folder: i64) -> Result<Vec<u32>> {
        self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT uid FROM draft_copies WHERE folder_id = ?1 AND uid IS NOT NULL ORDER BY uid",
            )?
            .query_map([folder], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Recognises a copy by its header alone. False when it has to be downloaded.
    pub fn recognise_draft(
        &self,
        folder: i64,
        uid: u32,
        message_id: &str,
        size: u64,
    ) -> Result<bool> {
        self.write(|tx| {
            let account = target(tx, folder)?.account_id;
            // Ids made here are random. Others can stay the same when the text
            // changes, so for those the size has to match as well.
            let copy = tx
                .prepare_cached(
                    "SELECT * FROM draft_copies WHERE account_id = ?1 AND message_id = ?2 AND uid IS NULL
                       AND (version IS NOT NULL OR size = ?3)
                     ORDER BY draft_id IS NULL, id DESC LIMIT 1",
                )?
                .query_row(params![account, bare_id(message_id), size as i64], copy_row)
                .optional()?;
            match copy {
                Some(copy) => locate(tx, &copy, folder, uid).map(|()| true),
                None => Ok(false),
            }
        })
    }

    /// Takes in a message of the Drafts folder. Ask for the newest one first.
    /// `gone` holds the UIDs that are accounted for but no longer there.
    pub fn receive_draft(
        &self,
        folder: i64,
        uid: u32,
        raw: &[u8],
        parsed: &ParsedDraft,
        gone: &[u32],
    ) -> Result<Received> {
        let received = self.write(|tx| {
            let account = target(tx, folder)?.account_id;
            let incoming = Incoming {
                store: self,
                tx,
                account,
                folder,
                uid,
                raw,
                parsed,
            };
            incoming.receive(gone)
        })?;
        self.purge()?;
        Ok(received)
    }

    /// Call when every message in the folder is accounted for or was left
    /// alone on purpose. `live` holds the UIDs that are there, `left` the keys
    /// of drafts with a newer copy that could not be taken in. Returns whether
    /// the drafts shown to the user changed.
    pub fn settle_drafts(&self, folder: i64, live: &[u32], left: &[String]) -> Result<bool> {
        let live: HashSet<u32> = live.iter().copied().collect();
        let changed = self.write(|tx| {
            let account = target(tx, folder)?.account_id;
            let mut changed = false;
            let copies: Vec<Copy> = tx
                .prepare_cached(
                    "SELECT * FROM draft_copies WHERE folder_id = ?2 OR (account_id = ?1 AND uid IS NULL) ORDER BY id",
                )?
                .query_map([account, folder], copy_row)?
                .collect::<rusqlite::Result<_>>()?;
            for copy in copies {
                match copy.uid {
                    Some(uid) if live.contains(&uid) => continue,
                    None if !copy.confirmed => {
                        // Not there now, but it may have been slow.
                        tx.prepare_cached("DELETE FROM draft_copies WHERE id = ?1 AND created_at < ?2")?
                            .execute([copy.id, now() - LATE])?;
                        continue;
                    }
                    _ => {}
                }
                let Some(draft) = copy.draft else {
                    delete_copy(tx, copy.id)?;
                    continue;
                };
                let (owner, key, waiting): (i64, String, bool) = tx
                    .prepare_cached("SELECT account_id, key, upload_at IS NOT NULL FROM drafts WHERE id = ?1")?
                    .query_row([draft], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                if left.contains(&key) {
                    continue;
                }
                delete_copy(tx, copy.id)?;
                let elsewhere: bool = tx
                    .prepare_cached("SELECT EXISTS (SELECT 1 FROM draft_copies WHERE draft_id = ?1 AND confirmed = 1)")?
                    .query_row([draft], |r| r.get(0))?;
                if elsewhere || waiting || owner != account {
                    // Changed here as well, or it lives on somewhere else.
                } else if copy.uid.is_none() || drafts::outbox_state(tx, draft)?.is_some() {
                    // The folder was rebuilt without it, or the user has
                    // approved it for sending: neither means it was deleted.
                    upload_again(tx, draft)?;
                } else {
                    tx.prepare_cached("DELETE FROM drafts WHERE id = ?1")?.execute([draft])?;
                    changed = true;
                }
            }
            Ok(changed)
        })?;
        self.purge()?;
        Ok(changed)
    }

    // To the server

    /// Drafts to upload now, the one that has waited longest first.
    pub fn drafts_to_upload(&self, account: i64, now: i64) -> Result<Vec<i64>> {
        self.read(|c| {
            Ok(c.prepare_cached(&format!(
                "SELECT d.id {TO_UPLOAD} AND (d.upload_at < ?2 OR d.upload_at > ?2 + {FAR}) ORDER BY d.upload_at, d.id"
            ))?
            .query_map([account, now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn draft_upload(&self, id: i64) -> Result<DraftUpload> {
        self.read(|c| {
            let draft = drafts::load(c, id)?;
            c.prepare_cached("SELECT key, reply_message, original FROM drafts WHERE id = ?1")?
                .query_row([id], |r| {
                    let original: Option<String> = r.get(2)?;
                    Ok(DraftUpload {
                        draft,
                        key: r.get(0)?,
                        reply_message: r.get(1)?,
                        original: original.map(|hash| self.blob_path(&hash)),
                    })
                })
                .map_err(Error::from)
        })
    }

    /// Call right before the upload, with the Message-ID of the copy. None
    /// when the draft is no longer the one that was read, or is to be sent.
    /// The upload counts as failed until it is confirmed.
    pub fn start_upload(
        &self,
        draft: &Draft,
        message_id: &str,
        size: usize,
        now: i64,
    ) -> Result<Option<i64>> {
        self.write(|tx| {
            let tries: Option<i64> = tx
                .prepare_cached(
                    "SELECT upload_tries FROM drafts WHERE id = ?1 AND updated_at = ?2 AND upload_at IS NOT NULL
                       AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.draft_id = drafts.id)",
                )?
                .query_row([draft.id, draft.updated_at], |r| r.get(0))
                .optional()?;
            let Some(tries) = tries else { return Ok(None) };
            tx.prepare_cached("UPDATE drafts SET upload_at = ?2, upload_tries = upload_tries + 1 WHERE id = ?1")?
                .execute([draft.id, now + wait(tries)])?;
            tx.prepare_cached(
                "INSERT INTO draft_copies (account_id, draft_id, message_id, size, version, confirmed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            )?
            .execute(params![
                draft.account_id,
                draft.id,
                bare_id(message_id),
                size as i64,
                draft.updated_at,
                now
            ])?;
            Ok(Some(tx.last_insert_rowid()))
        })
    }

    /// The server has the copy and said where. Without that the copy is
    /// recognised when the folder is looked at next.
    pub fn confirm_upload(&self, copy: i64, folder: i64, uid: u32) -> Result<()> {
        self.write(|tx| {
            let copy = tx
                .prepare_cached("SELECT * FROM draft_copies WHERE id = ?1 AND uid IS NULL")?
                .query_row([copy], copy_row)
                .optional()?;
            match copy {
                Some(copy) => locate(tx, &copy, folder, uid),
                None => Ok(()),
            }
        })
    }

    /// The server refused it, so nothing will turn up.
    pub fn refuse_upload(&self, copy: i64) -> Result<()> {
        self.write(|tx| delete_copy(tx, copy))
    }

    /// The draft cannot be uploaded as it is, for example because an attached
    /// file is missing. Tries again after `seconds`, or when it was changed.
    pub fn put_off_upload(&self, draft: &Draft, seconds: i64) -> Result<()> {
        self.write(|tx| {
            tx.prepare_cached(
                "UPDATE drafts SET upload_at = ?3, upload_tries = upload_tries + 1
                 WHERE id = ?1 AND updated_at = ?2 AND upload_at IS NOT NULL",
            )?
            .execute([draft.id, draft.updated_at, now() + seconds.min(FAR / 2)])?;
            Ok(())
        })
    }

    /// Copies in this folder that are to be removed now.
    pub fn stale_drafts(&self, folder: i64, now: i64) -> Result<Vec<StaleCopy>> {
        self.read(|c| {
            Ok(c.prepare_cached(
                "SELECT id, uid, message_id FROM draft_copies
                 WHERE folder_id = ?1 AND draft_id IS NULL AND uid IS NOT NULL AND coalesce(retry_at, 0) <= ?2
                 ORDER BY uid",
            )?
            .query_map([folder, now], |r| {
                Ok(StaleCopy {
                    id: r.get(0)?,
                    uid: r.get(1)?,
                    message_id: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// They are gone from the folder, or as good as that. With `retry_at`
    /// they are not, and it has to be tried again.
    pub fn drafts_removed(&self, copies: &[StaleCopy], retry_at: Option<i64>) -> Result<()> {
        self.write(|tx| {
            for copy in copies {
                match retry_at {
                    Some(at) => {
                        tx.prepare_cached("UPDATE draft_copies SET retry_at = ?2 WHERE id = ?1")?
                            .execute([copy.id, at])?;
                    }
                    None => delete_copy(tx, copy.id)?,
                }
            }
            Ok(())
        })
    }
}

/// A message of the Drafts folder on its way into the store.
struct Incoming<'a> {
    store: &'a Store,
    tx: &'a Transaction<'a>,
    account: i64,
    folder: i64,
    uid: u32,
    raw: &'a [u8],
    parsed: &'a ParsedDraft,
}

impl Incoming<'_> {
    fn receive(&self, gone: &[u32]) -> Result<Received> {
        let tx = self.tx;
        let known: bool = tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM draft_copies WHERE folder_id = ?1 AND uid = ?2)",
            )?
            .query_row(params![self.folder, self.uid], |r| r.get(0))?;
        if known {
            return Ok(Received::Noted);
        }
        let message_id = bare_id(&self.parsed.message.message_id);
        // A copy that was here before the folder was rebuilt.
        let lost = tx
            .prepare_cached(
                "SELECT * FROM draft_copies WHERE account_id = ?1 AND message_id = ?2 AND uid IS NULL
                 ORDER BY draft_id IS NULL, id DESC LIMIT 1",
            )?
            .query_row(params![self.account, message_id], copy_row)
            .optional()?;
        if let Some(lost) = lost {
            let Some(draft) = lost.draft.filter(|_| lost.version.is_none()) else {
                locate(tx, &lost, self.folder, self.uid)?;
                return Ok(Received::Noted);
            };
            let draft = drafts::load(tx, draft)?;
            if self.is_like(&draft)? {
                locate(tx, &lost, self.folder, self.uid)?;
                return Ok(Received::Noted);
            }
            if drafts::outbox_state(tx, draft.id)?.is_some() {
                return Ok(Received::Busy);
            }
            delete_copy(tx, lost.id)?;
            return self.update(draft);
        }

        let mut key = self.parsed.key.as_deref();
        let by_key: Option<i64> = tx
            .prepare_cached("SELECT id FROM drafts WHERE key = ?1 AND account_id = ?2")?
            .query_row(params![key, self.account], |r| r.get(0))
            .optional()?;
        let draft = match by_key {
            Some(draft) => Some(draft),
            None => self.successor(message_id, gone)?,
        };
        if let Some(draft) = draft {
            if drafts::outbox_state(tx, draft)?.is_some() {
                return Ok(Received::Busy);
            }
            let draft = drafts::load(tx, draft)?;
            let newest: Option<(u32, bool)> = tx
                .prepare_cached(
                    "SELECT uid, version IS NOT NULL FROM draft_copies
                     WHERE draft_id = ?1 AND folder_id = ?2 AND uid IS NOT NULL ORDER BY uid DESC LIMIT 1",
                )?
                .query_row([draft.id, self.folder], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            match newest {
                Some((uid, own)) if uid > self.uid => {
                    // All copies made here are known, so this one was written
                    // elsewhere at the same time as the newer one here.
                    if own && !self.is_like(&draft)? {
                        key = None;
                    } else {
                        self.add_copy(None)?;
                        return Ok(Received::Noted);
                    }
                }
                _ => return self.update(draft),
            }
        }

        let count: i64 = tx
            .prepare_cached("SELECT count(*) FROM drafts WHERE account_id = ?1")?
            .query_row([self.account], |r| r.get(0))?;
        if count >= MAX_DRAFTS {
            return Ok(Received::Full);
        }
        let taken: bool = tx
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM drafts WHERE key = ?1)")?
            .query_row([key], |r| r.get(0))?;
        tx.prepare_cached(
            "INSERT INTO drafts (account_id, recipients, cc, bcc, subject, body, attachments, updated_at, key)
             VALUES (?1, '[]', '[]', '[]', '', '', '[]', 0, coalesce(?2, lower(hex(randomblob(16)))))",
        )?
        .execute(params![self.account, key.filter(|_| !taken)])?;
        let id = tx.last_insert_rowid();
        let written = self.parsed.message.date;
        let written = if written > 0 {
            written.min(now())
        } else {
            now()
        };
        self.fill(id, Vec::new(), written)?;
        self.add_copy(Some(id))?;
        Ok(Received::Changed)
    }

    /// The draft this message replaces although it does not carry its key:
    /// other programs keep the Message-ID when they save a draft again.
    fn successor(&self, message_id: &str, gone: &[u32]) -> Result<Option<i64>> {
        let candidates: Vec<(i64, u32)> = self
            .tx
            .prepare_cached(
                "SELECT c.draft_id, c.uid FROM draft_copies c JOIN drafts d ON d.id = c.draft_id
                 WHERE c.folder_id = ?1 AND c.message_id = ?2 AND c.uid IS NOT NULL AND d.account_id = ?3",
            )?
            .query_map(params![self.folder, message_id, self.account], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(candidates
            .into_iter()
            .find(|(_, uid)| gone.contains(uid))
            .map(|(draft, _)| draft))
    }

    /// A newer version of a draft that is here.
    fn update(&self, draft: Draft) -> Result<Received> {
        let tx = self.tx;
        let changed_here: bool = tx
            .prepare_cached("SELECT upload_at IS NOT NULL FROM drafts WHERE id = ?1")?
            .query_row([draft.id], |r| r.get(0))?;
        let alike = self.is_like(&draft)?;
        if changed_here && !alike {
            // Both stay. The text written here goes on as a draft of its own.
            tx.prepare_cached(
                "INSERT INTO drafts (account_id, recipients, cc, bcc, subject, body, in_reply_to, reply_message,
                                     attachments, updated_at, formatted, original, upload_at, key)
                 SELECT account_id, recipients, cc, bcc, subject, body, in_reply_to, reply_message,
                        attachments, updated_at, formatted, original, 0, lower(hex(randomblob(16)))
                 FROM drafts WHERE id = ?1",
            )?
            .execute([draft.id])?;
            // An upload that turns up late holds that text, but under the old
            // key, so it has to be replaced.
            tx.prepare_cached(
                "UPDATE draft_copies SET draft_id = ?2, version = 0 WHERE draft_id = ?1 AND confirmed = 0",
            )?
            .execute([draft.id, tx.last_insert_rowid()])?;
        }
        tx.prepare_cached("UPDATE draft_copies SET draft_id = NULL WHERE draft_id = ?1")?
            .execute([draft.id])?;
        let changed = !alike || draft.formatted != self.parsed.formatted;
        let version = if changed {
            now().max(draft.updated_at + 1)
        } else {
            draft.updated_at
        };
        let id = draft.id;
        self.fill(id, draft.attachments, version)?;
        self.add_copy(Some(id))?;
        Ok(if changed {
            Received::Changed
        } else {
            Received::Noted
        })
    }

    /// Whether the draft says the same, apart from formatting.
    fn is_like(&self, draft: &Draft) -> Result<bool> {
        let ParsedDraft { message, bcc, .. } = self.parsed;
        let people = |list: &[Address]| -> Vec<(String, String)> {
            list.iter()
                .map(|a| (a.name.trim().to_owned(), a.email.trim().to_lowercase()))
                .collect()
        };
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = |s: &str| s.replace("\r\n", "\n").trim().to_owned();
        if people(&message.to) != people(&draft.to)
            || people(&message.cc) != people(&draft.cc)
            || people(bcc) != people(&draft.bcc)
            || words(&message.subject) != words(&draft.subject)
            || text(&message.text) != text(&draft.body)
            || message.attachments.len() != draft.attachments.len()
        {
            return Ok(false);
        }
        let pairs = message.attachments.iter().zip(&draft.attachments);
        Ok(pairs.into_iter().all(|(a, path)| holds(path, &a.data)))
    }

    /// Writes the content of the message into the draft.
    fn fill(&self, id: i64, mut had: Vec<String>, version: i64) -> Result<()> {
        let ParsedDraft {
            message,
            bcc,
            formatted,
            ..
        } = self.parsed;
        let mut attachments = Vec::new();
        for attachment in &message.attachments {
            let name = file_name(&attachment.filename);
            // A path that stays the same tells an open editor that nothing changed.
            let same = had.iter().position(|path| {
                Path::new(path).file_name().is_some_and(|n| n == name)
                    && holds(path, &attachment.data)
            });
            attachments.push(match same {
                Some(i) => had.swap_remove(i),
                None => self.stage(name, &attachment.data)?,
            });
        }
        let original = if *formatted {
            let hash = hex(&Sha256::digest(self.raw));
            self.store.write_blob(self.tx, &hash, self.raw)?;
            Some(hash)
        } else {
            None
        };
        let parent = message.in_reply_to.as_deref().map(bare_id);
        self.tx
            .prepare_cached(
                "UPDATE drafts SET recipients = ?2, cc = ?3, bcc = ?4, subject = ?5, body = ?6, attachments = ?7,
                        updated_at = ?8, formatted = ?9, original = ?10, upload_at = NULL, upload_tries = 0,
                        in_reply_to = CASE WHEN reply_message IS ?11 THEN in_reply_to END, reply_message = ?11
                 WHERE id = ?1",
            )?
            .execute(params![
                id,
                to_json(&message.to)?,
                to_json(&message.cc)?,
                to_json(bcc)?,
                message.subject,
                message.text,
                to_json(&attachments)?,
                version,
                formatted,
                original,
                parent.filter(|p| !p.is_empty())
            ])?;
        Ok(())
    }

    fn stage(&self, name: &str, data: &[u8]) -> Result<String> {
        let unique: String = self
            .tx
            .query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
        let dir = self.store.staged_dir().join(unique);
        let path = dir.join(name);
        let write = || {
            files::create_dir(&dir)?;
            files::private(OpenOptions::new().write(true).create_new(true))
                .open(&path)?
                .write_all(data)
        };
        write().map_err(storage)?;
        path.into_os_string()
            .into_string()
            .map_err(|_| Error::Storage("the data folder has an unusual name".into()))
    }

    fn add_copy(&self, draft: Option<i64>) -> Result<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO draft_copies (account_id, draft_id, folder_id, uid, message_id, size, confirmed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
            )?
            .execute(params![
                self.account,
                draft,
                self.folder,
                self.uid,
                bare_id(&self.parsed.message.message_id),
                self.raw.len() as i64,
                now()
            ])?;
        Ok(())
    }
}

fn holds(path: &str, data: &[u8]) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == data.len() as u64)
        && fs::read(path).is_ok_and(|found| found == data)
}

/// The parser has cleaned the name; this makes sure that it is only a name.
fn file_name(name: &str) -> &str {
    Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.contains(['/', '\\', '\0']))
        .unwrap_or("attachment")
}
