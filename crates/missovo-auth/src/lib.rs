//! Server detection, OAuth sign-in and secret storage.

mod accounts;
mod address;
mod autoconfig;
mod detect;
mod keychain;
mod loopback;
mod oauth;
mod providers;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use missovo_core::models::{Account, AuthKind, ServerSettings};
use missovo_core::{Credential, Error, MailAccess, Result, Secrets};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::timeout;

use accounts::{Access, Outcome, Slot, Slots};
use oauth::{App, Endpoints, Provider, Tokens};

pub use detect::detect;
pub use keychain::Keychain;

const CLIENTS: &str = "oauth_clients";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OauthClient {
    pub provider: String,
    pub client_id: String,
    pub has_secret: bool,
}

/// Tokens from a finished sign-in, not yet tied to an account. No `Debug`.
pub struct SignIn {
    pub email: String,
    pub server: ServerSettings,
    pub(crate) refresh_token: String,
    pub(crate) access_token: String,
    pub(crate) expires_at: i64,
    pub(crate) client_id: String,
}

/// Cheap to clone. Clones share tokens, so use one per process.
#[derive(Clone)]
pub struct Auth {
    settings: Arc<dyn MailAccess>,
    secrets: Arc<dyn Secrets>,
    shared: Arc<Shared>,
}

struct Shared {
    slots: Slots,
    /// Held while the client settings are rewritten.
    clients: Mutex<()>,
    http: OnceLock<reqwest::Client>,
    browser_timeout: Duration,
    /// Tests point this at a local server. Everything else is https only.
    endpoints: Option<Endpoints>,
}

/// One entry per provider in the settings.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedClient {
    client_id: String,
}

/// What the keychain holds for an account that signed in with OAuth. Access
/// tokens stay in memory. A refresh token only works with the client it was
/// issued to.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Grant {
    client_id: String,
    refresh_token: String,
}

fn password_key(account_id: i64) -> String {
    format!("account:{account_id}:password")
}

fn grant_key(account_id: i64) -> String {
    format!("account:{account_id}:oauth")
}

fn secret_key(provider: Provider) -> String {
    format!("oauth:{}:client-secret", provider.id())
}

impl Auth {
    pub fn new(settings: Arc<dyn MailAccess>, secrets: Arc<dyn Secrets>) -> Self {
        Self::with(settings, secrets, None, Duration::from_secs(5 * 60))
    }

    fn with(
        settings: Arc<dyn MailAccess>,
        secrets: Arc<dyn Secrets>,
        endpoints: Option<Endpoints>,
        browser_timeout: Duration,
    ) -> Self {
        let shared = Shared {
            slots: Slots::default(),
            clients: Mutex::default(),
            http: OnceLock::new(),
            browser_timeout,
            endpoints,
        };
        Self {
            settings,
            secrets,
            shared: Arc::new(shared),
        }
    }

    /// Only providers that have been set up. Can block on the keychain.
    pub fn oauth_clients(&self) -> Result<Vec<OauthClient>> {
        let saved = self.saved_clients()?;
        let mut clients = Vec::new();
        for provider in Provider::ALL {
            if let Some(client) = saved.get(provider.id()) {
                clients.push(OauthClient {
                    provider: provider.id().into(),
                    client_id: client.client_id.clone(),
                    has_secret: self.secrets.get(&secret_key(provider))?.is_some(),
                });
            }
        }
        Ok(clients)
    }

    /// A secret of None keeps the stored one while the client ID stays the
    /// same, and "" removes it. An empty client ID removes the client.
    pub fn set_oauth_client(
        &self,
        provider: &str,
        client_id: &str,
        client_secret: Option<&str>,
    ) -> Result<()> {
        let provider = Provider::parse(provider)?;
        let client_id = client_id.trim();
        if client_id.len() > 512
            || client_id.contains(|c: char| c.is_whitespace() || c.is_control())
        {
            return Err(Error::Invalid("That client ID does not look right.".into()));
        }
        let _guard = accounts::lock(&self.shared.clients);
        let mut saved = self.saved_clients()?;
        let same = saved
            .get(provider.id())
            .is_some_and(|old| old.client_id == client_id);
        let key = secret_key(provider);
        match client_secret.map(str::trim) {
            Some(secret) if !secret.is_empty() && !client_id.is_empty() => {
                self.secrets.set(&key, secret)?
            }
            None if same => {}
            _ => self.secrets.delete(&key)?,
        }
        if client_id.is_empty() {
            saved.remove(provider.id());
        } else {
            let client_id = client_id.to_owned();
            saved.insert(provider.id().into(), SavedClient { client_id });
        }
        self.settings
            .set_setting(CLIENTS, &serde_json::to_value(saved)?)
    }

