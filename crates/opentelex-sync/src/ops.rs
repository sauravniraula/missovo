//! Replays queued changes on the server.

use std::collections::HashMap;
use std::time::Duration;

use opentelex_core::store::{OpKind, PendingOp};

use crate::client::{Fail, Res};
use crate::engine::backoff;
use crate::session::{Session, refusal, unix_now};

const MAX_ATTEMPTS: i64 = 20;

enum Done {
    /// With the new UIDs of moved messages, as far as they are known.
    Yes(Vec<(i64, u32)>),
    /// The folder was rebuilt, and the changes queued for it dropped.
    Void,
}

impl Session<'_> {
    pub async fn replay(&mut self) -> Res<()> {
        // Finishing some changes can make others ready.
        loop {
            let ops = self.ctx.due_ops().await?;
            if ops.is_empty() {
                return Ok(());
            }
            for op in ops {
                if !self.replay_one(op).await? {
                    break;
                }
            }
        }
    }

    /// False when the rest of the list is out of date.
    async fn replay_one(&mut self, op: PendingOp) -> Res<bool> {
        let id = op.id;
        let failure = match self.perform(&op).await {
            Ok(Done::Yes(uids)) => {
                self.ctx.db(move |s| s.finish_op(id, &uids)).await?;
                self.forget_copies(&op);
                return Ok(true);
            }
            Ok(Done::Void) => return Ok(false),
            Err(e) => e,
        };
        let (text, retry) = match &failure {
            Fail::Refused(r) => {
                log::warn!("account {}: a change was refused: {}", self.ctx.id, r.text);
                let text = if r.text.is_empty() {
                    "the server refused the change"
                } else {
                    &r.text
                };
                (
                    text.to_owned(),
                    r.temporary().then(|| retry_at(op.attempts + 1)),
                )
            }
            // A change that breaks the connection every time must not keep
            // the account offline for ever.
            Fail::Lost(e) => (e.to_string(), Some(retry_at(op.attempts))),
            _ => return Err(failure),
        };
        let retry = retry.filter(|_| op.attempts < MAX_ATTEMPTS);
        self.ctx.db(move |s| s.fail_op(id, &text, retry)).await?;
        if retry.is_none() {
            self.forget_copies(&op);
            self.ctx.out.mail();
        }
        if matches!(failure, Fail::Lost(_)) {
            Err(failure)
        } else {
            Ok(true)
        }
    }

    fn forget_copies(&mut self, op: &PendingOp) {
        if let OpKind::Move { from, messages, .. } = &op.kind {
            self.memory
                .copied
                .retain(|c, _| c.from != *from || !messages.iter().any(|(_, uid)| *uid == c.uid));
        }
    }

    /// Selects a folder unless it is already. False when it had been rebuilt.
    async fn enter(&mut self, path: &str) -> Res<bool> {
        let i = self.boxes.iter().position(|b| b.folder.path == path);
        let i = i.ok_or_else(|| refusal("the folder no longer exists"))?;
        Ok(self.is_open(i) || !self.open(i).await?.2)
    }

    async fn perform(&mut self, op: &PendingOp) -> Res<Done> {
        match &op.kind {
            OpKind::SetFlags {
                folder,
                uids,
                seen,
                flagged,
            } => {
                if !self.enter(folder).await? {
                    return Ok(Done::Void);
                }
                for (flag, value) in [("\\Seen", seen), ("\\Flagged", flagged)] {
                    if let Some(value) = value {
                        self.client.store_flags(uids, *value, flag).await?;
                    }
                }
                Ok(Done::Yes(Vec::new()))
            }
            OpKind::Move { from, to, messages } => {
                if !self.enter(from).await? {
                    return Ok(Done::Void);
                }
                let uids: Vec<u32> = messages.iter().map(|(_, uid)| *uid).collect();
                let new = if from == to {
                    uids.iter().map(|uid| (*uid, *uid)).collect()
                } else if self.client.has("MOVE") {
                    self.client.transfer("MOVE", &uids, to).await?
                } else {
                    match self.move_by_hand(op.attempts, from, to, messages).await? {
                        Some(new) => new,
                        None => return Ok(Done::Void),
                    }
                };
                let known: Vec<_> = messages
                    .iter()
                    .filter_map(|(id, uid)| Some((*id, *new.get(uid)?)))
                    .collect();
                if known.len() < messages.len()
                    && let Some(target) = self.boxes.iter_mut().find(|b| b.folder.path == *to)
                {
                    // The store recognises the messages when they turn up there.
                    target.due = tokio::time::Instant::now();
                }
                Ok(Done::Yes(known))
            }
        }
    }

    /// COPY, mark, UID EXPUNGE. Remembers what was copied, so trying again
    /// after a broken connection does not leave a second copy.
    async fn move_by_hand(
        &mut self,
        attempts: i64,
        from: &str,
        to: &str,
        messages: &[(i64, u32)],
    ) -> Res<Option<HashMap<u32, u32>>> {
        let key = |uid| Copied {
            from: from.into(),
            to: to.into(),
            uid,
        };
        if attempts > 0 {
            // The answer to an earlier COPY may have been lost.
            self.find_copies(from, to, messages).await?;
            if !self.enter(from).await? {
                return Ok(None);
            }
        }
        let uids: Vec<u32> = messages.iter().map(|(_, uid)| *uid).collect();
        let missing: Vec<u32> = uids
            .iter()
            .copied()
            .filter(|u| !self.memory.copied.contains_key(&key(*u)))
            .collect();
        if !missing.is_empty() {
            let new = self.client.transfer("COPY", &missing, to).await?;
            // Where the server says what it copied, anything else stays.
            let sure = missing
                .iter()
                .filter(|u| new.is_empty() || new.contains_key(u));
            self.memory
                .copied
                .extend(sure.map(|u| (key(*u), new.get(u).copied())));
        }
        let uids: Vec<u32> = uids
            .into_iter()
            .filter(|u| self.memory.copied.contains_key(&key(*u)))
            .collect();
        self.client.store_flags(&uids, true, "\\Deleted").await?;
        if self.client.has("UIDPLUS") {
            self.client.expunge(&uids).await?;
        }
        // Otherwise the marked originals stay until the server or another
        // client clears them; messages marked like that are ignored here.
        let copied = &self.memory.copied;
        Ok(Some(
            uids.iter()
                .filter_map(|u| Some((*u, copied.get(&key(*u)).copied()??)))
                .collect(),
        ))
    }

    /// Looks for messages in the folder they were going to. Only a copy that is
    /// the same to the last byte counts, since the original will be deleted:
    /// when in doubt there will be two.
    async fn find_copies(&mut self, from: &str, to: &str, messages: &[(i64, u32)]) -> Res<()> {
        for (id, uid) in messages {
            let (id, uid) = (*id, *uid);
            let key = Copied {
                from: from.into(),
                to: to.into(),
                uid,
            };
            if self.memory.copied.contains_key(&key) {
                continue;
            }
            let Ok(message) = self.ctx.db(move |s| s.message(id)).await else {
                continue;
            };
            if !self.enter(to).await? {
                return Ok(());
            }
            let there = self.client.find_message_id(&message.message_id).await?;
            if there.is_empty() {
                continue;
            }
            if !self.enter(from).await? {
                return Ok(());
            }
            let Some(original) = self.client.whole(uid).await? else {
                continue;
            };
            if !self.enter(to).await? {
                return Ok(());
            }
            for new in there.into_iter().rev().take(5) {
                if self.client.whole(new).await?.as_ref() == Some(&original) {
                    self.memory.copied.insert(key, Some(new));
                    break;
                }
            }
        }
        Ok(())
    }
}

/// A message that was copied but whose original may still be there.
#[derive(PartialEq, Eq, Hash)]
pub struct Copied {
    pub from: String,
    pub to: String,
    pub uid: u32,
}

fn retry_at(attempts: i64) -> i64 {
    if attempts == 0 {
        // Most often the connection had died unnoticed; the next one will do.
        return unix_now();
    }
    let wait = backoff(
        Duration::from_secs(5),
        Duration::from_secs(3600),
        attempts.clamp(0, 30) as u32,
    );
    unix_now() + wait.as_secs() as i64
}
