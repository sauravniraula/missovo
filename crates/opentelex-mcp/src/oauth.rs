//! Who may connect: registrations, the user's answers, codes and tokens. No
//! HTTP and no clock in here; docs/MCP.md has the rules.
//!
//! Secrets exist in the clear only on their way out. What is kept is a hash.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use opentelex_core::{Error, Result};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{ConnectRequest, ConnectedApp, Mailbox, McpPermissions, redirect, render};

const KEY: &str = "mcp_apps";
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
pub const ACCESS_LIFE: i64 = HOUR;
const REFRESH_LIFE: i64 = 60 * 24 * HOUR;
const CODE_LIFE: i64 = MINUTE;
/// How long a spent code is remembered, to notice when it is used again.
const CODE_MEMORY: i64 = 10 * MINUTE;
/// How long the user has to answer.
pub const REQUEST_LIFE: i64 = 5 * MINUTE;
/// How long a registration waits for the user to allow it.
const CLIENT_LIFE: i64 = HOUR;
/// Refreshed early, an older access token still works until it runs out.
const MAX_ACCESS: usize = 4;
const MAX_REDIRECTS: usize = 10;
const MAX_NAME: usize = 60;
const MAX_STATE: usize = 4_000;
/// Questions waiting for the user at the same time.
const MAX_OPEN: usize = 5;
/// Within ten minutes.
const MAX_REGISTRATIONS: usize = 20;
const MAX_QUESTIONS: usize = 20;
/// Within a minute.
const MAX_FAILURES: usize = 60;

pub const SCOPES: [&str; 4] = ["mail.read", "mail.change", "mail.send", "mail.manage"];

/// A connected app, as stored.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct App {
    #[serde(flatten)]
    shown: ConnectedApp,
    redirects: Vec<String>,
    /// The address its tokens are for.
    audience: String,
    access: Vec<Hashed>,
    /// Stays the same as refresh tokens rotate, so an old one is recognised.
    family: String,
    refresh: Hashed,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hashed {
    hash: String,
    expires_at: i64,
}

#[derive(Clone)]
struct Client {
    id: String,
    name: String,
    redirects: Vec<String>,
    registered_at: i64,
}

struct Pending {
    shown: ConnectRequest,
    /// Hash of what the browser page asks with.
    ticket: String,
    client: Client,
    redirect_given: String,
    redirect: Url,
    state: Option<String>,
    challenge: String,
    audience: String,
    issuer: String,
    /// `Some(None)` is a no.
    answer: Option<Option<McpPermissions>>,
}

struct Code {
    client: Client,
    redirect: String,
    returns_to: String,
    challenge: String,
    audience: String,
    permissions: McpPermissions,
    expires_at: i64,
    spent: bool,
    /// Tokens were given out for it.
    issued: bool,
}

/// What an app has while Opentelex runs.
#[derive(Clone, Default)]
pub struct Live {
    /// Ends whatever it has open.
    pub ended: CancellationToken,
    pub saves: Arc<AtomicUsize>,
}

#[derive(Default)]
struct Limit(VecDeque<i64>);

impl Limit {
    fn allow(&mut self, now: i64, max: usize, seconds: i64) -> bool {
        while self.0.front().is_some_and(|at| *at <= now - seconds) {
            self.0.pop_front();
        }
        let allowed = self.0.len() < max;
        if allowed {
            self.0.push_back(now);
        }
        allowed
    }
}

