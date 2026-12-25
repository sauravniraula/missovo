//! Keeps one account up to date over one connection: decides what to look at
//! next, compares mailboxes with the store and waits for news in between.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opentelex_auth::Auth;
use opentelex_core::models::{Account, Folder, FolderRole};
use opentelex_core::store::{Flags, FolderState, PendingOp, Store};
use opentelex_core::{Credential, Error, Result};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::client::{Client, Fail, Refusal, Res, Selected, sets};
use crate::engine::Emitter;
use crate::folders;
use crate::ops::Copied;
use crate::wire::{Body, Fetch};

pub const BATCH: usize = 50;
/// Messages whose headers are asked for at once, a few hundred bytes each.
const HEADERS: u32 = 500;
/// Newest messages whose flags are compared when the server has no CONDSTORE.
const FLAG_WINDOW: usize = 500;

#[derive(Debug, Clone)]
pub struct Timing {
    /// Longest silence while the server owes an answer.
    pub silence: Duration,
    pub inbox: Duration,
    pub others: Duration,
    pub relist: Duration,
    /// How often all flags are compared when the server has no CONDSTORE.
    pub full_scan: Duration,
    /// Servers may hang up after 30 minutes of IDLE.
    pub idle: Duration,
    /// Rest between two batches of old mail.
    pub pause: Duration,
    /// How often the store is checked for work queued by other processes.
    pub tick: Duration,
    /// First and longest wait after a failure.
    pub retry: (Duration, Duration),
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            silence: Duration::from_secs(60),
            inbox: Duration::from_secs(60),
            others: Duration::from_secs(240),
            relist: Duration::from_secs(1800),
            full_scan: Duration::from_secs(1800),
            idle: Duration::from_secs(25 * 60),
            pause: Duration::from_millis(300),
            tick: Duration::from_secs(1),
            retry: (Duration::from_secs(2), Duration::from_secs(300)),
        }
    }
}

/// Where credentials come from; `Auth` outside of tests.
pub trait Credentials: Send + Sync {
    fn credential<'a>(
        &'a self,
        account: &'a Account,
    ) -> Pin<Box<dyn Future<Output = Result<Credential>> + Send + 'a>>;
    fn invalidate(&self, account_id: i64);
}

impl Credentials for Auth {
    fn credential<'a>(
        &'a self,
        account: &'a Account,
    ) -> Pin<Box<dyn Future<Output = Result<Credential>> + Send + 'a>> {
        Box::pin(Auth::credential(self, account))
    }
    fn invalidate(&self, account_id: i64) {
        Auth::invalidate(self, account_id);
    }
}

/// Messages to a running session.
#[derive(Default)]
pub struct Kick {
    pub notify: Notify,
    sync: AtomicBool,
    ops: AtomicBool,
    sent: AtomicBool,
}