    fn saved_clients(&self) -> Result<BTreeMap<String, SavedClient>> {
        match self.settings.setting(CLIENTS)? {
            Some(value) => Ok(serde_json::from_value(value)?),
            None => Ok(BTreeMap::new()),
        }
    }

    /// None until the user has entered a client ID.
    fn app(&self, provider: Provider) -> Result<Option<App>> {
        let Some(client) = self.saved_clients()?.remove(provider.id()) else {
            return Ok(None);
        };
        Ok(Some(App {
            id: client.client_id,
            secret: self.secrets.get(&secret_key(provider))?,
        }))
    }

    /// Loopback redirect with PKCE. `open` launches the browser. The result may
    /// be for another address than `email`, if that is who signed in. Dropping
    /// the future cancels the sign-in.
    pub async fn sign_in(
        &self,
        provider: &str,
        email: &str,
        open: impl Fn(&str) -> Result<()> + Send,
    ) -> Result<SignIn> {
        let provider = Provider::parse(provider)?;
        let email = email.trim();
        let app = self.blocking(move |auth| auth.app(provider)).await?;
        let app = app.ok_or_else(|| {
            Error::Invalid(format!(
                "Add a {} client ID in Settings before signing in.",
                provider.name()
            ))
        })?;
        let endpoints = self.endpoints(provider);
        let state = oauth::random()?;
        let verifier = oauth::random()?;

        let no_port =
            |_| Error::Invalid("Missovo could not open a local port for the sign-in.".into());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(no_port)?;
        let redirect = provider.redirect_uri(listener.local_addr().map_err(no_port)?.port());
        open(&oauth::authorize_url(
            provider,
            &endpoints.authorize,
            &app.id,
            &redirect,
            &state,
            &verifier,
            email,
        )?)?;
        drop(open);

        let wait = loopback::wait(listener, &state, provider.name());
        let code = timeout(self.shared.browser_timeout, wait)
            .await
            .map_err(|_| Error::Auth("it was not finished in the browser in time.".into()))??;
        let http = self.http()?;
        let token_url = &endpoints.token;
        let tokens =
            oauth::exchange(http, provider, token_url, &app, &redirect, &verifier, &code).await?;
        let (email, server) = oauth::identity(provider, &tokens, &app.id, email)?;
        let refresh_token = tokens.refresh.ok_or_else(|| {
            Error::Auth(format!(
                "{} did not allow Missovo to stay signed in. Please try again.",
                provider.name()
            ))
        })?;
        Ok(SignIn {
            email,
            server,
            refresh_token,
            access_token: tokens.access,
            expires_at: tokens.expires_at,
            client_id: app.id,
        })
    }

    pub fn save_sign_in(&self, account_id: i64, sign_in: SignIn) -> Result<()> {
        let slot = self.shared.slots.get(account_id);
        let _disk = slot.disk();
        self.save_grant(account_id, sign_in.client_id, sign_in.refresh_token)?;
        slot.reset(Some(Access::new(sign_in.access_token, sign_in.expires_at)));
        self.secrets.delete(&password_key(account_id))
    }

    pub fn save_password(&self, account_id: i64, password: &str) -> Result<()> {
        let slot = self.shared.slots.get(account_id);
        let _disk = slot.disk();
        self.secrets.set(&password_key(account_id), password)?;
        slot.reset(None);
        self.secrets.delete(&grant_key(account_id))
    }

    fn save_grant(&self, account_id: i64, client_id: String, refresh_token: String) -> Result<()> {
        let grant = serde_json::to_string(&Grant {
            client_id,
            refresh_token,
        })?;
        self.secrets.set(&grant_key(account_id), &grant)
    }

    /// Refreshes an expiring token. Concurrent callers share one refresh.
    /// `Error::Auth` means the user has to act; `Error::Network` can be retried.
    pub async fn credential(&self, account: &Account) -> Result<Credential> {
        let id = account.id;
        if account.auth == AuthKind::Password {
            let password = self
                .blocking(move |auth| auth.secrets.get(&password_key(id)))
                .await?;
            return password.map(Credential::Password).ok_or_else(|| {
                Error::Auth("no password is saved for this account. Enter it again.".into())
            });
        }
        let provider = Provider::parse(&account.server.provider)?;
        let slot = self.shared.slots.get(id);
        loop {
            let mut flight = {
                let mut state = slot.state();
                if let Some(access) = state.access.as_ref().filter(|a| a.is_fresh()) {
                    return Ok(Credential::Bearer(access.token.clone()));
                }
                match &state.flight {
                    // An error here means its task died without an answer.
                    Some(flight) if flight.has_changed().is_ok() => flight.clone(),
                    _ => {
                        let (tx, rx) = watch::channel(None);
                        state.flight = Some(rx.clone());
                        // Its own task, so a caller that gives up cannot lose a
                        // rotated token between the reply and the keychain.
                        let work = self
                            .clone()
                            .fly(id, provider, slot.clone(), state.epoch, tx);
                        tokio::spawn(work);
                        rx
                    }
                }
            };
            let outcome = match flight.wait_for(Option::is_some).await {
                Ok(outcome) => outcome.clone(),
                Err(_) => None,
            };
            match outcome {
                Some(Outcome::Token(token)) => return Ok(Credential::Bearer(token)),
                Some(Outcome::Superseded) => {}
                Some(Outcome::Failed(e)) => return Err(accounts::copy(&e)),
                None => {
                    return Err(Error::Network(
                        "the sign-in refresh was interrupted.".into(),
                    ));
                }
            }
        }
    }

