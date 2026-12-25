//! Keeps the Drafts folder and the drafts in the store equal. See docs/DRAFTS.md.
//!
//! Each look at the folder first takes in what others have changed there, then
//! uploads what has changed here, and removes outdated copies last. The store
//! knows every copy, also those whose upload was cut off, so any step can fail
//! and the next look goes on from there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use opentelex_core::models::{Draft, FolderRole};
use opentelex_core::store::{Received, StaleCopy, Store};
use opentelex_core::{Error, Result};
use tokio::time::Instant;

use crate::client::{Fail, Res, sets};
use crate::outbox;
use crate::session::{Session, unix_now};
use crate::wire::{Body, Fetch};

/// Attachments of one draft. The app sends no more than that either.
const MAX_ATTACHED: usize = 25 * 1024 * 1024;
/// A message with that many bytes of attachments, encoded, and its text.
const MAX_SIZE: u64 = 40 * 1024 * 1024;
/// Newest messages looked at in one go.
const MAX_LISTED: usize = 500;
/// Two looks at the folder for work from here are at least this far apart.
const REST: Duration = Duration::from_secs(1);
/// Seconds until something that was refused is tried again.
const LATER: i64 = 3600;

struct Ready {
    draft: Draft,
    raw: Vec<u8>,
    message_id: String,
}

fn prepare(store: &Store, id: i64) -> Result<Ready> {
    let upload = store.draft_upload(id)?;
    let account = store.account(upload.draft.account_id)?;
    let (parent, mut references) = outbox::conversation(store, &upload.draft);
    references.extend(parent.map(|p| p.message_id));
    let original = upload.original.as_deref().map(std::fs::read).transpose();
    let original = original.map_err(|e| Error::Storage(e.to_string()))?;
    let (raw, message_id) = opentelex_mime::build_draft(
        &upload.draft,
        &account,
        &upload.key,
        &references,
        original.as_deref(),
    )?;
    Ok(Ready {
        draft: upload.draft,
        raw,
        message_id,
    })
}