impl Kick {
    pub fn sync(&self) {
        self.sync.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
    pub fn ops(&self) {
        self.ops.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
    /// A copy of a sent message was filed.
    pub fn sent(&self) {
        self.sent.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
    pub fn take_sync(&self) -> bool {
        self.sync.swap(false, Ordering::SeqCst)
    }
    fn urgent(&self) -> bool {
        self.sync.load(Ordering::SeqCst) || self.sent.load(Ordering::SeqCst)
    }
    fn take_ops(&self) -> bool {
        self.ops.swap(false, Ordering::SeqCst)
    }
}

pub struct Ctx {
    pub id: i64,
    pub store: Arc<Store>,
    pub credentials: Arc<dyn Credentials>,
    pub out: Emitter,
    pub kick: Arc<Kick>,
    pub cancel: CancellationToken,
    pub timing: Timing,
}

/// Runs on a thread that may block. Never cancelled half-way, so once the
/// caller has returned nothing is being written any more.
pub async fn db<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T> + Send + 'static,
) -> Result<T> {
    let store = store.clone();
    match tokio::task::spawn_blocking(move || work(&store)).await {
        Ok(done) => done,
        Err(_) => Err(Error::Storage("an internal error occurred".into())),
    }
}

impl Ctx {
    pub async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> Result<T> + Send + 'static,
    ) -> Res<T> {
        db(&self.store, work).await.map_err(Fail::Fatal)
    }
}

impl Ctx {
    /// Asking marks them as being on their way to the server.
    pub async fn due_ops(&self) -> Res<Vec<PendingOp>> {
        let id = self.id;
        self.db(move |s| s.pending_ops(id, unix_now())).await
    }
}

/// What outlives a connection.
#[derive(Default)]
pub struct Memory {
    /// Set once everything was looked at over the current connection.
    pub healthy: bool,
    /// Failed downloads by folder and UID, with the time of the last one.
    pub strikes: HashMap<(i64, u32), (u8, Instant)>,
    /// New UIDs, where known, of copies made for a move that is not finished.
    pub copied: HashMap<Copied, Option<u32>>,
    /// Drafts too large to take in, with the keys they carry.
    pub left: HashMap<(i64, u32), Option<String>>,
    /// The limit on the number of drafts was mentioned in the log.
    pub drafts_full: bool,
    /// When a folder for drafts was last asked for in vain.
    pub no_drafts: Option<Instant>,
    status: Option<(String, Option<String>, Instant)>,
}

/// A message that failed this often is left alone for a while.
pub const MAX_STRIKES: u8 = 6;
const TRY_AGAIN: Duration = Duration::from_secs(1800);

impl Memory {
    pub fn strikes(&self, folder: i64, uid: u32) -> u8 {
        self.strikes.get(&(folder, uid)).map_or(0, |(n, _)| *n)
    }
    pub fn strike(&mut self, folder: i64, uid: u32) {
        let entry = self
            .strikes
            .entry((folder, uid))
            .or_insert((0, Instant::now()));
        *entry = (entry.0 + 1, Instant::now());
    }
    pub fn given_up(&mut self, folder: i64, uid: u32) -> bool {
        match self.strikes.get(&(folder, uid)) {
            Some((n, at)) if *n >= MAX_STRIKES => {
                let again = at.elapsed() > TRY_AGAIN;
                if again {
                    self.strikes.remove(&(folder, uid));
                }
                !again
            }
            _ => false,
        }
    }
    /// The server would not say anything about these messages. Going on would
    /// pass them over, so the caller starts again, except where that has been
    /// tried often enough.
    pub fn refused(&mut self, folder: i64, missing: Vec<u32>, refusal: Refusal) -> Res<()> {
        for uid in &missing {
            // A busy server says nothing about the message.
            if !refusal.temporary() {
                self.strike(folder, *uid);
            }
        }
        if missing
            .iter()
            .all(|uid| self.strikes(folder, *uid) >= MAX_STRIKES)
        {
            return Ok(());
        }
        Err(Fail::Lost(Error::Server(refusal.text)))
    }

