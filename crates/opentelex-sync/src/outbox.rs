//! Work that is not tied to an IMAP session: sending queued mail, ending
//! snoozes and noticing what other processes put in the store.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use opentelex_core::models::{Account, Draft, FolderRole, Message, OutboxItem};
use opentelex_core::store::Store;
use opentelex_core::{Credential, Error, MailAccess, Result};
use opentelex_mime::Outgoing;
use opentelex_smtp::SendError;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::client::{Client, Fail, Res};
use crate::engine::{Entry, Shared, backoff};
use crate::session::{db, sign_in, unix_now};

/// With an hour between later tries this is about a day.
const MAX_ATTEMPTS: i64 = 30;
/// How long a message on its way out may hold up quitting.
const GRACE: Duration = Duration::from_secs(20);
/// Seconds after which a message that is still in line is queued again. The
/// store takes a claim for abandoned after 30 minutes, and sending takes time.
const MAX_WAIT: i64 = 15 * 60;
/// Everything is looked at this often even when nothing seems to have changed.
const SWEEP: Duration = Duration::from_secs(15);

/// What the UI shows of an outbox item, to notice changes.
type Shown = Vec<(i64, i64, i64, Option<String>)>;

pub async fn housekeeping(shared: Arc<Shared>) {
    let mut counter = None;
    let mut shown: Option<Shown> = None;
    let mut next_send = None;
    let mut sweep = Instant::now();
    loop {
        let now = unix_now();
        let count = db(&shared.store, |s| s.change_counter()).await.ok();
        let changed = count != counter;
        counter = count;
        match db(&shared.store, move |s| s.wake_snoozed(now)).await {
            Ok(woken) if woken.is_empty() => {}
            Ok(_) => shared.out.mail(),
            Err(e) => log::error!("snoozes: {e}"),
        }
        let due = next_send.is_some_and(|at| at <= now);
        if changed || due || sweep <= Instant::now() {
            sweep = Instant::now() + SWEEP;
            match look(&shared, now, &mut shown).await {
                Ok(next) => next_send = next,
                Err(e) => log::error!("housekeeping: {e}"),
            }
        }
        if changed {
            // Possibly the work of another process. Merged with our own events.
            shared.out.mail();
        }
        tokio::select! {
            biased;
            _ = shared.cancel.cancelled() => return,
            _ = shared.woken.notified() => sweep = Instant::now(),
            _ = tokio::time::sleep(shared.timing.tick) => {}
        }
    }
}

/// Returns when the next queued mail is due.
async fn look(shared: &Arc<Shared>, now: i64, shown: &mut Option<Shown>) -> Result<Option<i64>> {
    for entry in shared.entries() {
        entry.kick.ops();
    }

    let mut items = db(&shared.store, Store::outbox).await?;
    if items.iter().any(|i| i.send_at <= now) {
        let mut accounts: BTreeMap<i64, Vec<OutboxItem>> = BTreeMap::new();
        for item in db(&shared.store, move |s| s.claim_sends(now)).await? {
            accounts
                .entry(item.draft.account_id)
                .or_default()
                .push(item);
        }
        for (account, items) in accounts {
            dispatch(shared, account, now, items).await?;
        }
        items = db(&shared.store, Store::outbox).await?;
    }
    let next = items.iter().map(|i| i.send_at).filter(|at| *at > now).min();
    let current: Shown = items
        .into_iter()
        .map(|i| (i.id, i.send_at, i.attempts, i.last_error))
        .collect();
    if shown.as_ref().is_some_and(|s| *s != current) {
        shared.out.outbox();
    }
    *shown = Some(current);
    Ok(next)
}

async fn dispatch(
    shared: &Arc<Shared>,
    account: i64,
    now: i64,
    items: Vec<OutboxItem>,
) -> Result<()> {
    let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
    if !shared.spawn(account, |entry| deliver(shared.clone(), entry, now, items)) {
        // Shutting down, or the account is only just being set up.
        for id in ids {
            put_back(shared, id, 30).await?;
        }
    }
    Ok(())
}

/// Undoes a claim. Nothing was sent.
async fn put_back(shared: &Shared, id: i64, wait: i64) -> Result<()> {
    db(&shared.store, move |s| {
        s.fail_send(id, "Not sent yet", Some(unix_now() + wait))
    })
    .await
}

/// An outbox item and when it was claimed.
#[derive(Clone, Copy)]
struct Claim {
    id: i64,
    at: i64,
}

struct Prepared {
    account: Account,
    outgoing: Outgoing,
    parent: Option<Message>,
}

