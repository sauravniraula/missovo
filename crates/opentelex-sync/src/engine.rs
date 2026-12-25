//! Starts, stops and restarts the tasks, and passes events on to the app.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use opentelex_core::models::FolderRole;
use opentelex_core::store::Store;
use opentelex_core::{Error, MailAccess, Result};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::client::Fail;
use crate::session::{
    self, Credentials, Ctx, Kick, Memory, SleepWatch, Timing, db, refusal, sign_in,
};
use crate::{Event, Events, folders, outbox};

/// Events of one kind closer together than this are merged.
const QUIET: Duration = Duration::from_millis(500);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `first` doubled `n` times, up to `max`, give or take a quarter.
pub fn backoff(first: Duration, max: Duration, n: u32) -> Duration {
    let wait = first.saturating_mul(1 << n.min(20)).min(max);
    let random = RandomState::new().hash_one(n) % 1000;
    wait.mul_f64(0.75 + random as f64 / 2000.0)
}

// Events

#[derive(Default)]
struct Waiting {
    mail: bool,
    accounts: bool,
    outbox: bool,
    new: BTreeMap<i64, Vec<i64>>,
}

/// Collects events and hands them out at a pace the UI can follow.
#[derive(Clone, Default)]
pub struct Emitter(Arc<(Mutex<Waiting>, Notify)>);

impl Emitter {
    fn add(&self, change: impl FnOnce(&mut Waiting)) {
        change(&mut lock(&self.0.0));
        self.0.1.notify_one();
    }
    pub fn mail(&self) {
        self.add(|w| w.mail = true);
    }
    pub fn accounts(&self) {
        self.add(|w| w.accounts = true);
    }
    pub fn outbox(&self) {
        self.add(|w| w.outbox = true);
    }
    pub fn new_mail(&self, account: i64, ids: Vec<i64>) {
        self.add(|w| w.new.entry(account).or_default().extend(ids));
    }

    fn flush(&self, events: &Events) {
        let waiting = std::mem::take(&mut *lock(&self.0.0));
        if waiting.accounts {
            events(Event::AccountsChanged);
        }
        if waiting.mail {
            events(Event::MailChanged);
        }
        if waiting.outbox {
            events(Event::OutboxChanged);
        }
        for (account_id, message_ids) in waiting.new {
            events(Event::NewMail {
                account_id,
                message_ids,
            });
        }
    }

    /// The first event goes out at once, those that follow it together.
    async fn pump(self, events: Events, stop: CancellationToken) {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = self.0.1.notified() => {}
            }
            self.flush(&events);
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(QUIET) => {}
            }
        }
        self.flush(&events);
    }
}

// Tasks

/// One running account.
pub struct Entry {
    pub id: i64,
    pub cancel: CancellationToken,
    pub kick: Arc<Kick>,
    /// The sync task and any mail being sent.
    pub tasks: TaskTracker,
    /// Mail of one account goes out in order.
    pub sending: tokio::sync::Mutex<()>,
}

pub struct Shared {
    pub store: Arc<Store>,
    pub credentials: Arc<dyn Credentials>,
    pub out: Emitter,
    pub timing: Timing,
    pub accounts: Mutex<HashMap<i64, Arc<Entry>>>,
    /// Stops everything but the event pump.
    pub cancel: CancellationToken,
    pub woken: Notify,
    pub handle: Handle,
}

impl Shared {
    pub fn entries(&self) -> Vec<Arc<Entry>> {
        lock(&self.accounts).values().cloned().collect()
    }
    /// Runs work for an account unless it is stopping. The lock makes sure
    /// that whoever stops the account also waits for this.
    pub fn spawn<F: Future<Output = ()> + Send + 'static>(
        &self,
        id: i64,
        work: impl FnOnce(Arc<Entry>) -> F,
    ) -> bool {
        let accounts = lock(&self.accounts);
        let Some(entry) = accounts.get(&id).filter(|e| !e.cancel.is_cancelled()) else {
            return false;
        };
        entry.tasks.spawn_on(work(entry.clone()), &self.handle);
        true
    }
}