    /// Skips writes that would change nothing but the time, unless a minute has passed.
    pub async fn set_status(&mut self, ctx: &Ctx, status: &str, error: Option<String>) -> Res<()> {
        if let Some((s, e, at)) = &self.status
            && s == status
            && *e == error
            && (status != "idle" || at.elapsed() < Duration::from_secs(60))
        {
            return Ok(());
        }
        self.status = Some((status.into(), error.clone(), Instant::now()));
        let (id, status) = (ctx.id, status.to_owned());
        let synced = (status == "idle").then(unix_now);
        ctx.db(move |s| s.set_status(id, &status, error.as_deref(), synced))
            .await?;
        ctx.out.accounts();
        Ok(())
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Notices that the computer slept: the wall clock moves on, timers do not.
pub struct SleepWatch(SystemTime, Instant);

impl SleepWatch {
    pub fn new() -> Self {
        SleepWatch(SystemTime::now(), Instant::now())
    }
    /// Call every few seconds.
    pub fn slept(&mut self) -> bool {
        let wall = self.0.elapsed().unwrap_or_default();
        // Where timers do run during sleep, the gap between two calls tells.
        let slept =
            wall > Duration::from_secs(30) || wall > self.1.elapsed() + Duration::from_secs(20);
        *self = SleepWatch::new();
        slept
    }
}

/// Connects and signs in. A refused access token is refreshed once.
pub async fn sign_in(
    credentials: &dyn Credentials,
    account: &Account,
    cancel: &CancellationToken,
    silence: Duration,
) -> Res<Client> {
    let mut fresh = false;
    loop {
        // Cutting a token refresh short could lose the new token.
        let credential = tokio::select! {
            c = credentials.credential(account) => c?,
            _ = async {
                cancel.cancelled().await;
                tokio::time::sleep(Duration::from_secs(20)).await;
            } => return Err(Fail::Cancelled),
        };
        let mut client = Client::connect(&account.server, cancel, silence).await?;
        match client.login(&account.server.username, &credential).await {
            Ok(()) => return Ok(client),
            Err(Fail::Fatal(Error::Auth(_)))
                if !fresh && matches!(credential, Credential::Bearer(_)) =>
            {
                credentials.invalidate(account.id);
                fresh = true;
            }
            Err(e) => return Err(e),
        }
    }
}

pub struct Mailbox {
    pub folder: Folder,
    all_mail: bool,
    pub due: Instant,
    pub synced: Option<Instant>,
    /// The server refused to open it.
    pub failed: Option<String>,
    /// Message count, UIDNEXT and, for All Mail, the mod-sequence when it was
    /// last compared. Labels can change without touching the first two.
    pub seen: Option<(u32, Option<u32>, u64)>,
    pub full_scan: Option<Instant>,
    /// UIDs still to be fetched, ascending.
    older: Option<Vec<u32>>,
    /// How far down headers have been asked for; see `learn_bulk`.
    headers: Option<u32>,
    backfilled: bool,
}

pub struct Session<'a> {
    pub ctx: &'a Ctx,
    pub memory: &'a mut Memory,
    pub client: Client,
    pub boxes: Vec<Mailbox>,
    pub relist: Instant,
    can_idle: bool,
}

/// Runs until the connection breaks or the account is stopped.
pub async fn run(ctx: &Ctx, memory: &mut Memory) -> Fail {
    memory.healthy = false;
    let connect = async {
        let id = ctx.id;
        let account = ctx.db(move |s| s.account(id)).await?;
        if ctx.cancel.is_cancelled() {
            return Err(Fail::Cancelled);
        }
        sign_in(&*ctx.credentials, &account, &ctx.cancel, ctx.timing.silence).await
    };
    let client = match connect.await {
        Ok(client) => client,
        Err(e) => return e,
    };
    let can_idle = client.has("IDLE");
    let mut session = Session {
        ctx,
        memory,
        client,
        boxes: Vec::new(),
        relist: Instant::now(),
        can_idle,
    };
    let end = match session.work().await {
        Ok(never) => match never {},
        Err(e) => e,
    };
    if matches!(end, Fail::Fatal(_)) {
        session.client.logout().await;
    }
    end
}

impl Session<'_> {
    async fn work(&mut self) -> Res<std::convert::Infallible> {
        self.memory.set_status(self.ctx, "syncing", None).await?;
        self.list().await?;
        self.replay().await?;
        loop {
            let now = Instant::now();
            if self.ctx.kick.take_sync() {
                self.memory.set_status(self.ctx, "syncing", None).await?;
                self.relist = now;
                self.boxes.iter_mut().for_each(|b| b.due = now);
            }
            if self.ctx.kick.take_ops() {
                self.replay().await?;
            }
            if self.ctx.kick.sent.swap(false, Ordering::SeqCst) {
                self.hurry(&[FolderRole::Sent]);
            }
            // `now` is from before the question and would never be late enough.
            let draft = self.next_draft().await?;
            if draft.is_some_and(|at| at <= Instant::now()) {
                self.prepare_drafts(now).await?;
            }
            // The inbox comes first in the list, so it is never kept waiting.
            if let Some(i) = self.boxes.iter().position(|b| b.due <= now) {
                self.visit(i).await?;
                continue;
            }
            if self.relist <= now {
                self.list().await?;
                continue;
            }
            self.settled().await?;
            if let Some(i) = self
                .boxes
                .iter()
                .position(|b| !b.backfilled && b.failed.is_none())
            {
                if let Err(e) = self.backfill(i).await {
                    self.set_aside(i, e)?;
                }
                self.rest(false, Instant::now() + self.ctx.timing.pause)
                    .await?;
                continue;
            }
            if self.learn_bulk().await? {
                self.rest(false, Instant::now() + self.ctx.timing.pause)
                    .await?;
                continue;
            }
            self.wait().await?;
        }
    }