fn prepare(store: &Store, item: &OutboxItem) -> Result<Prepared> {
    let account = store.account(item.draft.account_id)?;
    let draft = &item.draft;
    let (parent, references) = conversation(store, draft);
    let original = match draft.formatted {
        true => store.draft_upload(draft.id)?.original,
        false => None,
    };
    let outgoing = match original {
        Some(path) => {
            let original = std::fs::read(path).map_err(|e| Error::Storage(e.to_string()))?;
            opentelex_mime::build_formatted(
                draft,
                &account,
                parent.as_ref(),
                &references,
                &original,
            )?
        }
        None => opentelex_mime::build(draft, &account, parent.as_ref(), &references)?,
    };
    Ok(Prepared {
        account,
        outgoing,
        parent,
    })
}

/// The message a draft answers and the ids of those before it, oldest first.
/// When that message is not here, its id is the only one.
pub fn conversation(store: &Store, draft: &Draft) -> (Option<Message>, Vec<String>) {
    let Some(parent) = draft.in_reply_to.and_then(|id| store.message(id).ok()) else {
        let upload = store.draft_upload(draft.id).ok();
        let id = upload.and_then(|u| u.reply_message);
        return (None, id.into_iter().collect());
    };
    let thread = store.thread(parent.thread_id).map(|t| t.messages);
    let before = thread.unwrap_or_default().into_iter();
    let before = before
        .take_while(|m| m.id != parent.id)
        .map(|m| m.message_id)
        .collect();
    (Some(parent), before)
}

/// Sends mail of one account in the order in which it was queued.
async fn deliver(shared: Arc<Shared>, entry: Arc<Entry>, claimed_at: i64, items: Vec<OutboxItem>) {
    let _turn = entry.sending.lock().await;
    for item in items {
        if let Some(sent) = deliver_one(
            &shared,
            &entry,
            Claim {
                id: item.id,
                at: claimed_at,
            },
            item,
        )
        .await
        {
            // The next message need not wait for this. Whoever stops the
            // account waits for the current task, so for this one as well.
            entry
                .tasks
                .spawn(file_or_stop(shared.clone(), entry.clone(), sent));
        }
        shared.out.outbox();
    }
}

async fn deliver_one(
    shared: &Shared,
    entry: &Entry,
    claim: Claim,
    item: OutboxItem,
) -> Option<Prepared> {
    let id = item.id;
    let attempts = item.attempts;
    let store = &shared.store;
    let result = match db(store, move |s| prepare(s, &item)).await {
        Ok(prepared) => transmit(shared, entry, claim, &prepared)
            .await
            .map(|()| prepared),
        Err(e) => Err(Unsent::Failed(SendError::Final(e))),
    };
    let done = match result {
        Ok(prepared) => {
            // First of all, so that whatever goes wrong next it is never sent twice.
            finish(store, id).await;
            return Some(prepared);
        }
        Err(Unsent::NotOurs) => Ok(()),
        Err(Unsent::Stopped) => put_back(shared, id, 0).await,
        Err(Unsent::Failed(SendError::Retry(e))) => {
            let wait = backoff(
                Duration::from_secs(30),
                Duration::from_secs(3600),
                attempts.clamp(0, 30) as u32,
            );
            let retry = (attempts < MAX_ATTEMPTS).then(|| unix_now() + wait.as_secs() as i64);
            db(store, move |s| s.fail_send(id, &e.to_string(), retry)).await
        }
        Err(Unsent::Failed(SendError::Final(e))) => {
            db(store, move |s| s.fail_send(id, &e.to_string(), None)).await
        }
    };
    if let Err(e) = done {
        log::error!("outbox: {e}");
    }
    None
}

async fn file_or_stop(shared: Arc<Shared>, entry: Arc<Entry>, sent: Prepared) {
    tokio::select! {
        _ = file(&shared, &entry, &sent) => {}
        _ = grace(&entry.cancel) => log::warn!("account {}: stopped before filing a sent message", entry.id),
    }
}

enum Unsent {
    /// Put back in the queue.
    Stopped,
    /// While it waited its turn it was taken back or given up on.
    NotOurs,
    Failed(SendError),
}

/// Ends some time after the account was told to stop.
async fn grace(cancel: &CancellationToken) {
    cancel.cancelled().await;
    tokio::time::sleep(GRACE).await;
}