    async fn fly(
        self,
        account_id: i64,
        provider: Provider,
        slot: Arc<Slot>,
        epoch: u64,
        done: watch::Sender<Option<Outcome>>,
    ) {
        let result = self.refresh(account_id, provider, &slot, epoch).await;
        let outcome = {
            let mut state = slot.state();
            if state.epoch != epoch {
                Outcome::Superseded
            } else {
                state.flight = None;
                match result {
                    Ok(tokens) => {
                        let token = tokens.access.clone();
                        state.access = Some(Access::new(tokens.access, tokens.expires_at));
                        Outcome::Token(token)
                    }
                    Err(e) => match state.access.as_ref().filter(|a| a.is_usable()) {
                        // We were early, so a hiccup does not matter yet.
                        Some(access) if matches!(e, Error::Network(_)) => {
                            Outcome::Token(access.token.clone())
                        }
                        _ => Outcome::Failed(Arc::new(e)),
                    },
                }
            }
        };
        done.send_replace(Some(outcome));
    }

    async fn refresh(
        &self,
        account_id: i64,
        provider: Provider,
        slot: &Arc<Slot>,
        epoch: u64,
    ) -> Result<Tokens> {
        let again = |why: &str| {
            Error::Auth(format!(
                "{why} Please sign in with {} again.",
                provider.name()
            ))
        };
        let (app, stored) = self
            .blocking(move |auth| {
                Ok((
                    auth.app(provider)?,
                    auth.secrets.get(&grant_key(account_id))?,
                ))
            })
            .await?;
        let grant: Grant = stored
            .and_then(|json| serde_json::from_str(&json).ok())
            .ok_or_else(|| again("the saved sign-in is missing."))?;
        let app = app
            .filter(|app| app.id == grant.client_id)
            .ok_or_else(|| again("the client ID in Settings has changed."))?;
        let current = slot
            .state()
            .unsaved
            .clone()
            .unwrap_or_else(|| grant.refresh_token.clone());

        let token_url = self.endpoints(provider).token;
        let tokens = oauth::refresh(self.http()?, provider, &token_url, &app, &current).await?;

        let latest = tokens.refresh.clone().unwrap_or(current);
        if latest != grant.refresh_token {
            let slot = slot.clone();
            self.blocking(move |auth| {
                let _disk = slot.disk();
                if slot.state().epoch == epoch {
                    let saved = auth.save_grant(account_id, app.id, latest.clone());
                    slot.state().unsaved = saved.err().map(|_| latest);
                }
                Ok(())
            })
            .await?;
        }
        Ok(tokens)
    }

    /// The server rejected this token; the next `credential` call refreshes.
    pub fn invalidate(&self, account_id: i64) {
        // A refresh that is already running replaces the rejected token anyway.
        self.shared.slots.get(account_id).state().access = None;
    }

    /// Removes the account's password and tokens.
    pub fn forget(&self, account_id: i64) -> Result<()> {
        let slot = self.shared.slots.get(account_id);
        let _disk = slot.disk();
        slot.reset(None);
        let password = self.secrets.delete(&password_key(account_id));
        self.secrets.delete(&grant_key(account_id)).and(password)
    }

    fn endpoints(&self, provider: Provider) -> Endpoints {
        self.shared
            .endpoints
            .clone()
            .unwrap_or_else(|| provider.endpoints())
    }

    fn http(&self) -> Result<&reqwest::Client> {
        if let Some(http) = self.shared.http.get() {
            return Ok(http);
        }
        let mut builder = reqwest::Client::builder()
            .https_only(self.shared.endpoints.is_none())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            // Used about once an hour; a kept connection would be dead by then.
            .pool_max_idle_per_host(0);
        if self.shared.endpoints.is_some() {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|_| Error::Network("secure connections are not available.".into()))?;
        Ok(self.shared.http.get_or_init(|| http))
    }

    /// The keychain can stop to ask the user, and SQLite touches the disk.
    async fn blocking<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Auth) -> Result<T> + Send + 'static,
    {
        let auth = self.clone();
        tokio::task::spawn_blocking(move || work(&auth))
            .await
            .unwrap_or_else(|_| Err(Error::Storage("the saved sign-in could not be read".into())))
    }
}