    pub fn hurry(&mut self, roles: &[FolderRole]) {
        for mailbox in self
            .boxes
            .iter_mut()
            .filter(|b| roles.contains(&b.folder.role))
        {
            mailbox.due = Instant::now();
            mailbox.seen = None;
        }
    }

    /// A mailbox the server will not open must not hold up the others.
    fn set_aside(&mut self, i: usize, e: Fail) -> Res<()> {
        let Fail::Refused(refusal) = e else {
            return Err(e);
        };
        log::warn!(
            "account {}: mailbox {}: {}",
            self.ctx.id,
            self.boxes[i].folder.path,
            refusal.text
        );
        let mailbox = &mut self.boxes[i];
        // It may have been deleted or renamed.
        self.relist = Instant::now();
        mailbox.failed = Some(refusal.text);
        mailbox.due = Instant::now() + 2 * self.ctx.timing.others;
        Ok(())
    }

    async fn visit(&mut self, i: usize) -> Res<()> {
        match self.sync(i).await {
            Ok(()) => {
                let timing = &self.ctx.timing;
                let mailbox = &mut self.boxes[i];
                let every = if mailbox.folder.role == FolderRole::Inbox {
                    timing.inbox
                } else {
                    timing.others
                };
                let now = Instant::now();
                mailbox.failed = None;
                mailbox.synced = Some(now);
                mailbox.due = now + every;
                Ok(())
            }
            Err(e) => self.set_aside(i, e),
        }
    }

    async fn settled(&mut self) -> Res<()> {
        self.memory.healthy = true;
        let refused = self
            .boxes
            .first()
            .filter(|b| b.folder.role == FolderRole::Inbox)
            .and_then(|b| b.failed.clone());
        match refused {
            Some(text) => {
                let error =
                    Error::Server(format!("the inbox could not be opened: {text}")).to_string();
                self.memory.set_status(self.ctx, "error", Some(error)).await
            }
            None => self.memory.set_status(self.ctx, "idle", None).await,
        }
    }

    // Mailbox list

    async fn list(&mut self) -> Res<()> {
        let gmail = self.client.has("X-GM-EXT-1");
        let mut listed = folders::sort_out(self.client.list().await?, gmail);
        if !listed.iter().any(|f| f.role == FolderRole::Inbox) {
            if !self.boxes.is_empty() || listed.is_empty() {
                // INBOX always exists; do not drop folders over a broken reply.
                return Err(Fail::Lost(Error::Server(
                    "the server did not list its folders".into(),
                )));
            }
            let role = FolderRole::Inbox;
            listed.insert(
                0,
                folders::Listed {
                    path: "INBOX".into(),
                    name: "Inbox".into(),
                    role,
                    all_mail: false,
                },
            );
        }
        let id = self.ctx.id;
        let (found, new) = self
            .ctx
            .db(move |s| {
                let before = opentelex_core::MailAccess::folders(s)?;
                let before: HashSet<i64> = before
                    .iter()
                    .filter(|f| f.account_id == id)
                    .map(|f| f.id)
                    .collect();
                let mut found = Vec::new();
                for f in &listed {
                    found.push((s.upsert_folder(id, &f.path, &f.name, f.role)?, f.all_mail));
                }
                let paths: Vec<String> = listed.into_iter().map(|f| f.path).collect();
                s.retain_folders(id, &paths)?;
                let after: HashSet<i64> = found.iter().map(|(f, _)| f.id).collect();
                Ok((found, before != after))
            })
            .await?;
        if new {
            self.ctx.out.accounts();
            self.ctx.out.mail();
        }
        let now = Instant::now();
        let mut old: HashMap<i64, Mailbox> =
            self.boxes.drain(..).map(|b| (b.folder.id, b)).collect();
        for (folder, all_mail) in found {
            let mailbox = match old.remove(&folder.id) {
                Some(known) => Mailbox {
                    folder,
                    all_mail,
                    ..known
                },
                None => Mailbox {
                    folder,
                    all_mail,
                    due: now,
                    synced: None,
                    failed: None,
                    seen: None,
                    full_scan: None,
                    older: None,
                    headers: None,
                    backfilled: false,
                },
            };
            self.boxes.push(mailbox);
        }
        self.relist = now + self.ctx.timing.relist;
        Ok(())
    }