pub struct Inner {
    shared: Arc<Shared>,
    /// Housekeeping.
    tasks: TaskTracker,
    pump: TaskTracker,
    pump_stop: CancellationToken,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.cancel.cancel();
        self.pump_stop.cancel();
    }
}

impl Inner {
    pub fn start(
        store: Arc<Store>,
        credentials: Arc<dyn Credentials>,
        events: Events,
        timing: Timing,
    ) -> Inner {
        let shared = Arc::new(Shared {
            store,
            credentials,
            out: Emitter::default(),
            timing,
            accounts: Mutex::default(),
            cancel: CancellationToken::new(),
            woken: Notify::new(),
            handle: Handle::current(),
        });
        let inner = Inner {
            shared,
            tasks: TaskTracker::new(),
            pump: TaskTracker::new(),
            pump_stop: CancellationToken::new(),
        };
        inner.pump.spawn(
            inner
                .shared
                .out
                .clone()
                .pump(events, inner.pump_stop.clone()),
        );
        match inner.shared.store.accounts() {
            Ok(accounts) => accounts.iter().for_each(|a| inner.add_account(a.id)),
            Err(e) => log::error!("accounts could not be read: {e}"),
        }
        inner
            .tasks
            .spawn(outbox::housekeeping(inner.shared.clone()));
        inner
    }

    pub fn add_account(&self, id: i64) {
        let mut accounts = lock(&self.shared.accounts);
        if self.shared.cancel.is_cancelled() {
            return;
        }
        if let Some(entry) = accounts.get(&id)
            && !entry.cancel.is_cancelled()
        {
            entry.kick.sync();
            return;
        }
        let entry = Arc::new(Entry {
            id,
            cancel: self.shared.cancel.child_token(),
            kick: Arc::default(),
            tasks: TaskTracker::new(),
            sending: tokio::sync::Mutex::new(()),
        });
        let ctx = Ctx {
            id,
            store: self.shared.store.clone(),
            credentials: self.shared.credentials.clone(),
            out: self.shared.out.clone(),
            kick: entry.kick.clone(),
            cancel: entry.cancel.clone(),
            timing: self.shared.timing.clone(),
        };
        entry.tasks.spawn_on(keep_account(ctx), &self.shared.handle);
        accounts.insert(id, entry);
    }

    pub async fn remove_account(&self, id: i64) {
        let entry = {
            let accounts = lock(&self.shared.accounts);
            let Some(entry) = accounts.get(&id) else {
                return;
            };
            entry.cancel.cancel();
            entry.clone()
        };
        entry.tasks.close();
        entry.tasks.wait().await;
        let mut accounts = lock(&self.shared.accounts);
        // It may have been added again in the meantime.
        if accounts.get(&id).is_some_and(|e| Arc::ptr_eq(e, &entry)) {
            accounts.remove(&id);
        }
    }

    pub async fn prepare_folder(&self, id: i64, role: FolderRole) -> Result<()> {
        let create = async {
            let account = db(&self.shared.store, move |s| s.account(id)).await?;
            let mut client = sign_in(
                &*self.shared.credentials,
                &account,
                &self.shared.cancel,
                self.shared.timing.silence,
            )
            .await?;
            client.role_folder(role).await?;
            let gmail = client.has("X-GM-EXT-1");
            let listed = folders::sort_out(client.list().await?, gmail);
            client.logout().await;
            let Some(new) = listed.into_iter().find(|f| f.role == role) else {
                return Err(refusal("the server does not list it"));
            };
            db(&self.shared.store, move |s| {
                s.upsert_folder(id, &new.path, &new.name, new.role)
            })
            .await?;
            Ok(())
        };
        let done = match tokio::time::timeout(Duration::from_secs(30), create).await {
            Ok(done) => done.map_err(|e| match e {
                Fail::Refused(r) => r.text,
                e => Error::from(e).to_string(),
            }),
            Err(_) => Err("the server took too long".into()),
        };
        done.map_err(|reason| {
            let name = match role {
                FolderRole::Archive => "an archive",
                FolderRole::Trash => "a trash",
                _ => "this",
            };
            Error::Invalid(format!(
                "This account does not have {name} folder, and it could not be created: {reason}"
            ))
        })?;
        // The session has to learn about it before it can move mail there.
        self.sync_now(Some(id));
        self.shared.out.accounts();
        self.shared.out.mail();
        Ok(())
    }

