//! The whole flow against a local authorization server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use opentelex_core::models::*;
use opentelex_core::{Credential, Error, MailAccess, Result, Secrets};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use super::*;

const CLIENT: &str = "opentelex-client-id";
const CLIENT_SECRET: &str = "SECRET-client";

#[derive(Default)]
struct Settings(Mutex<HashMap<String, Value>>);

impl MailAccess for Settings {
    fn setting(&self, key: &str) -> Result<Option<Value>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set_setting(&self, key: &str, value: &Value) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.clone());
        Ok(())
    }
    fn accounts(&self) -> Result<Vec<Account>> {
        unimplemented!()
    }
    fn folders(&self) -> Result<Vec<Folder>> {
        unimplemented!()
    }
    fn threads(&self, _: &ThreadQuery) -> Result<ThreadPage> {
        unimplemented!()
    }
    fn thread(&self, _: i64) -> Result<ThreadDetail> {
        unimplemented!()
    }
    fn apply(&self, _: &[i64], _: &ThreadAction) -> Result<()> {
        unimplemented!()
    }
    fn save_draft(&self, _: &Draft) -> Result<Draft> {
        unimplemented!()
    }
    fn draft(&self, _: i64) -> Result<Draft> {
        unimplemented!()
    }
    fn queue_send(&self, _: i64, _: i64) -> Result<OutboxItem> {
        unimplemented!()
    }
    fn set_summary(&self, _: i64, _: &ThreadSummaryAi) -> Result<()> {
        unimplemented!()
    }
    fn set_category(&self, _: i64, _: &str, _: Option<&str>) -> Result<()> {
        unimplemented!()
    }
    fn uncategorised(&self, _: u32) -> Result<Vec<ThreadSummary>> {
        unimplemented!()
    }
}

#[derive(Default)]
struct Vault {
    entries: Mutex<HashMap<String, String>>,
    refuse_writes: AtomicBool,
}

impl Secrets for Vault {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        if self.refuse_writes.load(Ordering::SeqCst) {
            return Err(Error::Storage("locked".into()));
        }
        self.entries
            .lock()
            .unwrap()
            .insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

type Form = HashMap<String, String>;

/// How the server answers its next token requests.
#[derive(Clone)]
enum Mood {
    Normal,
    /// Status and body, whatever was asked.
    Reply(u16, String),
}

struct Desk {
    mood: Mood,
    delay: Duration,
    rotate: bool,
    lifetime: Value,
    scope: Option<&'static str>,
    refresh_token: Option<String>,
    claims: Value,
    /// Codes handed out, with the challenge and redirect they belong to.
    codes: HashMap<String, (String, String)>,
    requests: Vec<Form>,
    issued: u32,
}

impl Desk {
    fn answer(&mut self, form: Form) -> (u16, String) {
        self.requests.push(form.clone());
        if let Mood::Reply(status, body) = &self.mood {
            return (*status, body.clone());
        }
        let refuse = |code: &str| {
            let body = json!({"error": code, "error_description": format!("SECRET {form:?}")});
            (400, body.to_string())
        };
        if form["client_id"] != CLIENT
            || form
                .get("client_secret")
                .is_some_and(|s| s != CLIENT_SECRET)
        {
            return refuse("invalid_client");
        }
        let first = match form["grant_type"].as_str() {
            "authorization_code" => {
                let Some((challenge, redirect)) = self.codes.remove(&form["code"]) else {
                    return refuse("invalid_grant");
                };
                let hashed = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&form["code_verifier"]));
                if hashed != challenge || form["redirect_uri"] != redirect {
                    return refuse("invalid_grant");
                }
                true
            }
            "refresh_token" => {
                if self.refresh_token.as_ref() != Some(&form["refresh_token"]) {
                    return refuse("invalid_grant");
                }
                false
            }
            _ => return refuse("unsupported_grant_type"),
        };
        self.issued += 1;
        let mut reply = json!({
            "access_token": format!("SECRET-access-{}", self.issued),
            "expires_in": self.lifetime,
            "token_type": "Bearer",
        });
        if self.rotate {
            self.refresh_token = Some(format!("SECRET-refresh-{}", self.issued));
        }
        if first || self.rotate {
            reply["refresh_token"] = json!(self.refresh_token);
        }
        if first {
            let claims = BASE64_URL_SAFE_NO_PAD.encode(self.claims.to_string());
            reply["id_token"] = json!(format!("e30.{claims}.sig"));
        }
        if let Some(scope) = self.scope {
            reply["scope"] = json!(scope);
        }
        (200, reply.to_string())
    }
}