    // One mailbox

    pub fn is_open(&self, i: usize) -> bool {
        self.client
            .selected
            .as_ref()
            .is_some_and(|s| s.path == self.boxes[i].folder.path)
    }

    /// Selects a mailbox. True when its UIDs had changed their meaning and
    /// everything known about it was thrown away.
    pub async fn open(&mut self, i: usize) -> Res<(Selected, FolderState, bool)> {
        let folder = self.boxes[i].folder.clone();
        let selected = self.client.select(&folder.path).await?;
        let folder_id = folder.id;
        let mut state = self.ctx.db(move |s| s.folder_state(folder_id)).await?;
        let validity = selected.uid_validity.unwrap_or(state.uid_validity.max(1));
        let mut reset = false;
        if state.uid_validity != 0 && state.uid_validity != validity {
            log::info!(
                "account {}: mailbox {} was rebuilt",
                self.ctx.id,
                folder.path
            );
            self.ctx.db(move |s| s.reset_folder(folder_id)).await?;
            self.memory.strikes.retain(|(f, _), _| *f != folder_id);
            self.memory.left.retain(|(f, _), _| *f != folder_id);
            self.memory
                .copied
                .retain(|c, _| c.from != folder.path && c.to != folder.path);
            state = FolderState::default();
            reset = true;
            self.ctx.out.mail();
        }
        if state.uid_validity == 0 {
            let next = match selected.uid_next {
                Some(next) => next,
                None => self
                    .client
                    .search("ALL")
                    .await?
                    .last()
                    .map_or(1, |u| u.saturating_add(1)),
            };
            state = FolderState {
                uid_validity: validity,
                uid_next: next,
                highest_modseq: selected.modseq,
                lowest_uid: None,
                backfill_done: selected.exists == 0,
            };
            self.ctx
                .db(move |s| s.set_folder_state(folder_id, &state))
                .await?;
            let mailbox = &mut self.boxes[i];
            (mailbox.seen, mailbox.older, mailbox.full_scan) = (None, None, None);
        }
        self.boxes[i].backfilled = state.backfill_done;
        Ok((selected, state, reset))
    }

    /// Lets queued changes through during long work on a mailbox.
    pub async fn let_ops_through(&mut self, i: usize) -> Res<()> {
        if !self.ctx.kick.take_ops() {
            return Ok(());
        }
        self.replay().await?;
        if !self.is_open(i) && self.open(i).await?.2 {
            // The caller's idea of the mailbox is void; start over.
            return Err(Fail::Lost(Error::Server("a folder was rebuilt".into())));
        }
        Ok(())
    }