async fn transmit(
    shared: &Shared,
    entry: &Entry,
    claim: Claim,
    p: &Prepared,
) -> std::result::Result<(), Unsent> {
    let mut refreshed = false;
    loop {
        if entry.cancel.is_cancelled() {
            return Err(Unsent::Stopped);
        }
        let credential = tokio::select! {
            c = shared.credentials.credential(&p.account) => c,
            _ = grace(&entry.cancel) => return Err(Unsent::Stopped),
        };
        let credential = credential.map_err(|e| {
            Unsent::Failed(if matches!(e, Error::Network(_)) {
                SendError::Retry(e)
            } else {
                SendError::Final(e)
            })
        })?;
        if entry.cancel.is_cancelled() {
            return Err(Unsent::Stopped);
        }
        if unix_now() - claim.at > MAX_WAIT {
            return Err(Unsent::Stopped);
        }
        // Right before sending: while it waited in line the store may have
        // given up on it, or the user may have taken it back.
        match db(&shared.store, move |s| s.renew_claim(claim.id)).await {
            Ok(true) => {}
            Ok(false) => return Err(Unsent::NotOurs),
            Err(e) => return Err(Unsent::Failed(SendError::Retry(e))),
        }
        let out = &p.outgoing;
        let sent = tokio::select! {
            r = opentelex_smtp::send(&p.account.server, &credential, &out.sender, &out.recipients, &out.raw) => r,
            _ = grace(&entry.cancel) => Err(SendError::Final(Error::Network(
                "sending was interrupted; look for the message in Sent before trying again".into(),
            ))),
        };
        match sent {
            Err(SendError::Final(Error::Auth(_)))
                if !refreshed && matches!(credential, Credential::Bearer(_)) =>
            {
                shared.credentials.invalidate(p.account.id);
                refreshed = true;
            }
            other => return other.map_err(Unsent::Failed),
        }
    }
}

/// If this never succeeds the item stays claimed, which also keeps it from
/// being sent again.
async fn finish(store: &Arc<Store>, id: i64) {
    for n in 1..=5 {
        match db(store, move |s| s.finish_send(id)).await {
            Ok(()) | Err(Error::NotFound(_)) => return,
            Err(e) => log::error!("a sent message is still in the outbox: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(n)).await;
    }
}

// The copy in Sent

/// These put a copy in Sent themselves.
fn keeps_copies(account: &Account) -> bool {
    let host = account.server.smtp.host.to_ascii_lowercase();
    ["gmail", "outlook"].contains(&account.server.provider.as_str())
        || [
            "gmail.com",
            "googlemail.com",
            "office365.com",
            "outlook.com",
        ]
        .iter()
        .any(|h| {
            host.strip_suffix(h)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

/// Best effort: the message has been sent whatever happens here.
async fn file(shared: &Shared, entry: &Entry, p: &Prepared) {
    let mut filed = keeps_copies(&p.account);
    let mut answered = p.parent.is_none();
    if filed {
        // Give the provider a moment to do it.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    for n in 0..4 {
        if filed && answered {
            break;
        }
        match file_once(shared, p, &mut filed, &mut answered).await {
            Ok(()) => break,
            Err(Fail::Lost(e)) => log::warn!("account {}: filing a sent message: {e}", entry.id),
            Err(e) => {
                log::warn!(
                    "account {}: filing a sent message: {}",
                    entry.id,
                    Error::from(e)
                );
                break;
            }
        }
        tokio::select! {
            _ = entry.cancel.cancelled() => break,
            _ = tokio::time::sleep(backoff(Duration::from_secs(5), Duration::from_secs(60), n)) => {}
        }
    }
    entry.kick.sent();
}

async fn file_once(
    shared: &Shared,
    p: &Prepared,
    filed: &mut bool,
    answered: &mut bool,
) -> Res<()> {
    let id = p.account.id;
    let folders = db(&shared.store, |s| s.folders()).await?;
    let mut client = sign_in(
        &*shared.credentials,
        &p.account,
        &CancellationToken::new(),
        shared.timing.silence,
    )
    .await?;
    if !*filed {
        let sent = folders
            .iter()
            .find(|f| f.account_id == id && f.role == FolderRole::Sent)
            .map(|f| f.path.clone());
        let sent = match sent {
            Some(path) => path,
            None => client.role_folder(FolderRole::Sent).await?,
        };
        // From an earlier try, or because this provider files copies too.
        if !has_copy(&mut client, &sent, &p.outgoing.message_id).await? {
            client.append(&sent, "\\Seen", &p.outgoing.raw).await?;
        }
        *filed = true;
    }
    if let Some(parent) = p.parent.as_ref().filter(|_| !*answered) {
        *answered = true;
        if let Some(folder) = folders.iter().find(|f| f.id == parent.folder_id) {
            match mark_answered(&mut client, &folder.path, &parent.message_id).await {
                // Nice to have.
                Err(Fail::Refused(_)) => {}
                other => other?,
            }
        }
    }
    client.logout().await;
    Ok(())
}

async fn has_copy(client: &mut Client, path: &str, message_id: &str) -> Res<bool> {
    match client.select(path).await {
        // Leave it to APPEND to find out what is wrong.
        Err(Fail::Refused(_)) => return Ok(false),
        other => other?,
    };
    Ok(!client.find_message_id(message_id).await?.is_empty())
}

async fn mark_answered(client: &mut Client, path: &str, message_id: &str) -> Res<()> {
    client.select(path).await?;
    let found = client.find_message_id(message_id).await?;
    client.store_flags(&found, true, "\\Answered").await
}