struct Rig {
    auth: Auth,
    settings: Arc<Settings>,
    vault: Arc<Vault>,
    desk: Arc<Mutex<Desk>>,
}

async fn read_request(stream: &mut TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&data);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")?
                    .trim()
                    .parse()
                    .ok()
            })
            .unwrap_or(0);
        if body.len() >= length {
            return Some(body.to_owned());
        }
    }
}

fn app(id: &str, secret: Option<&str>) -> App {
    App {
        id: id.into(),
        secret: secret.map(Into::into),
    }
}

impl Rig {
    /// The same user data opened by a build with other registrations.
    fn other_build(&self, apps: Vec<(Provider, App)>) -> Auth {
        let endpoints = self.auth.shared.endpoints.clone();
        let (settings, vault) = (self.settings.clone(), self.vault.clone());
        Auth::with(settings, vault, apps, endpoints, Duration::from_secs(20))
    }

    async fn new() -> Rig {
        Rig::with_timeout(Duration::from_secs(20)).await
    }

    async fn with_timeout(browser: Duration) -> Rig {
        let desk = Arc::new(Mutex::new(Desk {
            mood: Mood::Normal,
            delay: Duration::ZERO,
            rotate: false,
            lifetime: json!(3600),
            scope: None,
            refresh_token: Some("SECRET-refresh-0".into()),
            claims: json!({"aud": CLIENT, "email": "ann@gmail.com"}),
            codes: HashMap::new(),
            requests: Vec::new(),
            issued: 0,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn({
            let desk = desk.clone();
            async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let desk = desk.clone();
                    tokio::spawn(async move {
                        let body = read_request(&mut stream).await?;
                        let form = url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect();
                        let (status, body) = desk.lock().unwrap().answer(form);
                        let delay = desk.lock().unwrap().delay;
                        tokio::time::sleep(delay).await;
                        let reply = format!(
                            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(reply.as_bytes()).await.ok()
                    });
                }
            }
        });
        let endpoints = Endpoints {
            authorize: format!("{base}/authorize"),
            token: format!("{base}/token"),
        };
        let (settings, vault) = (Arc::new(Settings::default()), Arc::new(Vault::default()));
        let apps = Provider::ALL.map(|p| (p, app(CLIENT, Some(CLIENT_SECRET))));
        let auth = Auth::with(
            settings.clone(),
            vault.clone(),
            apps.into(),
            Some(endpoints),
            browser,
        );
        Rig {
            auth,
            settings,
            vault,
            desk,
        }
    }

    fn desk<T>(&self, change: impl FnOnce(&mut Desk) -> T) -> T {
        change(&mut self.desk.lock().unwrap())
    }

    /// What the consent page does once the user agrees.
    fn approve(&self, url: &str) -> String {
        let asked = query(url);
        let code = "SECRET-code".to_owned();
        let grant = (
            asked["code_challenge"].clone(),
            asked["redirect_uri"].clone(),
        );
        self.desk(|d| d.codes.insert(code.clone(), grant));
        format!(
            "{}/?code={code}&state={}",
            asked["redirect_uri"], asked["state"]
        )
    }

    async fn sign_in(&self, provider: &str, email: &str) -> Result<SignIn> {
        self.auth
            .sign_in(provider, email, |url| {
                tokio::spawn(visit(self.approve(url)));
                Ok(())
            })
            .await
    }

    /// Account 1, signed in, with a token that has `lifetime` seconds left.
    async fn signed_in(&self, lifetime: i64) -> Account {
        let mut sign_in = self.sign_in("gmail", "ann@gmail.com").await.ok().unwrap();
        sign_in.expires_at = oauth::now() + lifetime;
        let server = sign_in.server.clone();
        self.auth.save_sign_in(1, sign_in).unwrap();
        self.desk(|d| d.requests.clear());
        account(AuthKind::OAuth, server)
    }

    /// The same, but nothing is in memory, as after a restart.
    async fn restarted(&self) -> Account {
        let account = self.signed_in(3600).await;
        self.auth.invalidate(1);
        account
    }

    async fn token(&self, account: &Account) -> Result<String> {
        self.auth
            .credential(account)
            .await
            .map(|credential| match credential {
                Credential::Bearer(token) => token,
                Credential::Password(_) => panic!("expected a token"),
            })
    }

    fn requests(&self) -> usize {
        self.desk(|d| d.requests.len())
    }

    fn stored(&self) -> Option<Value> {
        let entry = self.vault.get("account:1:oauth").unwrap()?;
        Some(serde_json::from_str(&entry).unwrap())
    }
}

fn account(auth: AuthKind, server: ServerSettings) -> Account {
    Account {
        id: 1,
        email: server.username.clone(),
        display_name: String::new(),
        color: String::new(),
        signature: String::new(),
        auth,
        server,
        status: "idle".into(),
        last_error: None,
        last_sync: None,
    }
}

fn query(url: &str) -> HashMap<String, String> {
    Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// Opens a page the way a browser would.
async fn visit(url: String) -> (u16, String) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = http.get(url).send().await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

fn is_auth(e: &Error) -> bool {
    matches!(e, Error::Auth(_))
}

fn is_network(e: &Error) -> bool {
    matches!(e, Error::Network(_))
}

fn assert_clean(e: &Error) {
    let text = format!("{e} {e:?}");
    assert!(!text.contains("SECRET"), "{text}");
}

#[tokio::test]
async fn google_sign_in() {
    let rig = Rig::new().await;
    let sign_in = rig.sign_in("gmail", "ann@gmail.com").await.ok().unwrap();
    assert_eq!(sign_in.email, "ann@gmail.com");
    assert_eq!(sign_in.server.imap.host, "imap.gmail.com");
    assert_eq!(sign_in.server.username, "ann@gmail.com");
    let form = rig.desk(|d| d.requests[0].clone());
    assert_eq!(form["client_secret"], CLIENT_SECRET);
    assert!(form["redirect_uri"].starts_with("http://127.0.0.1:"));

    let gmail = account(AuthKind::OAuth, sign_in.server.clone());
    rig.vault.set("account:1:password", "old").unwrap();
    rig.auth.save_sign_in(1, sign_in).unwrap();
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-1");
    assert_eq!(rig.requests(), 1);
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-refresh-0");
    assert_eq!(rig.vault.get("account:1:password").unwrap(), None);
    let settings = format!("{:?}", rig.settings.0.lock().unwrap());
    assert!(!settings.contains("SECRET"));
}

#[tokio::test]
async fn microsoft_uses_the_address_that_signed_in() {
    let rig = Rig::new().await;
    rig.desk(|d| d.claims = json!({"aud": CLIENT, "email": "bob@acme.com", "tid": "acme"}));
    let sign_in = rig.sign_in("outlook", "ann@acme.com").await.ok().unwrap();
    assert_eq!(sign_in.email, "bob@acme.com");
    assert_eq!(sign_in.server.username, "bob@acme.com");
    assert_eq!(sign_in.server.smtp.host, "smtp.office365.com");
}

#[tokio::test]
async fn a_wrong_state_neither_finishes_nor_cancels() {
    let rig = Rig::new().await;
    let pages = Arc::new(Mutex::new(Vec::new()));
    let sign_in = rig.auth.sign_in("gmail", "ann@gmail.com", |url| {
        let good = rig.approve(url);
        let redirect = query(url)["redirect_uri"].clone();
        let pages = pages.clone();
        tokio::spawn(async move {
            // A spare connection that never says anything.
            let _idle = TcpStream::connect(redirect.trim_start_matches("http://")).await;
            for path in [
                "?code=evil&state=wrong",
                "?error=access_denied&state=wrong",
                "?code=evil",
                "favicon.ico",
            ] {
                let page = visit(format!("{redirect}/{path}")).await;
                pages.lock().unwrap().push(page);
            }
            let page = visit(good).await;
            pages.lock().unwrap().push(page);
        });
        Ok(())
    });
    assert!(sign_in.await.is_ok());
    assert_eq!(rig.requests(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let pages = pages.lock().unwrap();
    let statuses: Vec<u16> = pages.iter().map(|(status, _)| *status).collect();
    assert_eq!(statuses, [400, 400, 400, 404, 200]);
    assert!(
        pages
            .iter()
            .all(|(_, body)| !body.contains("evil") && !body.contains("SECRET"))
    );
}

#[tokio::test]
async fn only_a_wrong_state_runs_into_the_timeout() {
    let rig = Rig::with_timeout(Duration::from_millis(400)).await;
    let outcome = rig
        .auth
        .sign_in("gmail", "", |url| {
            tokio::spawn(visit(format!(
                "{}/?code=x&state=wrong",
                query(url)["redirect_uri"]
            )));
            Ok(())
        })
        .await;
    let e = outcome.err().unwrap();
    assert!(is_auth(&e) && e.to_string().contains("in time"), "{e}");
    assert_eq!(rig.requests(), 0);
}

#[tokio::test]
async fn denied_consent() {
    let rig = Rig::new().await;
    for (error, expected) in [
        ("access_denied", "not allowed"),
        ("%3Cb%3ESECRET", "unknown error"),
    ] {
        let outcome = rig
            .auth
            .sign_in("gmail", "ann@gmail.com", |url| {
                let asked = query(url);
                let url = format!(
                    "{}/?error={error}&state={}",
                    asked["redirect_uri"], asked["state"]
                );
                tokio::spawn(visit(url));
                Ok(())
            })
            .await;
        let e = outcome.err().unwrap();
        assert!(is_auth(&e) && e.to_string().contains(expected), "{e}");
        assert_clean(&e);
    }
    assert_eq!(rig.requests(), 0);
}

#[tokio::test]
async fn bad_code() {
    let rig = Rig::new().await;
    let outcome = rig
        .auth
        .sign_in("gmail", "ann@gmail.com", |url| {
            let url = rig.approve(url).replace("SECRET-code", "SECRET-other");
            tokio::spawn(visit(url));
            Ok(())
        })
        .await;
    let e = outcome.err().unwrap();
    assert!(is_auth(&e), "{e}");
    assert_clean(&e);
}

#[tokio::test]
async fn sign_in_needs_mail_access_and_a_refresh_token() {
    let rig = Rig::new().await;
    rig.desk(|d| d.scope = Some("openid https://www.googleapis.com/auth/userinfo.email"));
    let e = rig.sign_in("gmail", "").await.err().unwrap();
    assert!(e.to_string().contains("not given access"), "{e}");
    rig.desk(|d| d.scope = Some("openid https://mail.google.com/"));
    assert!(rig.sign_in("gmail", "").await.is_ok());
    rig.desk(|d| d.refresh_token = None);
    let e = rig.sign_in("gmail", "").await.err().unwrap();
    assert!(e.to_string().contains("stay signed in"), "{e}");
}

#[tokio::test]
async fn sign_in_reports_a_missing_client_and_a_broken_browser() {
    let rig = Rig::new().await;
    let fail = |_: &str| Err(Error::Invalid("no browser".into()));
    let e = rig.auth.sign_in("gmail", "", fail).await.err().unwrap();
    assert_eq!(e.to_string(), "no browser");
    let without = rig.other_build(Vec::new());
    for provider in ["gmail", "yahoo"] {
        let outcome = without
            .sign_in(provider, "", |_| panic!("no browser wanted"))
            .await;
        assert!(matches!(outcome.err().unwrap(), Error::Invalid(_)));
    }
}

#[tokio::test]
async fn dropping_the_future_closes_the_port() {
    let rig = Rig::new().await;
    let opened = Mutex::new(None);
    let sign_in = rig.auth.sign_in("gmail", "", |url| {
        *opened.lock().unwrap() = Some(query(url)["redirect_uri"].clone());
        Ok(())
    });
    assert!(timeout(Duration::from_millis(300), sign_in).await.is_err());
    let redirect = opened.lock().unwrap().take().unwrap();
    let address = redirect.trim_start_matches("http://");
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn refreshes_shortly_before_expiry() {
    let rig = Rig::new().await;
    let gmail = rig.signed_in(3600).await;
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-1");
    let mut access = Access::new("SECRET-access-1".into(), oauth::now() + 200);
    access.expire_early();
    rig.auth.shared.slots.get(1).state().access = Some(access);
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
    assert_eq!(rig.requests(), 1);
}

#[tokio::test]
async fn keeps_rotated_refresh_tokens() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-refresh-0");
    rig.desk(|d| d.rotate = true);
    for n in 3..5 {
        rig.auth.invalidate(1);
        assert_eq!(
            rig.token(&gmail).await.unwrap(),
            format!("SECRET-access-{n}")
        );
        assert_eq!(
            rig.stored().unwrap()["refreshToken"],
            format!("SECRET-refresh-{n}")
        );
    }
}

#[tokio::test]
async fn a_rotated_token_survives_a_locked_keychain() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    rig.desk(|d| d.rotate = true);
    rig.vault.refuse_writes.store(true, Ordering::SeqCst);
    assert!(rig.token(&gmail).await.is_ok());
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-refresh-0");
    rig.auth.invalidate(1);
    assert!(rig.token(&gmail).await.is_ok());
    // Saved at the next chance, even without another rotation.
    rig.vault.refuse_writes.store(false, Ordering::SeqCst);
    rig.desk(|d| d.rotate = false);
    rig.auth.invalidate(1);
    assert!(rig.token(&gmail).await.is_ok());
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-refresh-3");
}

#[tokio::test]
async fn a_revoked_grant_asks_to_sign_in_again() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    rig.desk(|d| d.refresh_token = Some("SECRET-revoked".into()));
    let e = rig.token(&gmail).await.unwrap_err();
    assert!(
        is_auth(&e) && e.to_string().contains("sign in again"),
        "{e}"
    );
    assert_clean(&e);
}

#[tokio::test]
async fn trouble_at_the_server_never_signs_out() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    for (status, body) in [
        (500, "SECRET oops"),
        (503, r#"{"error":"invalid_grant"}"#),
        (429, r#"{"error":"rate_limit"}"#),
        (400, r#"{"error":"temporarily_unavailable"}"#),
        (403, "<html>SECRET proxy</html>"),
        (302, ""),
        (200, "<html>SECRET portal</html>"),
        (200, r#"{"access_token":["SECRET"]}"#),
    ] {
        rig.desk(|d| d.mood = Mood::Reply(status, body.into()));
        let e = rig.token(&gmail).await.unwrap_err();
        assert!(is_network(&e), "{status} {body}: {e:?}");
        assert_clean(&e);
    }
    rig.desk(|d| d.mood = Mood::Normal);
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
}

/// Google's answer once the client a sign-in was issued to is gone.
#[tokio::test]
async fn a_deleted_client_asks_for_a_new_sign_in() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    for code in ["deleted_client", "disabled_client"] {
        let body = format!("{{\"error\":\"{code}\"}}");
        rig.desk(|d| d.mood = Mood::Reply(401, body));
        let e = rig.token(&gmail).await.unwrap_err();
        assert!(
            is_auth(&e) && e.to_string().contains("sign in again"),
            "{e:?}"
        );
    }
}

#[tokio::test]
async fn an_unreachable_server_is_a_network_error() {
    let mut rig = Rig::new().await;
    let gmail = rig.restarted().await;
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let endpoint = format!("http://{closed}/SECRET");
    let endpoints = Endpoints {
        authorize: endpoint.clone(),
        token: endpoint,
    };
    rig.auth = Auth::with(
        rig.settings.clone(),
        rig.vault.clone(),
        vec![(Provider::Google, app(CLIENT, Some(CLIENT_SECRET)))],
        Some(endpoints),
        Duration::ZERO,
    );
    let e = rig.token(&gmail).await.unwrap_err();
    assert!(is_network(&e), "{e:?}");
    assert_clean(&e);
}

#[tokio::test]
async fn a_failed_early_refresh_keeps_the_working_token() {
    let rig = Rig::new().await;
    let gmail = rig.signed_in(3600).await;
    let slot = rig.auth.shared.slots.get(1);
    // Issued an hour ago with two minutes left.
    let mut access = Access::new("still-good".into(), oauth::now() + 120);
    access.expire_early();
    slot.state().access = Some(access);
    rig.desk(|d| d.mood = Mood::Reply(503, String::new()));
    assert_eq!(rig.token(&gmail).await.unwrap(), "still-good");
    assert_eq!(rig.requests(), 1);
    // Unless the mail server has already turned it down.
    rig.auth.invalidate(1);
    assert!(is_network(&rig.token(&gmail).await.unwrap_err()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_callers_share_one_refresh() {
    let rig = Arc::new(Rig::new().await);
    let gmail = rig.restarted().await;
    let crowd = |rig: &Arc<Rig>| {
        let calls: Vec<_> = (0..20)
            .map(|_| {
                let (rig, gmail) = (rig.clone(), gmail.clone());
                tokio::spawn(async move { rig.token(&gmail).await })
            })
            .collect();
        async move {
            let mut answers = Vec::new();
            for call in calls {
                answers.push(call.await.unwrap());
            }
            answers
        }
    };
    rig.desk(|d| d.delay = Duration::from_millis(200));
    for answer in crowd(&rig).await {
        assert_eq!(answer.unwrap(), "SECRET-access-2");
    }
    assert_eq!(rig.requests(), 1);

    // A failure is shared too, instead of twenty retries in a row.
    rig.auth.invalidate(1);
    rig.desk(|d| d.mood = Mood::Reply(500, String::new()));
    for answer in crowd(&rig).await {
        assert!(is_network(&answer.unwrap_err()));
    }
    assert_eq!(rig.requests(), 2);
}

#[tokio::test]
async fn invalidate_refreshes_once() {
    let rig = Rig::new().await;
    let gmail = rig.signed_in(3600).await;
    rig.auth.invalidate(1);
    rig.auth.invalidate(1);
    for _ in 0..3 {
        assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
    }
    assert_eq!(rig.requests(), 1);
}

#[tokio::test]
async fn a_caller_that_gives_up_does_not_lose_the_rotated_token() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    rig.desk(|d| {
        d.rotate = true;
        d.delay = Duration::from_millis(200);
    });
    assert!(
        timeout(Duration::from_millis(100), rig.token(&gmail))
            .await
            .is_err()
    );
    assert_eq!(rig.token(&gmail).await.unwrap(), "SECRET-access-2");
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-refresh-2");
    assert_eq!(rig.requests(), 1);
}

#[tokio::test]
async fn a_refresh_cannot_undo_forget_or_a_new_sign_in() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    rig.desk(|d| {
        d.rotate = true;
        d.delay = Duration::from_millis(200);
    });
    let forget = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        rig.auth.forget(1).unwrap();
    };
    let (answer, ()) = tokio::join!(rig.token(&gmail), forget);
    assert!(is_auth(&answer.unwrap_err()));
    assert_eq!(rig.stored(), None);

    rig.desk(|d| d.delay = Duration::ZERO);
    let old = rig.restarted().await;
    let next = SignIn {
        email: "ann@gmail.com".into(),
        server: old.server.clone(),
        refresh_token: "SECRET-new-refresh".into(),
        access_token: "SECRET-new-access".into(),
        expires_at: oauth::now() + 3600,
        client_id: CLIENT.into(),
    };
    rig.desk(|d| d.delay = Duration::from_millis(200));
    let replace = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        rig.auth.save_sign_in(1, next).unwrap();
    };
    let (answer, ()) = tokio::join!(rig.token(&old), replace);
    assert_eq!(answer.unwrap(), "SECRET-new-access");
    assert_eq!(rig.stored().unwrap()["refreshToken"], "SECRET-new-refresh");
}

#[tokio::test]
async fn a_sign_in_of_another_build_has_to_be_repeated() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    for apps in [vec![], vec![(Provider::Google, app("another", None))]] {
        let auth = rig.other_build(apps);
        assert!(is_auth(&auth.credential(&gmail).await.err().unwrap()));
    }
    assert_eq!(rig.requests(), 0);
}

/// Accounts from version 0.1.0 were signed in with the user's own registration.
#[tokio::test]
async fn accounts_signed_in_with_an_own_client_keep_working() {
    let rig = Rig::new().await;
    let gmail = rig.restarted().await;
    let own = json!({ "gmail": { "clientId": CLIENT } });
    rig.settings.set_setting("oauth_clients", &own).unwrap();
    rig.vault
        .set("oauth:gmail:client-secret", CLIENT_SECRET)
        .unwrap();
    let auth = rig.other_build(vec![(Provider::Google, app("built-in", Some("s")))]);
    assert!(auth.credential(&gmail).await.is_ok());
    let form = rig.desk(|d| d.requests.last().unwrap().clone());
    assert_eq!(form["client_id"], CLIENT);
    assert_eq!(form["client_secret"], CLIENT_SECRET);
}

#[tokio::test]
async fn passwords() {
    let rig = Rig::new().await;
    let gmail = rig.signed_in(3600).await;
    let account = account(AuthKind::Password, gmail.server);
    assert!(is_auth(&rig.auth.credential(&account).await.err().unwrap()));
    rig.auth.save_password(1, "hunter2").unwrap();
    assert_eq!(rig.stored(), None);
    let credential = rig.auth.credential(&account).await.ok().unwrap();
    assert!(matches!(credential, Credential::Password(p) if p == "hunter2"));
    rig.auth.forget(1).unwrap();
    assert!(is_auth(&rig.auth.credential(&account).await.err().unwrap()));
}

#[tokio::test]
async fn only_registered_providers_are_offered() {
    let rig = Rig::new().await;
    assert_eq!(rig.auth.oauth_providers(), ["gmail", "outlook"]);
    let google = rig.other_build(vec![(Provider::Google, app(CLIENT, None))]);
    assert_eq!(google.oauth_providers(), ["gmail"]);
    assert!(rig.other_build(Vec::new()).oauth_providers().is_empty());
}

#[tokio::test]
async fn real_endpoints_refuse_plain_http() {
    let auth = Auth::new(Arc::new(Settings::default()), Arc::new(Vault::default()));
    for provider in Provider::ALL {
        let endpoints = auth.endpoints(provider);
        assert!(
            endpoints.authorize.starts_with("https://") && endpoints.token.starts_with("https://")
        );
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let e = auth.http().unwrap().post(url).send().await.unwrap_err();
    assert!(e.is_builder(), "{e:?}");
}

/// Tauri commands and spawned tasks need these.
#[test]
fn futures_are_send() {
    fn send<T: Send>(_: T) {}
    fn check(auth: &Auth, account: &Account) {
        send(auth.sign_in("gmail", "", |_| Ok(())));
        send(auth.credential(account));
        send(detect("ann@example.com"));
    }
    let _ = check;
}