/// An error as OAuth has it.
#[derive(Debug)]
pub struct Refused {
    pub error: &'static str,
    pub message: String,
    /// The store or a limit is at fault, not the request.
    pub kind: RefusedKind,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RefusedKind {
    Request,
    Client,
    TooMany,
    Internal,
}

fn refuse(error: &'static str, message: impl Into<String>) -> Refused {
    Refused {
        error,
        message: message.into(),
        kind: RefusedKind::Request,
    }
}

fn too_many(message: &str) -> Refused {
    Refused {
        kind: RefusedKind::TooMany,
        ..refuse("temporarily_unavailable", message)
    }
}

fn invalid_grant() -> Refused {
    refuse(
        "invalid_grant",
        "This sign-in is no longer valid. Connect again.",
    )
}

impl From<Error> for Refused {
    fn from(e: Error) -> Self {
        tracing::error!("could not save the connected apps: {e}");
        Self {
            kind: RefusedKind::Internal,
            ..refuse("server_error", "Opentelex could not save this. Try again.")
        }
    }
}

#[derive(Deserialize)]
pub struct Registration {
    #[serde(default)]
    pub client_name: Option<String>,
    pub redirect_uris: Vec<String>,
}

pub struct Registered {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub struct Authorize {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub state: Option<String>,
    pub scope: Option<String>,
    pub resource: Option<String>,
}

pub struct Asked {
    pub request: ConnectRequest,
    /// For the browser page.
    pub ticket: String,
}

pub enum Progress {
    Waiting,
    Go(Url),
    Gone,
}

#[derive(Deserialize)]
pub struct TokenRequest {
    pub grant_type: String,
    pub client_id: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    pub resource: Option<String>,
}

pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub scope: String,
}

/// The addresses that count for one request.
pub struct Here {
    pub issuer: String,
    /// The same for every loopback name.
    pub audience: String,
    /// Other spellings of the audience that `resource` may have.
    pub accepts: Vec<String>,
}

impl Here {
    /// Without `resource` the token is for the server that was asked.
    fn check(&self, resource: Option<&str>) -> std::result::Result<(), Refused> {
        match resource {
            Some(r) if !self.accepts.iter().any(|a| a == r) => {
                Err(refuse("invalid_target", "The resource is not this server."))
            }
            _ => Ok(()),
        }
    }
}

pub struct Registry {
    apps: Vec<App>,
    /// Registered, but not allowed by the user.
    clients: HashMap<String, Client>,
    pending: Vec<Pending>,
    codes: HashMap<String, Code>,
    live: HashMap<String, Live>,
    registrations: Limit,
    questions: Limit,
    failures: Limit,
}

fn secret() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn digest(text: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(text))
}

fn scope(permissions: McpPermissions) -> String {
    let allowed = [
        true,
        permissions.allow_changes,
        permissions.allow_send,
        permissions.allow_manage,
    ];
    let scopes: Vec<_> = SCOPES
        .iter()
        .zip(allowed)
        .filter(|(_, a)| *a)
        .map(|(s, _)| *s)
        .collect();
    scopes.join(" ")
}

impl Registry {
    pub fn load(mail: &dyn Mailbox) -> Result<Self> {
        let apps = match mail.setting(KEY)? {
            None => Vec::new(),
            Some(stored) => serde_json::from_value(stored).unwrap_or_else(|e| {
                tracing::error!(
                    "the stored connected apps cannot be read, so all have to connect again: {e}"
                );
                Vec::new()
            }),
        };
        Ok(Self {
            apps,
            clients: HashMap::new(),
            pending: Vec::new(),
            codes: HashMap::new(),
            live: HashMap::new(),
            registrations: Limit::default(),
            questions: Limit::default(),
            failures: Limit::default(),
        })
    }

    /// Nothing counts before it is stored.
    fn save(&mut self, mail: &dyn Mailbox, apps: Vec<App>) -> Result<()> {
        mail.set_setting(KEY, &serde_json::to_value(&apps)?)?;
        self.apps = apps;
        Ok(())
    }

    /// Drops what has run out.
    fn tidy(&mut self, now: i64) {
        self.clients
            .retain(|_, c| now < c.registered_at + CLIENT_LIFE);
        self.pending.retain(|p| now < p.shown.expires_at);
        self.codes.retain(|_, c| now < c.expires_at + CODE_MEMORY);
    }

    // ---- For Opentelex's own window ----

    pub fn apps(&self) -> Vec<ConnectedApp> {
        self.apps.iter().map(|a| a.shown.clone()).collect()
    }

    pub fn app(&self, id: &str) -> Option<ConnectedApp> {
        self.apps
            .iter()
            .find(|a| a.shown.id == id)
            .map(|a| a.shown.clone())
    }

    pub fn update(
        &mut self,
        mail: &dyn Mailbox,
        id: &str,
        permissions: McpPermissions,
    ) -> Result<ConnectedApp> {
        let mut apps = self.apps.clone();
        let app = apps
            .iter_mut()
            .find(|a| a.shown.id == id)
            .ok_or(Error::NotFound("Connected app"))?;
        app.shown.permissions = permissions;
        let shown = app.shown.clone();
        self.save(mail, apps)?;
        Ok(shown)
    }

