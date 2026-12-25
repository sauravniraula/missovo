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
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use opentelex_core::models::{Account, AuthKind, ServerSettings};
use opentelex_core::{Credential, Error, MailAccess, Result, Secrets};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::timeout;

use accounts::{Access, Outcome, Slot, Slots};
use oauth::{App, Endpoints, Provider, Tokens};

pub use detect::detect;
pub use keychain::Keychain;

/// Written by build.rs.
mod registered {
    include!(concat!(env!("OUT_DIR"), "/registered.rs"));
}

/// Opentelex as registered with each provider. Google does not treat the secret of
/// a desktop app as one: https://developers.google.com/identity/protocols/oauth2#installed
fn registered_apps() -> Vec<(Provider, App)> {
    let app = |id: Option<&str>, secret: Option<&str>| {
        id.map(|id| App {
            id: id.into(),
            secret: secret.map(Into::into),
        })
    };
    let google = app(registered::GOOGLE_ID, registered::GOOGLE_SECRET);
    let microsoft = app(registered::MICROSOFT_ID, None);
    [(Provider::Google, google), (Provider::Microsoft, microsoft)]
        .into_iter()
        .filter_map(|(provider, app)| Some((provider, app?)))
        .collect()
}

/// Version 0.1.0 asked users for a registration of their own and kept it here.
const OWN_CLIENTS: &str = "oauth_clients";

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
    /// What this build can sign in with.
    apps: Vec<(Provider, App)>,
    http: OnceLock<reqwest::Client>,
    browser_timeout: Duration,
    /// Tests point this at a local server. Everything else is https only.
    endpoints: Option<Endpoints>,
}

/// One entry per provider in the settings.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnClient {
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

fn own_secret_key(provider: Provider) -> String {
    format!("oauth:{}:client-secret", provider.id())
}

impl Auth {
    pub fn new(settings: Arc<dyn MailAccess>, secrets: Arc<dyn Secrets>) -> Self {
        let browser_timeout = Duration::from_secs(5 * 60);
        Self::with(settings, secrets, registered_apps(), None, browser_timeout)
    }

    fn with(
        settings: Arc<dyn MailAccess>,
        secrets: Arc<dyn Secrets>,
        apps: Vec<(Provider, App)>,
        endpoints: Option<Endpoints>,
        browser_timeout: Duration,
    ) -> Self {
        let shared = Shared {
            slots: Slots::default(),
            apps,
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

    /// The providers this build can sign in with, named as in
    /// `ServerSettings::provider`.
    pub fn oauth_providers(&self) -> Vec<&'static str> {
        self.shared.apps.iter().map(|(p, _)| p.id()).collect()
    }

    fn app(&self, provider: Provider) -> Option<App> {
        let mut apps = self.shared.apps.iter();
        apps.find(|(p, _)| *p == provider)
            .map(|(_, app)| app.clone())
    }

    /// The app a saved sign-in was issued to: this one, or the user's own from
    /// version 0.1.0, so that those accounts stay signed in.
    fn app_with_id(&self, provider: Provider, id: &str) -> Result<Option<App>> {
        if let Some(app) = self.app(provider).filter(|app| app.id == id) {
            return Ok(Some(app));
        }
        let Some(value) = self.settings.setting(OWN_CLIENTS)? else {
            return Ok(None);
        };
        let mut own: BTreeMap<String, OwnClient> = serde_json::from_value(value)?;
        match own.remove(provider.id()) {
            Some(client) if client.client_id == id => Ok(Some(App {
                id: client.client_id,
                secret: self.secrets.get(&own_secret_key(provider))?,
            })),
            _ => Ok(None),
        }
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
        let app = self.app(provider).ok_or_else(|| {
            Error::Invalid(format!(
                "This copy of Opentelex was built without {} sign-in.",
                provider.name()
            ))
        })?;
        let endpoints = self.endpoints(provider);
        let state = oauth::random()?;
        let verifier = oauth::random()?;

        let no_port =
            |_| Error::Invalid("Opentelex could not open a local port for the sign-in.".into());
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
                "{} did not allow Opentelex to stay signed in. Please try again.",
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
        let stored = self
            .blocking(move |auth| auth.secrets.get(&grant_key(account_id)))
            .await?;
        let grant: Grant = stored
            .and_then(|json| serde_json::from_str(&json).ok())
            .ok_or_else(|| again("the saved sign-in is missing."))?;
        let issued_to = grant.client_id.clone();
        let app = self
            .blocking(move |auth| auth.app_with_id(provider, &issued_to))
            .await?
            .ok_or_else(|| again("the saved sign-in belongs to another copy of Opentelex."))?;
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
