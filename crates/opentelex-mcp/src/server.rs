//! The server's life: starting, stopping, and what Opentelex's window sees of it.

use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use opentelex_core::{Error, Result};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::oauth::{Refused, RefusedKind, Registry};
use crate::{
    AppHost, ConnectRequest, ConnectedApp, Mailbox, McpPermissions, McpServerInfo, http, redirect,
    render,
};

const DEFAULT_PORT: u16 = 47615;
const MAX_CONNECTIONS: usize = 128;
/// For the start of a request, and for a connection nobody uses.
const HEADER_LIMIT: Duration = Duration::from_secs(30);

/// Cheap to clone. Clones share one server.
#[derive(Clone)]
pub struct McpServer {
    shared: Arc<Shared>,
    /// Held while starting and stopping.
    running: Arc<tokio::sync::Mutex<Option<Running>>>,
}

struct Running {
    stop: CancellationToken,
    task: JoinHandle<()>,
}

pub struct Shared {
    pub mail: Arc<dyn Mailbox>,
    pub host: Arc<dyn AppHost>,
    info: Mutex<McpServerInfo>,
    /// Read from the store on first use.
    registry: Mutex<Option<Registry>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

impl Shared {
    pub fn info(&self) -> McpServerInfo {
        lock(&self.info).clone()
    }

    /// Never call the host from `f`: it may want to know the apps.
    pub fn registry<T>(&self, f: impl FnOnce(&mut Registry, &dyn Mailbox) -> T) -> Result<T> {
        let mut registry = lock(&self.registry);
        let registry = match &mut *registry {
            Some(registry) => registry,
            empty => empty.insert(Registry::load(&*self.mail)?),
        };
        Ok(f(registry, &*self.mail))
    }

    /// The same for requests, off the async threads because it can store.
    pub async fn oauth<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut Registry, &dyn Mailbox) -> T + Send + 'static,
    ) -> std::result::Result<T, Refused> {
        let shared = self.clone();
        match tokio::task::spawn_blocking(move || shared.registry(f)).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(Refused {
                error: "server_error",
                message: "Opentelex hit an internal error.".into(),
                kind: RefusedKind::Internal,
            }),
        }
    }
}

impl McpServer {
    pub fn new(mail: Arc<dyn Mailbox>, host: Arc<dyn AppHost>) -> Self {
        let info = McpServerInfo {
            enabled: false,
            running: false,
            url: local_url(DEFAULT_PORT),
            port: DEFAULT_PORT,
            public_url: None,
            error: None,
        };
        let shared = Shared {
            mail,
            host,
            info: Mutex::new(info),
            registry: Mutex::new(None),
        };
        Self {
            shared: Arc::new(shared),
            running: Arc::default(),
        }
    }

    /// Starts, restarts or stops to match the settings. Port trouble ends up in
    /// `info().error`; settings that can never work are an error here.
    pub async fn apply(
        &self,
        enabled: bool,
        port: u16,
        public_url: Option<String>,
    ) -> Result<McpServerInfo> {
        if port == 0 {
            return Err(Error::Invalid(
                "The port has to be between 1 and 65535.".into(),
            ));
        }
        let public_url = public_url
            .map(|url| redirect::public_origin(&url))
            .transpose()
            .map_err(Error::Invalid)?;
        let mut running = self.running.lock().await;
        let now = self.shared.info();
        if enabled && now.running && now.port == port && now.public_url == public_url {
            return Ok(now);
        }
        halt(&mut running).await;
        let mut info = McpServerInfo {
            enabled,
            running: false,
            url: local_url(port),
            port,
            public_url,
            error: None,
        };
        if enabled {
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => {
                    let stop = CancellationToken::new();
                    let router = http::router(
                        self.shared.clone(),
                        port,
                        info.public_url.clone(),
                        stop.clone(),
                    );
                    let task = tokio::spawn(serve(listener, router, stop.clone()));
                    *running = Some(Running { stop, task });
                    info.running = true;
                }
                Err(e) => info.error = Some(trouble(port, &e)),
            }
        }
        self.settle(info.clone());
        Ok(info)
    }

    pub fn info(&self) -> Result<McpServerInfo> {
        Ok(self.shared.info())
    }

    pub fn apps(&self) -> Result<Vec<ConnectedApp>> {
        self.shared.registry(|r, _| r.apps())
    }

    /// Counts from the app's next call on.
    pub fn update_app(&self, id: &str, permissions: McpPermissions) -> Result<ConnectedApp> {
        let app = self
            .shared
            .registry(|r, mail| r.update(mail, id, permissions))??;
        self.shared.host.changed();
        Ok(app)
    }

    /// Ends the app's access at once, including calls it is waiting for.
    pub fn disconnect(&self, id: &str) -> Result<()> {
        self.shared.registry(|r, mail| r.remove(mail, id))??;
        self.shared.host.changed();
        Ok(())
    }

    /// Those the user has not answered yet.
    pub fn requests(&self) -> Vec<ConnectRequest> {
        self.shared
            .registry(|r, _| r.requests(render::now()))
            .unwrap_or_default()
    }

    /// `None` refuses.
    pub fn answer(&self, id: &str, permissions: Option<McpPermissions>) -> Result<()> {
        self.shared
            .registry(|r, _| r.answer(id, permissions, render::now()))??;
        self.shared.host.changed();
        Ok(())
    }

    /// Returns when the port is free and all connections are closed.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        halt(&mut running).await;
        self.settle(McpServerInfo {
            enabled: false,
            running: false,
            error: None,
            ..self.shared.info()
        });
    }

    /// After the old server is gone, and its open questions with it.
    fn settle(&self, info: McpServerInfo) {
        *lock(&self.shared.info) = info;
        if let Err(e) = self.shared.registry(|r, _| r.forget_requests()) {
            tracing::error!("could not read the connected apps: {e}");
        }
        self.shared.host.changed();
    }
}

async fn halt(running: &mut Option<Running>) {
    if let Some(Running { stop, task }) = running.take() {
        stop.cancel();
        let _ = task.await;
    }
}

fn trouble(port: u16, e: &std::io::Error) -> String {
    match e.kind() {
        // Not another port instead: the apps have stored this one.
        ErrorKind::AddrInUse => {
            format!(
                "Port {port} is in use by another program. Close that program, or choose another port."
            )
        }
        ErrorKind::PermissionDenied => {
            format!("This computer does not let Opentelex use port {port}. Choose one above 1023.")
        }
        _ => format!("Port {port} could not be opened: {e}"),
    }
}

async fn serve(listener: TcpListener, router: Router, stop: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            Some(_) = connections.join_next() => {}
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    // Out of file handles, say. Trying again at once would spin.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                // Over the limit the connection is simply closed.
                let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                let service = TowerToHyperService::new(router.clone());
                connections.spawn(async move {
                    let _slot = slot;
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(HEADER_LIMIT)
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
    drop(listener);
    connections.shutdown().await;
}
