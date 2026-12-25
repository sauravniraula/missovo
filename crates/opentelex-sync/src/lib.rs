//! IMAP sync, queued changes and the outbox loop.

mod client;
mod conn;
mod drafts;
mod engine;
mod fetch;
mod folders;
mod ops;
mod outbox;
mod session;
#[cfg(test)]
mod tests;
mod wire;

use std::sync::Arc;
use std::time::Duration;

use opentelex_auth::Auth;
use opentelex_core::models::{FolderRole, ServerSettings};
use opentelex_core::store::Store;
use opentelex_core::{Credential, Error, Result};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub enum Event {
    MailChanged,
    AccountsChanged,
    OutboxChanged,
    /// Unread messages that just arrived in an inbox, not from a first sync.
    NewMail {
        account_id: i64,
        message_ids: Vec<i64>,
    },
}

pub type Events = Arc<dyn Fn(Event) + Send + Sync>;

/// Connects and signs in without changing anything.
pub async fn verify(server: &ServerSettings, credential: &Credential) -> Result<()> {
    let check = async {
        let mut client =
            client::Client::connect(server, &CancellationToken::new(), Duration::from_secs(20))
                .await?;
        client.login(&server.username, credential).await?;
        client.logout().await;
        Ok::<_, client::Fail>(())
    };
    match tokio::time::timeout(Duration::from_secs(60), check).await {
        Ok(done) => done.map_err(Error::from),
        Err(_) => Err(Error::Network("the server took too long".into())),
    }
}

/// One task per account plus one for the outbox and snoozes. Cheap to clone.
/// Dropping the last clone stops the tasks without waiting for them.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<engine::Inner>,
}

impl Engine {
    /// Must be called inside a Tokio runtime.
    pub fn start(store: Arc<Store>, auth: Auth, events: Events) -> Engine {
        Engine {
            inner: Arc::new(engine::Inner::start(
                store,
                Arc::new(auth),
                events,
                session::Timing::default(),
            )),
        }
    }

    /// For an account that is already running this is the same as `sync_now`,
    /// so call it after signing in again.
    pub fn add_account(&self, id: i64) {
        self.inner.add_account(id);
    }

    /// Returns once the account's task has stopped writing.
    pub async fn remove_account(&self, id: i64) {
        self.inner.remove_account(id).await;
    }

    /// Makes sure that the account has a folder for this role, which is created
    /// on the server if necessary. The error says what is missing.
    pub async fn prepare_folder(&self, account_id: i64, role: FolderRole) -> Result<()> {
        self.inner.prepare_folder(account_id, role).await
    }

    /// None syncs every account.
    pub fn sync_now(&self, account_id: Option<i64>) {
        self.inner.sync_now(account_id);
    }

    /// Call after queueing changes or mail so they go out at once.
    pub fn wake(&self) {
        self.inner.wake();
    }

    pub async fn stop(&self) {
        self.inner.stop().await;
    }
}