    /// Ends its access, including what it has open.
    pub fn remove(&mut self, mail: &dyn Mailbox, id: &str) -> Result<()> {
        let mut apps = self.apps.clone();
        apps.retain(|a| a.shown.id != id);
        if apps.len() == self.apps.len() {
            return Err(Error::NotFound("Connected app"));
        }
        self.save(mail, apps)?;
        if let Some(live) = self.live.remove(id) {
            live.ended.cancel();
        }
        // Not even a connection on its way may bring it back.
        self.pending.retain(|p| p.client.id != id);
        self.codes.retain(|_, c| c.client.id != id);
        Ok(())
    }

    pub fn requests(&mut self, now: i64) -> Vec<ConnectRequest> {
        self.tidy(now);
        self.pending
            .iter()
            .filter(|p| p.answer.is_none())
            .map(|p| p.shown.clone())
            .collect()
    }

    pub fn answer(
        &mut self,
        id: &str,
        permissions: Option<McpPermissions>,
        now: i64,
    ) -> Result<()> {
        self.tidy(now);
        let open = self
            .pending
            .iter_mut()
            .find(|p| p.shown.id == id && p.answer.is_none());
        let pending = open.ok_or_else(|| {
            Error::Invalid("This request has run out. Connect again from the app.".into())
        })?;
        pending.answer = Some(permissions);
        Ok(())
    }

    /// For when the server stops.
    pub fn forget_requests(&mut self) {
        self.pending.clear();
        self.codes.clear();
    }

    // ---- For apps ----

    pub fn register(
        &mut self,
        new: Registration,
        now: i64,
    ) -> std::result::Result<Registered, Refused> {
        self.tidy(now);
        if new.redirect_uris.is_empty() || new.redirect_uris.len() > MAX_REDIRECTS {
            return Err(refuse(
                "invalid_redirect_uri",
                "Give between 1 and 10 redirect addresses.",
            ));
        }
        if new
            .redirect_uris
            .iter()
            .any(|r| redirect::check(r).is_none())
        {
            return Err(refuse(
                "invalid_redirect_uri",
                "Redirect addresses have to be https, or http on localhost or 127.0.0.1.",
            ));
        }
        if !self
            .registrations
            .allow(now, MAX_REGISTRATIONS, 10 * MINUTE)
        {
            return Err(too_many(
                "Too many apps registered just now. Try again in a few minutes.",
            ));
        }
        let name: String = render::line(new.client_name.as_deref().unwrap_or_default())
            .chars()
            .take(MAX_NAME)
            .collect();
        let name = if name.trim().is_empty() {
            "Unnamed app".into()
        } else {
            name.trim().to_owned()
        };
        let id = secret();
        let client = Client {
            id: id.clone(),
            name: name.clone(),
            redirects: new.redirect_uris,
            registered_at: now,
        };
        self.clients.insert(id.clone(), client);
        Ok(Registered { id, name })
    }

    fn client(&self, id: &str) -> Option<Client> {
        self.clients.get(id).cloned().or_else(|| {
            self.apps.iter().find(|a| a.shown.id == id).map(|a| Client {
                id: a.shown.id.clone(),
                name: a.shown.name.clone(),
                redirects: a.redirects.clone(),
                registered_at: a.shown.created_at,
            })
        })
    }