    async fn sync(&mut self, i: usize) -> Res<()> {
        if self.boxes[i].folder.role == FolderRole::Drafts {
            return self.sync_drafts(i).await;
        }
        let (selected, mut state, _) = self.open(i).await?;
        let folder_id = self.boxes[i].folder.id;
        let inbox = self.boxes[i].folder.role == FolderRole::Inbox;
        if state.lowest_uid.is_none() && !state.backfill_done {
            // First contact: enough to look at now, the rest later.
            for _ in 0..if inbox { 4 } else { 1 } {
                if !self.backfill(i).await? {
                    break;
                }
                self.let_ops_through(i).await?;
            }
            return Ok(());
        }
        if let Some(next) = selected.uid_next {
            // It never goes down, so ours came from a bogus reply.
            state.uid_next = state.uid_next.min(next);
        }
        let known: BTreeMap<u32, Flags> = self
            .ctx
            .db(move |s| s.uids(folder_id))
            .await?
            .into_iter()
            .collect();
        let now = Instant::now();
        let labels = if self.boxes[i].all_mail {
            selected.modseq
        } else {
            0
        };
        let seen = (selected.exists, selected.uid_next, labels);
        let same = selected.uid_next.is_some() && self.boxes[i].seen == Some(seen);
        let full_scan = self.boxes[i].full_scan.is_none_or(|at| at <= now);
        self.boxes[i].seen = None;

        // New messages, and messages that are no longer there. Older ones that
        // are missing here count as new: they were passed over, or marked as
        // deleted for a while.
        let floor = if state.backfill_done {
            0
        } else {
            state.lowest_uid.unwrap_or(state.uid_next)
        };
        let mut gone: Vec<u32> = Vec::new();
        let mut complete = true;
        if !same || full_scan {
            let there = if self.boxes[i].all_mail {
                self.search_scope(i, "1:*").await?
            } else {
                self.client.search("ALL").await?
            };
            let exists = self.client.selected.as_ref().map_or(0, |s| s.exists) as usize;
            // A truncated reply must not look like deleted mail.
            complete = if self.boxes[i].all_mail {
                !there.is_empty() || exists == 0
            } else {
                there.len() >= exists
            };
            if complete {
                gone = known
                    .keys()
                    .copied()
                    .filter(|u| there.binary_search(u).is_err())
                    .collect();
            } else {
                log::warn!("account {}: incomplete search reply", self.ctx.id);
            }
            let next = after(&there, selected.uid_next, state.uid_next);
            let mut missing: Vec<u32> = there
                .into_iter()
                .filter(|u| *u >= floor && !known.contains_key(u))
                .collect();
            missing.retain(|u| !self.memory.given_up(folder_id, *u));
            if missing.first().is_some_and(|u| *u < state.uid_next) {
                let live = self.client.search("UNDELETED").await?;
                missing.retain(|u| live.binary_search(u).is_ok());
            }
            let old = missing.partition_point(|u| *u < state.uid_next);
            let new = missing.split_off(old);
            self.fetch_new(i, new, inbox).await?;
            self.fetch_new(i, missing, false).await?;
            state.uid_next = next;
        }

        // Flags.
        let mut flags: Vec<(u32, Flags)> = Vec::new();
        let mut back: Vec<u32> = Vec::new();
        let mut changes = BTreeMap::new();
        let mut scan = selected.modseq == 0 || state.highest_modseq == 0;
        let mut refused = None;
        if !scan && selected.modseq != state.highest_modseq {
            let what = format!("(UID FLAGS) (CHANGEDSINCE {})", state.highest_modseq);
            (changes, refused) = self.client.fetch("1:*", &what).await?;
            scan = refused.is_some();
        }
        if scan {
            let window = if full_scan {
                known.len()
            } else {
                FLAG_WINDOW.min(known.len())
            };
            if let Some(first) = known.keys().rev().nth(window.saturating_sub(1)) {
                changes.extend(
                    self.client
                        .fetch(&format!("{first}:*"), "(UID FLAGS)")
                        .await?
                        .0,
                );
            }
        }
        for (uid, f) in changes.iter().filter(|(_, f)| f.flags.is_some()) {
            match (known.get(uid), f.has_flag("\\Deleted")) {
                (Some(_), true) => gone.push(*uid),
                (Some(old), false) if *old != to_flags(f) => flags.push((*uid, to_flags(f))),
                // No longer marked as deleted.
                (None, false)
                    if *uid >= floor && *uid < state.uid_next && !self.boxes[i].all_mail =>
                {
                    back.push(*uid)
                }
                _ => {}
            }
        }
        if !back.is_empty() {
            // Most of them were only just fetched above.
            let known = self.ctx.db(move |s| s.uids(folder_id)).await?;
            back.retain(|u| known.binary_search_by_key(u, |(k, _)| *k).is_err());
            back.retain(|u| !self.memory.given_up(folder_id, *u));
            self.fetch_new(i, back, false).await?;
        }
        if refused.is_none() {
            state.highest_modseq = selected.modseq;
        }

        let elsewhere = inbox && !gone.is_empty();
        let changed = self
            .ctx
            .db(move |s| {
                let mut changed = !gone.is_empty();
                if changed {
                    s.remove_uids(folder_id, &gone)?;
                }
                if !flags.is_empty() {
                    changed |= s.sync_flags(folder_id, &flags)?;
                }
                s.set_folder_state(folder_id, &state)?;
                Ok(changed)
            })
            .await?;
        if changed {
            self.ctx.out.mail();
        }
        if elsewhere {
            // Most likely filed or deleted by another client.
            self.hurry(&[FolderRole::Archive, FolderRole::Trash]);
        }
        let mailbox = &mut self.boxes[i];
        mailbox.seen = complete.then_some(seen);
        if full_scan {
            mailbox.full_scan = Some(now + self.ctx.timing.full_scan);
            // Mail that was moved here in the meantime may have been missed.
            mailbox.headers = None;
        }
        Ok(())
    }

