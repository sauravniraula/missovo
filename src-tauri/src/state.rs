//! Everything the commands share, built once at startup.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use opentelex_auth::{Auth, Keychain};
use opentelex_core::Secrets;
use opentelex_core::store::Store;
use opentelex_mcp::McpServer;
use opentelex_sync::{Engine, Event};
use tauri::{AppHandle, Emitter, Runtime};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::host::{Host, Manners};
use crate::staged;

/// What a command returns. The error is shown to the user as it is.
pub type Reply<T> = Result<T, String>;

pub struct AppState {
    store: Arc<Store>,
    pub auth: Auth,
    pub engine: Engine,
    pub mcp: McpServer,
    events: UnboundedSender<Event>,
    /// Held while accounts are added, repaired or removed.
    pub accounts: Mutex<()>,
    /// Held while a confirmation is on screen, so there is only ever one.
    pub dialog: Arc<Mutex<()>>,
    /// Limits what connected apps can ask of the user.
    pub manners: Manners,
    /// Where copies of attached files are kept, see `staged`.
    pub staged: PathBuf,
    /// Held while a connected app's browser sign-in waits for the user.
    pub sign_in: Arc<Mutex<()>>,
}

impl AppState {
    /// Opens the store and starts syncing. Must run inside a Tokio runtime.
    pub fn start<R: Runtime>(
        app: &AppHandle<R>,
        database: &Path,
        secrets: Arc<dyn Secrets>,
    ) -> opentelex_core::Result<(Self, UnboundedReceiver<Event>)> {
        let store = Arc::new(Store::open(database)?);
        let auth = Auth::new(store.clone(), secrets);
        let (events, receiver) = unbounded_channel();
        let sink = events.clone();
        let engine = Engine::start(
            store.clone(),
            auth.clone(),
            Arc::new(move |event| {
                // Fails only while the app is shutting down.
                let _ = sink.send(event);
            }),
        );
        // Its tools write to the store directly. The engine watches the store,
        // sends their work out and reports the change.
        let mcp = McpServer::new(store.clone(), Arc::new(Host(app.clone())));
        let staged = store.staged_dir();
        let state = Self {
            store,
            auth,
            engine,
            mcp,
            events,
            accounts: Mutex::default(),
            dialog: Arc::default(),
            manners: Manners::default(),
            staged,
            sign_in: Arc::default(),
        };
        Ok((state, receiver))
    }

    /// Runs a storage call on a blocking thread, so the interface never waits.
    pub async fn store<T, F>(&self, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> opentelex_core::Result<T> + Send + 'static,
    {
        let store = self.store.clone();
        blocking(move || work(&store)).await
    }

    /// The same for keychain calls.
    pub async fn auth<T, F>(&self, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(&Auth) -> opentelex_core::Result<T> + Send + 'static,
    {
        let auth = self.auth.clone();
        blocking(move || work(&auth)).await
    }

    /// Deletes staged files older than `age` that no draft needs, after `wait`.
    pub fn sweep_staged(&self, wait: Duration, age: Duration) {
        let (store, folder) = (self.store.clone(), self.staged.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Err(e) = blocking(move || staged::sweep(&store, &folder, age)).await {
                tracing::warn!("could not tidy up staged files: {e}");
            }
        });
    }

    /// The server, a connected app or a request to connect is different now.
    pub fn mcp_changed<R: Runtime>(&self, app: &AppHandle<R>) {
        if let Err(e) = app.emit("mcp:changed", ()) {
            tracing::warn!("could not send mcp:changed: {e}");
        }
    }

    /// Tells the interface about a change made by a command.
    pub fn changed(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

pub async fn blocking<T, E, F>(work: F) -> Reply<T>
where
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
    F: FnOnce() -> Result<T, E> + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(e) => {
            tracing::error!("background work failed: {e}");
            Err("Something went wrong. Please try again.".into())
        }
    }
}

/// The OS keychain. Debug builds can use a plain file for automated runs.
pub fn secrets() -> Arc<dyn Secrets> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("OPENTELEX_INSECURE_FILE_SECRETS") {
        tracing::warn!("secrets are kept in a plain file, not in the keychain");
        return Arc::new(crate::file_secrets::FileSecrets::new(path.into()));
    }
    Arc::new(Keychain)
}