    /// Puts a question to the user. Mistakes are shown in the browser and never
    /// sent on, so this cannot be used to bounce people to another site.
    pub fn ask(
        &mut self,
        a: Authorize,
        here: &Here,
        now: i64,
    ) -> std::result::Result<Asked, Refused> {
        self.tidy(now);
        let client = a.client_id.as_deref().and_then(|id| self.client(id)).ok_or_else(|| {
            refuse(
                "invalid_client",
                "Opentelex does not know this app, or it waited too long. Remove Opentelex from the app and add it again.",
            )
        })?;
        let given = a.redirect_uri.unwrap_or_default();
        let redirect = redirect::find(&client.redirects, &given).ok_or_else(|| {
            refuse(
                "invalid_request",
                "The app wants its answer at an address it did not register.",
            )
        })?;
        if a.response_type.as_deref() != Some("code") {
            return Err(refuse(
                "unsupported_response_type",
                "The app asked for a kind of sign-in Opentelex does not have.",
            ));
        }
        let challenge = a.code_challenge.unwrap_or_default();
        let proper = BASE64_URL_SAFE_NO_PAD
            .decode(&challenge)
            .is_ok_and(|b| b.len() == 32);
        if a.code_challenge_method.as_deref() != Some("S256") || !proper {
            return Err(refuse(
                "invalid_request",
                "The app did not protect its sign-in with PKCE (S256).",
            ));
        }
        here.check(a.resource.as_deref())?;
        if a.state.as_ref().is_some_and(|s| s.len() > MAX_STATE) {
            return Err(refuse("invalid_request", "The app sent too much."));
        }
        let open = |p: &&Pending| p.answer.is_none() && p.client.id != client.id;
        if self.pending.iter().filter(open).count() >= MAX_OPEN
            || !self.questions.allow(now, MAX_QUESTIONS, 10 * MINUTE)
        {
            return Err(too_many(
                "Too many apps are asking to connect. Answer them in Opentelex, or try again in a few minutes.",
            ));
        }
        // The page of an earlier try, or a second tab, has no use any more.
        self.pending.retain(|p| p.client.id != client.id);

        let scopes: Vec<_> = a.scope.as_deref().unwrap_or_default().split(' ').collect();
        let wants = |name: &str| scopes.contains(&name);
        let code = loop {
            let code = format!("{:04}", rand::rng().random_range(0..10_000));
            if self.pending.iter().all(|p| p.shown.code != code) {
                break code;
            }
        };
        let request = ConnectRequest {
            id: secret(),
            name: client.name.clone(),
            returns_to: redirect::returns_to(&redirect),
            code,
            expires_at: now + REQUEST_LIFE,
            permissions: McpPermissions {
                allow_changes: wants("mail.change"),
                allow_send: wants("mail.send"),
                allow_manage: wants("mail.manage"),
            },
        };
        let ticket = secret();
        self.pending.push(Pending {
            shown: request.clone(),
            ticket: digest(&ticket),
            client,
            redirect_given: given,
            redirect,
            state: a.state,
            challenge,
            audience: here.audience.clone(),
            issuer: here.issuer.clone(),
            answer: None,
        });
        Ok(Asked { request, ticket })
    }

    /// How a question stands. The code is made when the page picks it up, once.
    pub fn progress(&mut self, ticket: &str, now: i64) -> Progress {
        self.tidy(now);
        let ticket = digest(ticket);
        let Some(at) = self.pending.iter().position(|p| p.ticket == ticket) else {
            return Progress::Gone;
        };
        let Some(answer) = self.pending[at].answer else {
            return Progress::Waiting;
        };
        let p = self.pending.remove(at);
        let mut next = p.redirect;
        {
            let mut query = next.query_pairs_mut();
            match answer {
                Some(permissions) => {
                    let code = secret();
                    query.append_pair("code", &code);
                    self.codes.insert(
                        digest(&code),
                        Code {
                            client: p.client,
                            redirect: p.redirect_given,
                            returns_to: p.shown.returns_to,
                            challenge: p.challenge,
                            audience: p.audience,
                            permissions,
                            expires_at: now + CODE_LIFE,
                            spent: false,
                            issued: false,
                        },
                    );
                }
                None => {
                    query.append_pair("error", "access_denied");
                }
            }
            if let Some(state) = &p.state {
                query.append_pair("state", state);
            }
            query.append_pair("iss", &p.issuer);
        }
        Progress::Go(next)
    }

    pub fn token(
        &mut self,
        mail: &dyn Mailbox,
        request: TokenRequest,
        here: &Here,
        now: i64,
    ) -> std::result::Result<Tokens, Refused> {
        self.tidy(now);
        let result = self.grant(mail, request, here, now);
        match result {
            Err(r) if r.kind != RefusedKind::Internal && !self.may_fail(now) => {
                Err(too_many("Too many failed attempts. Try again in a minute."))
            }
            result => result,
        }
    }

    fn grant(
        &mut self,
        mail: &dyn Mailbox,
        request: TokenRequest,
        here: &Here,
        now: i64,
    ) -> std::result::Result<Tokens, Refused> {
        // Clients take this as the sign to register again.
        let client = request
            .client_id
            .as_deref()
            .and_then(|id| self.client(id))
            .ok_or_else(|| Refused {
                kind: RefusedKind::Client,
                ..refuse(
                    "invalid_client",
                    "Opentelex does not know this app any more. Connect again.",
                )
            })?;
        here.check(request.resource.as_deref())?;
        match request.grant_type.as_str() {
            "authorization_code" => self.exchange(mail, &client, request, here, now),
            "refresh_token" => self.refresh(mail, &client, request, here, now),
            _ => Err(refuse(
                "unsupported_grant_type",
                "Use authorization_code or refresh_token.",
            )),
        }
    }