    /// The messages in a UID range that belong to a mailbox.
    async fn search_scope(&mut self, i: usize, range: &str) -> Res<Vec<u32>> {
        if self.boxes[i].all_mail {
            // The inbox, Sent and Drafts are synced as folders of their own;
            // here they would only be downloaded and listed a second time. The
            // label for drafts is documented with and without an s.
            let labels = ["Inbox", "Sent", "Draft", "Drafts"]
                .map(|l| format!(" NOT X-GM-LABELS \"\\\\{l}\""));
            match self
                .client
                .search(&format!("UID {range} UNDELETED UNDRAFT{}", labels.concat()))
                .await
            {
                Err(Fail::Refused(r)) => {
                    log::warn!("account {}: label search: {}", self.ctx.id, r.text)
                }
                other => return other,
            }
        }
        self.client.search(&format!("UID {range}")).await
    }

    async fn fetch_new(&mut self, i: usize, uids: Vec<u32>, announce: bool) -> Res<()> {
        let mut uids = uids;
        uids.sort_unstable_by(|a, b| b.cmp(a));
        for batch in uids.chunks(BATCH) {
            self.fetch_batch(i, batch, announce).await?;
            self.let_ops_through(i).await?;
        }
        Ok(())
    }

    /// Fetches the next batch of older mail. False when there is none left.
    async fn backfill(&mut self, i: usize) -> Res<bool> {
        if self.boxes[i].folder.role == FolderRole::Drafts {
            // Always looked at as a whole.
            self.boxes[i].backfilled = true;
            return Ok(false);
        }
        if !self.is_open(i) {
            self.open(i).await?;
        }
        let folder_id = self.boxes[i].folder.id;
        let mut state = self.ctx.db(move |s| s.folder_state(folder_id)).await?;
        if !state.backfill_done {
            let below = state.lowest_uid.unwrap_or(state.uid_next);
            let mut older = match self.boxes[i].older.take() {
                Some(older) => older,
                None if below <= 1 => Vec::new(),
                None => {
                    let mut found = self.search_scope(i, &format!("1:{}", below - 1)).await?;
                    found.retain(|u| *u < below);
                    // Stored, but the state was not saved before a crash.
                    let known = self.ctx.db(move |s| s.uids(folder_id)).await?;
                    let known: HashSet<u32> = known.into_iter().map(|(u, _)| u).collect();
                    found.retain(|u| !known.contains(u));
                    found
                }
            };
            let mut batch = older.split_off(older.len().saturating_sub(BATCH));
            batch.reverse();
            if let Some(lowest) = batch.last() {
                self.fetch_batch(i, &batch, false).await?;
                state.lowest_uid = Some(*lowest);
            }
            state.backfill_done = older.is_empty();
            self.ctx
                .db(move |s| s.set_folder_state(folder_id, &state))
                .await?;
            self.boxes[i].older = Some(older);
        }
        self.boxes[i].backfilled = state.backfill_done;
        Ok(!state.backfill_done)
    }

    /// Mail stored by an earlier version lacks what its headers say about
    /// lists. Asks for the next batch of them, once everything else is done.
    /// Nothing is marked, moved or downloaded again, and what is known is
    /// saved after every batch, so this can stop and go on at any time. False
    /// when there is nothing left to ask.
    async fn learn_bulk(&mut self) -> Res<bool> {
        for i in 0..self.boxes.len() {
            let (folder_id, below) = (self.boxes[i].folder.id, self.boxes[i].headers);
            if self.boxes[i].failed.is_some() || below == Some(0) {
                continue;
            }
            let uids = self
                .ctx
                .db(move |s| s.unknown_bulk(folder_id, below, HEADERS))
                .await?;
            let Some(lowest) = uids.last().copied() else {
                self.boxes[i].headers = Some(0);
                continue;
            };
            if !self.is_open(i) {
                match self.open(i).await {
                    // Its messages were thrown away and are read anew.
                    Ok((_, _, true)) => return Ok(true),
                    Ok(_) => {}
                    Err(e) => {
                        self.set_aside(i, e)?;
                        return Ok(true);
                    }
                }
            }
            let mut found = Vec::new();
            let mut below = lowest;
            for set in sets(&uids) {
                let what = "(UID BODY.PEEK[HEADER.FIELDS (LIST-UNSUBSCRIBE LIST-ID PRECEDENCE)])";
                let (part, refusal) = self.client.fetch(&set, what).await?;
                for (uid, mut fetched) in part {
                    if let Some((_, Body::Data(header))) = fetched.bodies.pop()
                        && uids.contains(&uid)
                    {
                        found.push((uid, opentelex_mime::parse(&header).bulk));
                    }
                }
                if let Some(refusal) = refusal {
                    log::warn!("account {}: headers: {}", self.ctx.id, refusal.text);
                    // Not worth insisting. The next full scan tries again.
                    below = 0;
                    break;
                }
            }
            self.boxes[i].headers = Some(below);
            self.ctx.db(move |s| s.set_bulk(folder_id, &found)).await?;
            return Ok(true);
        }
        Ok(false)
    }