impl Session<'_> {
    fn drafts_box(&self) -> Option<usize> {
        self.boxes
            .iter()
            .position(|b| b.folder.role == FolderRole::Drafts)
    }

    /// When something has to be done about the drafts next.
    pub async fn next_draft(&self) -> Res<Option<Instant>> {
        let id = self.ctx.id;
        let now = unix_now();
        let (upload, remove) = self.ctx.db(move |s| s.draft_work(id, now)).await?;
        let (at, earliest) = match self.drafts_box() {
            Some(i) if self.boxes[i].failed.is_some() => return Ok(None),
            Some(i) => {
                let synced = self.boxes[i].synced.map(|at| at + REST);
                (upload.into_iter().chain(remove).min(), synced)
            }
            None => {
                let asked = self.memory.no_drafts.map(|at| at + self.ctx.timing.relist);
                (upload, asked)
            }
        };
        Ok(at.map(|at| {
            let wait = Duration::from_secs(at.saturating_sub(now).max(0) as u64);
            let at = Instant::now() + wait;
            earliest.map_or(at, |e| e.max(at))
        }))
    }

    /// Has the folder looked at, or created if there is none.
    pub async fn prepare_drafts(&mut self, now: Instant) -> Res<()> {
        if let Some(i) = self.drafts_box() {
            self.boxes[i].due = now;
            self.memory.no_drafts = None;
            return Ok(());
        }
        // Not asked again soon, whether it was refused or is not listed.
        self.memory.no_drafts = Some(Instant::now());
        match self.client.role_folder(FolderRole::Drafts).await {
            Ok(_) => self.relist = now,
            Err(Fail::Refused(r)) => log::warn!(
                "account {}: drafts stay on this computer, their folder could not be created: {}",
                self.ctx.id,
                r.text
            ),
            Err(e) => return Err(e),
        }
        Ok(())
    }

    pub async fn sync_drafts(&mut self, i: usize) -> Res<()> {
        // Again after an upload: the server may not have said where it put
        // it, and somebody else may have saved the same draft just before.
        for _ in 0..3 {
            if !self.look_at_drafts(i).await? {
                break;
            }
        }
        Ok(())
    }

    /// Returns whether anything was uploaded.
    async fn look_at_drafts(&mut self, i: usize) -> Res<bool> {
        let (selected, mut state, _) = self.open(i).await?;
        let folder = self.boxes[i].folder.id;
        let now = Instant::now();
        let seen = (selected.exists, selected.uid_next, selected.modseq);
        let full_scan = self.boxes[i].full_scan.is_none_or(|at| at <= now);
        // Without a mod-sequence nothing tells that a draft was marked deleted.
        let same = self.boxes[i].seen == Some(seen)
            && selected.uid_next.is_some()
            && selected.modseq > 0
            && !full_scan;
        self.boxes[i].seen = None;
        let complete = same || self.take_in(i).await?;

        let uploaded = self.upload_drafts(i, state.uid_validity).await?;
        self.remove_stale(i).await?;
        if !state.backfill_done {
            state.backfill_done = true;
            self.ctx
                .db(move |s| s.set_folder_state(folder, &state))
                .await?;
        }
        let mailbox = &mut self.boxes[i];
        mailbox.seen = complete.then_some(seen);
        if !same {
            mailbox.full_scan = Some(now + self.ctx.timing.full_scan);
        }
        Ok(uploaded)
    }

    // Down

    /// Compares the folder with the store. False when something has to be
    /// looked at again although the folder does not change.
    async fn take_in(&mut self, i: usize) -> Res<bool> {
        let folder = self.boxes[i].folder.id;
        let there = self.client.search("ALL").await?;
        let exists = self.client.selected.as_ref().map_or(0, |s| s.exists) as usize;
        // Asked for these, not for the others: when the reply is cut short, a
        // draft too many is left, not one too few.
        let deleted = if there.is_empty() {
            Vec::new()
        } else {
            self.client.search("DELETED").await?
        };
        let live: Vec<u32> = there
            .iter()
            .copied()
            .filter(|u| deleted.binary_search(u).is_err())
            .collect();
        let known = self.ctx.db(move |s| s.draft_uids(folder)).await?;
        // A truncated reply must not look like deleted drafts.
        let whole = there.len() >= exists;
        let gone: Vec<u32> = if whole {
            let is_gone = |u: &u32| live.binary_search(u).is_err();
            known.iter().copied().filter(is_gone).collect()
        } else {
            log::warn!("account {}: incomplete search reply", self.ctx.id);
            Vec::new()
        };
        let mut new: Vec<u32> = live
            .iter()
            .rev()
            .copied()
            .filter(|u| known.binary_search(u).is_err())
            .take(MAX_LISTED)
            .collect();
        let mut settled = true;
        let mut complete = whole;
        let mut left: Vec<String> = Vec::new();
        new.retain(|uid| match self.memory.left.get(&(folder, *uid)) {
            Some(key) => {
                left.extend(key.clone());
                false
            }
            None => true,
        });
        let heads = self.draft_heads(folder, &new).await?;
        for uid in new {
            // Absent means it was deleted in the meantime.
            let Some(head) = heads.get(&uid) else {
                continue;
            };
            if self.memory.given_up(folder, uid) {
                left.extend(head.key.clone());
                complete = false;
                continue;
            }
            match self.take_one(folder, uid, head, &gone).await? {
                Taken::In => {}
                Taken::Later => (settled, complete) = (false, false),
                Taken::Busy => {
                    complete = false;
                    left.extend(head.key.clone());
                }
                Taken::NoRoom => {
                    complete = false;
                    if !std::mem::replace(&mut self.memory.drafts_full, true) {
                        log::warn!(
                            "account {}: there are too many drafts; the oldest are left on the server",
                            self.ctx.id
                        );
                    }
                }
                Taken::TooLarge => {
                    log::warn!(
                        "account {}: draft {uid} is too large and left on the server",
                        self.ctx.id
                    );
                    left.extend(head.key.clone());
                    self.memory.left.insert((folder, uid), head.key.clone());
                }
            }
            self.let_ops_through(i).await?;
        }
        if whole && settled {
            let changed = self
                .ctx
                .db(move |s| s.settle_drafts(folder, &live, &left))
                .await?;
            if changed {
                self.ctx.out.mail();
            }
        }
        Ok(complete)
    }

    async fn draft_heads(&mut self, folder: i64, uids: &[u32]) -> Res<HashMap<u32, Head>> {
        let what = format!(
            "(UID RFC822.SIZE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID {})])",
            opentelex_mime::DRAFT_HEADER.to_ascii_uppercase()
        );
        let mut found: BTreeMap<u32, Fetch> = BTreeMap::new();
        for set in sets(uids) {
            let (part, refusal) = self.client.fetch(&set, &what).await?;
            found.extend(part);
            if let Some(refusal) = refusal {
                let missing = uids.iter().copied();
                let missing = missing.filter(|uid| !found.contains_key(uid));
                self.memory.refused(folder, missing.collect(), refusal)?;
            }
        }
        let heads = found.into_iter().map(|(uid, mut fetched)| {
            let (message_id, key) = match fetched.bodies.pop() {
                Some((_, Body::Data(header))) => opentelex_mime::draft_ids(&header),
                _ => (None, None),
            };
            let size = fetched.size.unwrap_or(0);
            let head = Head {
                message_id,
                key,
                size,
            };
            (uid, head)
        });
        Ok(heads.collect())
    }

    async fn take_one(&mut self, folder: i64, uid: u32, head: &Head, gone: &[u32]) -> Res<Taken> {
        if let Some(message_id) = head.message_id.clone() {
            let size = head.size;
            let known = self
                .ctx
                .db(move |s| s.recognise_draft(folder, uid, &message_id, size))
                .await?;
            if known {
                return Ok(Taken::In);
            }
        }
        if head.size > MAX_SIZE {
            return Ok(Taken::TooLarge);
        }
        let account = self.ctx.id;
        let room = self.ctx.db(move |s| s.draft_room(account)).await?;
        if room == 0 && head.key.is_none() && gone.is_empty() {
            return Ok(Taken::NoRoom);
        }
        // Counts until it has worked, so that one that breaks the connection
        // every time is left alone in the end.
        self.memory.strike(folder, uid);
        let Some(raw) = self.client.whole_in_pieces(uid, head.size).await? else {
            return Ok(Taken::Later);
        };
        let gone = gone.to_vec();
        let received = self
            .ctx
            .db(move |s| {
                let parsed = opentelex_mime::parse_draft(&raw);
                let attached = parsed.message.attachments.iter().map(|a| a.data.len());
                if attached.sum::<usize>() > MAX_ATTACHED {
                    return Ok(None);
                }
                s.receive_draft(folder, uid, &raw, &parsed, &gone).map(Some)
            })
            .await?;
        self.memory.strikes.remove(&(folder, uid));
        Ok(match received {
            None => Taken::TooLarge,
            Some(Received::Changed) => {
                self.ctx.out.mail();
                Taken::In
            }
            Some(Received::Noted) => Taken::In,
            Some(Received::Busy) => Taken::Busy,
            Some(Received::Full) => Taken::NoRoom,
        })
    }

    // Up

    async fn upload_drafts(&mut self, i: usize, validity: u32) -> Res<bool> {
        let account = self.ctx.id;
        let Folder { id, path } = self.folder(i);
        let due = self
            .ctx
            .db(move |s| s.drafts_to_upload(account, unix_now()))
            .await?;
        let mut uploaded = false;
        for draft in due {
            self.let_ops_through(i).await?;
            let ready = self
                .ctx
                .db(move |s| match prepare(s, draft) {
                    Ok(ready) => Ok(Some(ready)),
                    Err(Error::NotFound(_)) => Ok(None),
                    Err(e) => {
                        log::warn!("account {account}: draft {draft} is not uploaded: {e}");
                        s.put_off_upload(&s.draft_upload(draft)?.draft, LATER)?;
                        Ok(None)
                    }
                })
                .await?;
            let Some(ready) = ready else { continue };
            let Ready {
                draft,
                raw,
                message_id,
            } = ready;
            let size = raw.len();
            // Written down first. Whatever happens from here on, the copy is
            // recognised when it turns up.
            let copy = self
                .ctx
                .db(move |s| s.start_upload(&draft, &message_id, size, unix_now()))
                .await?;
            let Some(copy) = copy else { continue };
            match self.client.append(&path, "\\Draft \\Seen", &raw).await {
                Ok(place) => {
                    uploaded = true;
                    if let Some((_, uid)) = place.filter(|(v, _)| *v == validity) {
                        self.ctx
                            .db(move |s| s.confirm_upload(copy, id, uid))
                            .await?;
                    }
                }
                Err(Fail::Refused(r)) => {
                    log::warn!("account {account}: a draft was refused: {}", r.text);
                    self.ctx.db(move |s| s.refuse_upload(copy)).await?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(uploaded)
    }

    /// Removes copies that were replaced, sent or deleted here.
    async fn remove_stale(&mut self, i: usize) -> Res<()> {
        let Folder { id, path } = self.folder(i);
        let stale = self.ctx.db(move |s| s.stale_drafts(id, unix_now())).await?;
        if stale.is_empty() {
            return Ok(());
        }
        if !self.is_open(i) && self.open(i).await?.2 {
            // These UIDs are void now.
            return Err(Fail::Lost(Error::Server("a folder was rebuilt".into())));
        }
        let trash = self
            .boxes
            .iter()
            .position(|b| b.folder.role == FolderRole::Trash);
        let removed = self.remove_from(&path, &stale, trash).await;
        let retry_at = match &removed {
            Ok(_) => None,
            Err(Fail::Refused(r)) => {
                log::warn!(
                    "account {}: old drafts could not be removed: {}",
                    self.ctx.id,
                    r.text
                );
                Some(unix_now() + LATER)
            }
            Err(_) => return removed.map(drop),
        };
        let copies = stale.clone();
        self.ctx
            .db(move |s| s.drafts_removed(&copies, retry_at))
            .await?;
        if let (Ok(Some(moved)), Some(trash)) = (removed, trash) {
            match self.purge_trash(trash, &stale, moved).await {
                Err(Fail::Refused(r)) => {
                    log::info!(
                        "account {}: old drafts stay in the trash: {}",
                        self.ctx.id,
                        r.text
                    )
                }
                other => other?,
            }
        }
        Ok(())
    }

    /// Never a plain EXPUNGE, which would also remove what other programs have
    /// marked. Returns the new UIDs, as far as the server tells, of copies
    /// that are in the trash and should not stay there.
    async fn remove_from(
        &mut self,
        path: &str,
        stale: &[StaleCopy],
        trash: Option<usize>,
    ) -> Res<Option<Vec<u32>>> {
        let uids: Vec<u32> = stale.iter().map(|c| c.uid).collect();
        let trash = trash.map(|t| self.boxes[t].folder.path.clone());
        let expunge = self.client.has("UIDPLUS");
        if self.client.has("MOVE")
            && let Some(trash) = &trash
        {
            // What Gmail expunges from Drafts lands in All Mail unless the
            // user has changed a setting. Only the trash deletes for good.
            let gmail = self.client.has("X-GM-EXT-1");
            if gmail || !expunge {
                let new = self.client.transfer("MOVE", &uids, trash).await?;
                return Ok((gmail && expunge).then(|| new.into_values().collect()));
            }
        }
        self.client.store_flags(&uids, true, "\\Deleted").await?;
        if expunge {
            self.client.expunge(&uids).await?;
        } else {
            log::warn!(
                "account {}: {} old drafts stay in {path}, marked as deleted",
                self.ctx.id,
                uids.len()
            );
        }
        Ok(None)
    }

    /// Deletes drafts from the trash they were just moved to, and nothing else.
    async fn purge_trash(&mut self, i: usize, stale: &[StaleCopy], moved: Vec<u32>) -> Res<()> {
        self.open(i).await?;
        let mut found = moved;
        if found.len() < stale.len() {
            found.clear();
            for copy in stale {
                found.extend(self.client.find_message_id(&copy.message_id).await?);
            }
        }
        let ours: HashSet<&str> = stale.iter().map(|c| c.message_id.as_str()).collect();
        let heads = self.draft_heads(self.boxes[i].folder.id, &found).await?;
        found.retain(|uid| {
            let id = heads.get(uid).and_then(|h| h.message_id.as_deref());
            id.is_some_and(|id| ours.contains(id))
        });
        if found.is_empty() {
            return Ok(());
        }
        self.client.store_flags(&found, true, "\\Deleted").await?;
        self.client.expunge(&found).await
    }

    fn folder(&self, i: usize) -> Folder {
        let folder = &self.boxes[i].folder;
        Folder {
            id: folder.id,
            path: folder.path.clone(),
        }
    }
}

struct Folder {
    id: i64,
    path: String,
}

struct Head {
    message_id: Option<String>,
    key: Option<String>,
    size: u64,
}

enum Taken {
    In,
    /// Not possible right now.
    Later,
    /// Its draft is about to be sent and must not change.
    Busy,
    NoRoom,
    TooLarge,
}