    fn exchange(
        &mut self,
        mail: &dyn Mailbox,
        client: &Client,
        request: TokenRequest,
        here: &Here,
        now: i64,
    ) -> std::result::Result<Tokens, Refused> {
        let hash = digest(&request.code.unwrap_or_default());
        let code = self.codes.get_mut(&hash).ok_or_else(invalid_grant)?;
        if code.spent {
            // Somebody else has it too, and it is not clear who came first.
            if code.issued {
                let id = code.client.id.clone();
                tracing::warn!("a sign-in code was used twice, so the app is disconnected");
                self.remove(mail, &id)?;
            }
            return Err(invalid_grant());
        }
        // One try, right or wrong.
        code.spent = true;
        let verifier = request.code_verifier.unwrap_or_default();
        let right = code.client.id == client.id
            && now < code.expires_at
            && request.redirect_uri.is_none_or(|r| r == code.redirect)
            && code.audience == here.audience
            && (43..=128).contains(&verifier.len())
            && digest(&verifier) == code.challenge;
        if !right {
            return Err(invalid_grant());
        }

        let (access, family, rotating) = (secret(), secret(), secret());
        let app = App {
            shown: ConnectedApp {
                id: client.id.clone(),
                name: client.name.clone(),
                returns_to: code.returns_to.clone(),
                created_at: now,
                last_used: None,
                permissions: code.permissions,
            },
            redirects: client.redirects.clone(),
            audience: here.audience.clone(),
            access: vec![Hashed {
                hash: digest(&access),
                expires_at: now + ACCESS_LIFE,
            }],
            family: digest(&family),
            refresh: Hashed {
                hash: digest(&rotating),
                expires_at: now + REFRESH_LIFE,
            },
        };
        let scope = scope(code.permissions);
        code.issued = true;
        // Connecting again replaces the old connection and its tokens.
        let mut apps = self.apps.clone();
        apps.retain(|a| a.shown.id != client.id);
        apps.push(app);
        self.save(mail, apps)?;
        self.clients.remove(&client.id);
        if let Some(live) = self.live.remove(&client.id) {
            live.ended.cancel();
        }
        Ok(Tokens {
            access,
            refresh: format!("{family}.{rotating}"),
            scope,
        })
    }

    fn refresh(
        &mut self,
        mail: &dyn Mailbox,
        client: &Client,
        request: TokenRequest,
        here: &Here,
        now: i64,
    ) -> std::result::Result<Tokens, Refused> {
        let given = request.refresh_token.unwrap_or_default();
        let (family, rotating) = given.split_once('.').ok_or_else(invalid_grant)?;
        let mut apps = self.apps.clone();
        let app = apps
            .iter_mut()
            .find(|a| {
                a.shown.id == client.id && a.family == digest(family) && a.audience == here.audience
            })
            .ok_or_else(invalid_grant)?;
        if app.refresh.hash != digest(rotating) {
            // Two parties hold tokens of this app, and one of them stole them.
            tracing::warn!("an old refresh token was used again, so the app is disconnected");
            self.remove(mail, &client.id)?;
            return Err(invalid_grant());
        }
        if now >= app.refresh.expires_at {
            return Err(invalid_grant());
        }
        let (access, rotating) = (secret(), secret());
        app.access.retain(|t| now < t.expires_at);
        app.access.push(Hashed {
            hash: digest(&access),
            expires_at: now + ACCESS_LIFE,
        });
        let extra = app.access.len().saturating_sub(MAX_ACCESS);
        app.access.drain(..extra);
        app.refresh = Hashed {
            hash: digest(&rotating),
            expires_at: now + REFRESH_LIFE,
        };
        let scope = scope(app.shown.permissions);
        self.save(mail, apps)?;
        Ok(Tokens {
            access,
            refresh: format!("{family}.{rotating}"),
            scope,
        })
    }

    /// Either kind of token ends the connection. Unknown ones are fine (RFC 7009).
    /// True if there was one.
    pub fn revoke(&mut self, mail: &dyn Mailbox, token: &str) -> Result<bool> {
        let hash = digest(token);
        let refresh = token.split_once('.').map(|(f, r)| (digest(f), digest(r)));
        let found = self.apps.iter().find(|a| {
            a.access.iter().any(|t| t.hash == hash)
                || refresh
                    .as_ref()
                    .is_some_and(|(f, r)| a.family == *f && a.refresh.hash == *r)
        });
        let Some(id) = found.map(|a| a.shown.id.clone()) else {
            return Ok(false);
        };
        self.remove(mail, &id)?;
        Ok(true)
    }