    // Waiting

    async fn wait(&mut self) -> Res<()> {
        let now = Instant::now();
        let mut idle = self.can_idle
            && self.boxes[0].folder.role == FolderRole::Inbox
            && self.boxes[0].failed.is_none();
        if idle && (!self.is_open(0) || self.client.changed) {
            // Look before listening, but not in a tight loop on a chatty server.
            let earliest = self.boxes[0]
                .synced
                .map_or(now, |at| at + Duration::from_secs(1));
            self.boxes[0].due = earliest;
            return self.rest(false, earliest).await;
        }
        let due = self
            .boxes
            .iter()
            .skip(usize::from(idle))
            .map(|b| b.due)
            .chain([self.relist])
            .min();
        let until = due.unwrap_or(now).min(now + self.ctx.timing.idle);
        if idle && !self.client.idle().await? {
            self.can_idle = false;
            idle = false;
        }
        self.rest(idle, until).await
    }

    /// Ends early when something happens. Leaves IDLE before returning.
    async fn rest(&mut self, idle: bool, until: Instant) -> Res<()> {
        let ctx = self.ctx;
        let mut watch = SleepWatch::new();
        let mut slept = false;
        let mut draft = self.next_draft().await?;
        while !slept {
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(Fail::Cancelled),
                event = self.client.idle_event(), if idle => {
                    event?;
                    break;
                }
                _ = ctx.kick.notify.notified() => {
                    // Any write to the store asks to look for changes to replay.
                    // That alone is no reason to leave IDLE.
                    if !ctx.kick.urgent() {
                        if !ctx.kick.take_ops() || ctx.due_ops().await?.is_empty() {
                            draft = self.next_draft().await?;
                            continue;
                        }
                        ctx.kick.ops();
                    }
                    break;
                }
                _ = tokio::time::sleep_until(until) => break,
                _ = tokio::time::sleep_until(draft.unwrap_or(until)), if draft.is_some() => break,
                _ = tokio::time::sleep(Duration::from_secs(5)) => slept = watch.slept(),
            }
        }
        // After a sleep the connection is probably dead; find out quickly.
        let patience = Duration::from_secs(if slept { 5 } else { 20 });
        if idle {
            if self.client.changed {
                // Several changes tend to come together.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            self.client.idle_done(patience).await?;
            let now = Instant::now();
            self.boxes[0].due = if self.client.changed {
                now
            } else {
                now + ctx.timing.inbox
            };
        } else if slept {
            self.client.noop(patience).await?;
        }
        if slept {
            let now = Instant::now();
            self.boxes.iter_mut().for_each(|b| b.due = now);
        }
        Ok(())
    }
}

fn after(found: &[u32], announced: Option<u32>, before: u32) -> u32 {
    let last = found.last().map_or(0, |u| u.saturating_add(1));
    last.max(announced.unwrap_or(0)).max(before)
}

pub fn to_flags(f: &Fetch) -> Flags {
    Flags {
        seen: f.has_flag("\\Seen"),
        flagged: f.has_flag("\\Flagged"),
    }
}

pub fn refusal(text: &str) -> Fail {
    Fail::Refused(Refusal {
        bad: false,
        code: None,
        text: text.into(),
    })
}