    pub fn sync_now(&self, id: Option<i64>) {
        let entries = self.shared.entries();
        entries
            .iter()
            .filter(|e| id.is_none_or(|id| id == e.id))
            .for_each(|e| e.kick.sync());
        self.wake();
    }

    pub fn wake(&self) {
        self.shared.woken.notify_one();
    }

    pub async fn stop(&self) {
        {
            // Under the lock, so that no account slips in afterwards.
            let _accounts = lock(&self.shared.accounts);
            self.shared.cancel.cancel();
        }
        self.tasks.close();
        self.tasks.wait().await;
        for entry in self.shared.entries() {
            entry.tasks.close();
            entry.tasks.wait().await;
        }
        self.pump_stop.cancel();
        self.pump.close();
        self.pump.wait().await;
    }
}

/// Reconnects for as long as the account exists.
async fn keep_account(ctx: Ctx) {
    let mut memory = Memory::default();
    let mut failures = 0;
    loop {
        let end = session::run(&ctx, &mut memory).await;
        let error = match end {
            Fail::Cancelled => return,
            other => Error::from(other),
        };
        let id = ctx.id;
        if matches!(
            ctx.db(move |s| s.account(id)).await,
            Err(Fail::Fatal(Error::NotFound(_)))
        ) {
            return;
        }
        let first = memory.healthy;
        failures = if first { 0 } else { failures + 1 };
        log::info!("account {}: {error}", ctx.id);
        let refused = matches!(error, Error::Auth(_));
        // Connections break all the time; only a second failure is news.
        if refused || !first {
            let status = if refused { "auth" } else { "error" };
            if let Err(e) = memory
                .set_status(&ctx, status, Some(error.to_string()))
                .await
            {
                log::error!("account {}: {}", ctx.id, Error::from(e));
            }
        }
        let until = if refused {
            // Trying the same credentials again could lock the account.
            None
        } else {
            let (first, longest) = ctx.timing.retry;
            Some(Instant::now() + backoff(first, longest, failures))
        };
        if !wait_to_retry(&ctx, until).await {
            return;
        }
    }
}

/// False when the account is to stop.
async fn wait_to_retry(ctx: &Ctx, until: Option<Instant>) -> bool {
    let mut watch = SleepWatch::new();
    loop {
        if ctx.kick.take_sync() {
            return true;
        }
        let passed = async {
            match until {
                Some(until) => tokio::time::sleep_until(until).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return false,
            _ = ctx.kick.notify.notified() => {}
            _ = passed => return true,
            _ = tokio::time::sleep(Duration::from_secs(5)) => {
                if watch.slept() && until.is_some() {
                    return true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_to_a_limit() {
        let (first, max) = (Duration::from_secs(2), Duration::from_secs(300));
        for n in 0..100 {
            let wait = backoff(first, max, n);
            let ideal = Duration::from_secs(2u64.saturating_pow(n + 1)).min(max);
            assert!(
                wait >= ideal.mul_f64(0.74) && wait <= ideal.mul_f64(1.26),
                "{n}: {wait:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_becomes_few_events() {
        let seen: Arc<Mutex<Vec<Event>>> = Arc::default();
        let events: Events = {
            let seen = seen.clone();
            Arc::new(move |e| lock(&seen).push(e))
        };
        let out = Emitter::default();
        let stop = CancellationToken::new();
        let pump = tokio::spawn(out.clone().pump(events, stop.clone()));
        for n in 0..1000 {
            out.mail();
            out.new_mail(1, vec![n]);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        stop.cancel();
        pump.await.unwrap();
        let seen = lock(&seen);
        let mail = seen
            .iter()
            .filter(|e| matches!(e, Event::MailChanged))
            .count();
        assert!((2..=5).contains(&mail), "{mail}");
        let ids = seen.iter().map(|e| {
            if let Event::NewMail { message_ids, .. } = e {
                message_ids.len()
            } else {
                0
            }
        });
        assert_eq!(ids.sum::<usize>(), 1000);
    }
}