    /// The app behind an access token.
    pub fn authenticate(
        &mut self,
        mail: &dyn Mailbox,
        token: &str,
        audience: &str,
        now: i64,
    ) -> Option<(String, Live)> {
        let hash = digest(token);
        let at = self.apps.iter().position(|a| {
            a.audience == audience
                && a.access
                    .iter()
                    .any(|t| t.hash == hash && now < t.expires_at)
        })?;
        let used = &mut self.apps[at].shown.last_used;
        let stale = used.is_none_or(|last| now >= last + MINUTE);
        if stale {
            *used = Some(now);
            // Only a display, so not worth failing for.
            if let Err(e) = self.save(mail, self.apps.clone()) {
                tracing::warn!("could not save when an app was last used: {e}");
            }
        }
        let id = self.apps[at].shown.id.clone();
        let live = self.live.entry(id.clone()).or_default().clone();
        Some((id, live))
    }

    /// Counts a wrong token. False once there were too many: tokens cannot be
    /// guessed, but trying should not be free either. Right ones always work.
    pub fn may_fail(&mut self, now: i64) -> bool {
        self.failures.allow(now, MAX_FAILURES, MINUTE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelex_core::store::Store;

    const NOW: i64 = 1_800_000_000;
    const VERIFIER: &str = "a-verifier-that-is-long-enough-to-be-accepted-here";

    fn here() -> Here {
        Here {
            issuer: "http://x".into(),
            audience: "http://x/mcp".into(),
            accepts: vec![],
        }
    }

    fn setup() -> (tempfile::TempDir, Store, Registry, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("a.db")).unwrap();
        let mut r = Registry::load(&store).unwrap();
        let new = Registration {
            client_name: None,
            redirect_uris: vec!["https://a.example/".into()],
        };
        let id = r.register(new, NOW).unwrap().id;
        (dir, store, r, id)
    }

    fn ask(r: &mut Registry, id: &str, now: i64) -> std::result::Result<Asked, Refused> {
        let a = Authorize {
            response_type: Some("code".into()),
            client_id: Some(id.into()),
            redirect_uri: Some("https://a.example/".into()),
            code_challenge: Some(digest(VERIFIER)),
            code_challenge_method: Some("S256".into()),
            state: None,
            scope: None,
            resource: None,
        };
        r.ask(a, &here(), now)
    }

    #[test]
    fn a_code_lives_one_minute() {
        for (wait, works) in [(CODE_LIFE - 1, true), (CODE_LIFE, false)] {
            let (_dir, store, mut r, id) = setup();
            let asked = ask(&mut r, &id, NOW).unwrap();
            r.answer(
                &asked.request.id,
                Some(McpPermissions::default()),
                NOW + 100,
            )
            .unwrap();
            let Progress::Go(url) = r.progress(&asked.ticket, NOW + 200) else {
                panic!()
            };
            let request = TokenRequest {
                grant_type: "authorization_code".into(),
                client_id: Some(id),
                code: url
                    .query_pairs()
                    .find(|(k, _)| k == "code")
                    .map(|(_, v)| v.into_owned()),
                redirect_uri: None,
                code_verifier: Some(VERIFIER.into()),
                refresh_token: None,
                resource: None,
            };
            assert_eq!(
                r.token(&store, request, &here(), NOW + 200 + wait).is_ok(),
                works
            );
        }
    }

    #[test]
    fn questions_and_registrations_run_out() {
        let (_dir, _store, mut r, id) = setup();
        let asked = ask(&mut r, &id, NOW).unwrap();
        assert_eq!(r.requests(NOW + REQUEST_LIFE - 1).len(), 1);
        assert!(r.requests(NOW + REQUEST_LIFE).is_empty());
        assert!(
            r.answer(
                &asked.request.id,
                Some(McpPermissions::default()),
                NOW + REQUEST_LIFE
            )
            .is_err()
        );
        assert!(matches!(
            r.progress(&asked.ticket, NOW + REQUEST_LIFE),
            Progress::Gone
        ));
        assert!(ask(&mut r, &id, NOW + CLIENT_LIFE - 1).is_ok());
        let late = ask(&mut r, &id, NOW + CLIENT_LIFE).err().unwrap();
        assert_eq!(late.error, "invalid_client");
    }
}
