//! Authorization code flow with PKCE, for Google and Microsoft.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use missovo_core::models::ServerSettings;
use missovo_core::{Error, Result};
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::address::Address;
use crate::providers;

/// The tenant that holds every personal Microsoft account.
/// https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference
const MICROSOFT_PERSONAL: &str = "9188040d-6c67-4b8c-b112-36a304b66dad";
const GOOGLE_MAIL: &str = "https://mail.google.com/";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Google,
    Microsoft,
}

/// Where to send the user and where to trade codes for tokens.
#[derive(Clone)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
}

/// The registered app.
pub struct App {
    pub id: String,
    pub secret: Option<String>,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Google, Provider::Microsoft];

    pub fn parse(id: &str) -> Result<Provider> {
        Self::ALL.into_iter().find(|p| p.id() == id).ok_or_else(|| {
            Error::Invalid("Missovo can only sign in with Google or Microsoft.".into())
        })
    }

    /// The same names as `ServerSettings::provider`.
    pub fn id(self) -> &'static str {
        match self {
            Provider::Google => "gmail",
            Provider::Microsoft => "outlook",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Google => "Google",
            Provider::Microsoft => "Microsoft",
        }
    }

    pub fn endpoints(self) -> Endpoints {
        let (authorize, token) = match self {
            // https://developers.google.com/identity/protocols/oauth2/native-app
            Provider::Google => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
            ),
            // https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow
            Provider::Microsoft => (
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            ),
        };
        Endpoints {
            authorize: authorize.into(),
            token: token.into(),
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Provider::Google => "https://mail.google.com/ email",
            // https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
            Provider::Microsoft => {
                "https://outlook.office.com/IMAP.AccessAsUser.All \
                 https://outlook.office.com/SMTP.Send offline_access openid email"
            }
        }
    }

    /// Google asks for the IP address. Microsoft ignores the port only for the
    /// name "localhost", and its portal does not accept the address.
    /// https://learn.microsoft.com/en-us/entra/identity-platform/reply-url
    pub fn redirect_uri(self, port: u16) -> String {
        match self {
            Provider::Google => format!("http://127.0.0.1:{port}"),
            Provider::Microsoft => format!("http://localhost:{port}"),
        }
    }
}

/// 256 random bits, fit for a URL.
pub fn random() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::Invalid("This system could not provide random numbers.".into()))?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

pub fn authorize_url(
    provider: Provider,
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    verifier: &str,
    email: &str,
) -> Result<String> {
    let mut url =
        Url::parse(endpoint).map_err(|_| Error::Invalid("Bad sign-in address.".into()))?;
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    let mut query = url.query_pairs_mut();
    query
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", provider.scope())
        .append_pair("state", state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    match provider {
        // Without both of these Google may leave out the refresh token.
        Provider::Google => query
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent"),
        Provider::Microsoft => query.append_pair("response_mode", "query"),
    };
    if !email.is_empty() {
        query.append_pair("login_hint", email);
    }
    drop(query);
    Ok(url.into())
}

pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: i64,
    id_token: Option<String>,
    scope: Option<String>,
}

pub async fn exchange(
    http: &Client,
    provider: Provider,
    endpoint: &str,
    app: &App,
    redirect_uri: &str,
    verifier: &str,
    code: &str,
) -> Result<Tokens> {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let tokens = request(http, provider, endpoint, app, &form).await?;
    // Google lets people untick single permissions.
    let granted = |scope: &String| scope.split(' ').any(|s| s == GOOGLE_MAIL);
    if provider == Provider::Google && !tokens.scope.as_ref().is_none_or(granted) {
        return Err(Error::Auth(
            "Missovo was not given access to your mail. Try again and tick the Gmail box.".into(),
        ));
    }
    Ok(tokens)
}

pub async fn refresh(
    http: &Client,
    provider: Provider,
    endpoint: &str,
    app: &App,
    refresh_token: &str,
) -> Result<Tokens> {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    if provider == Provider::Microsoft {
        form.push(("scope", provider.scope()));
    }
    request(http, provider, endpoint, app, &form).await
}

// No Debug: these hold tokens.
#[derive(Deserialize)]
struct Reply {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
    expires_in: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Errors are written here from scratch: reqwest's and serde's own messages can
/// quote what was sent or received.
async fn request(
    http: &Client,
    provider: Provider,
    endpoint: &str,
    app: &App,
    form: &[(&str, &str)],
) -> Result<Tokens> {
    let name = provider.name();
    let unreachable = |_| Error::Network(format!("{name} sign-in did not respond."));
    let mut form = form.to_vec();
    form.push(("client_id", &app.id));
    if let Some(secret) = &app.secret {
        form.push(("client_secret", secret));
    }
    let asked_at = now();
    let response = http
        .post(endpoint)
        .form(&form)
        .send()
        .await
        .map_err(unreachable)?;
    let status = response.status();
    let body = response.bytes().await.map_err(unreachable)?;
    if status.is_success() {
        // A broken answer says nothing about the account, so it may be retried.
        let reply: Reply = serde_json::from_slice(&body).map_err(|_| {
            Error::Network(format!("{name} sent an answer Missovo could not read."))
        })?;
        let lifetime = reply.expires_in.as_ref().and_then(seconds).unwrap_or(3600);
        return Ok(Tokens {
            access: reply.access_token,
            refresh: reply.refresh_token.filter(|token| !token.is_empty()),
            expires_at: asked_at + lifetime.clamp(0, 86_400),
            id_token: reply.id_token,
            scope: reply.scope,
        });
    }
    match serde_json::from_slice::<Refusal>(&body) {
        Ok(refusal) if status.is_client_error() && status.as_u16() != 429 => {
            Err(refused(provider, &refusal))
        }
        _ => Err(Error::Network(format!(
            "{name} sign-in is having trouble (status {}).",
            status.as_u16()
        ))),
    }
}

fn refused(provider: Provider, refusal: &Refusal) -> Error {
    let name = provider.name();
    match refusal.error.as_str() {
        "invalid_grant" | "interaction_required" | "consent_required" | "login_required" => {
            Error::Auth(format!("{name} needs you to sign in again."))
        }
        "invalid_client" | "unauthorized_client" => Error::Auth(format!(
            "{name} did not accept the client ID or client secret. Check them in Settings."
        )),
        // Google's answer when a desktop client is set up without its secret.
        "invalid_request" if refusal.error_description.contains("client_secret") => Error::Auth(
            format!("{name} also needs the client secret. Add it in Settings."),
        ),
        "server_error" | "temporarily_unavailable" | "slow_down" => {
            Error::Network(format!("{name} sign-in is having trouble."))
        }
        other => Error::Server(format!("{name} answered \"{}\".", plain_code(other))),
    }
}

/// Providers answer with short codes. Anything else is not repeated.
pub fn plain_code(code: &str) -> &str {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    if !code.is_empty() && code.len() <= 48 && code.bytes().all(plain) {
        code
    } else {
        "unknown error"
    }
}

/// Some Microsoft endpoints send numbers as strings.
fn seconds(value: &serde_json::Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64
}

#[derive(Default, Deserialize)]
struct Claims {
    #[serde(default)]
    aud: String,
    email: Option<String>,
    preferred_username: Option<String>,
    tid: Option<String>,
}

/// Who signed in, and the servers for that account. The ID token came straight
/// from the provider over TLS, which OpenID Connect Core 3.1.3.7 accepts in
/// place of checking its signature.
pub fn identity(
    provider: Provider,
    tokens: &Tokens,
    client_id: &str,
    typed: &str,
) -> Result<(String, ServerSettings)> {
    let unreadable = || Error::Server(format!("{} did not say who signed in.", provider.name()));
    let claims = match &tokens.id_token {
        Some(token) => {
            let claims = claims(token).ok_or_else(unreadable)?;
            if !claims.aud.eq_ignore_ascii_case(client_id) {
                return Err(unreadable());
            }
            claims
        }
        None => Claims::default(),
    };
    // Microsoft leaves out the email for some work accounts. The typed address
    // was the login hint, and the mail server still checks it against the token.
    let address = [
        claims.email.as_deref(),
        claims.preferred_username.as_deref(),
        Some(typed),
    ]
    .into_iter()
    .flatten()
    .find_map(|email| Address::parse(email).ok())
    .ok_or_else(unreadable)?;
    let server = match provider {
        Provider::Google => providers::google(&address.full),
        Provider::Microsoft => {
            let personal = match &claims.tid {
                Some(tenant) => tenant == MICROSOFT_PERSONAL,
                None => providers::by_domain(&address.domain, "")
                    .is_some_and(|known| known == providers::microsoft("", true)),
            };
            providers::microsoft(&address.full, personal)
        }
    };
    Ok((address.full, server))
}

fn claims(token: &str) -> Option<Claims> {
    let payload = token.split('.').nth(1)?.trim_end_matches('=');
    serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(url: &str) -> std::collections::HashMap<String, String> {
        Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    fn url_for(provider: Provider) -> String {
        let endpoint = provider.endpoints().authorize;
        // The verifier and challenge from RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let redirect = provider.redirect_uri(4000);
        authorize_url(
            provider,
            &endpoint,
            "id",
            &redirect,
            "st",
            verifier,
            "ann@example.com",
        )
        .unwrap()
    }

    #[test]
    fn google_request() {
        let url = url_for(Provider::Google);
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        let q = query(&url);
        assert_eq!(
            q["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        for (key, value) in [
            ("code_challenge_method", "S256"),
            ("response_type", "code"),
            ("scope", "https://mail.google.com/ email"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("redirect_uri", "http://127.0.0.1:4000"),
            ("login_hint", "ann@example.com"),
            ("state", "st"),
        ] {
            assert_eq!(q[key], value, "{key}");
        }
        assert!(!url.contains("dBjftJeZ4CVP"));
    }

    #[test]
    fn microsoft_request() {
        let url = url_for(Provider::Microsoft);
        assert!(url.starts_with("https://login.microsoftonline.com/common/oauth2/v2.0/authorize?"));
        let q = query(&url);
        assert_eq!(
            q["scope"],
            "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access openid email"
        );
        assert_eq!(q["redirect_uri"], "http://localhost:4000");
        assert!(!q.contains_key("access_type"));
    }

    fn tokens(claims: serde_json::Value) -> Tokens {
        let body = BASE64_URL_SAFE_NO_PAD.encode(claims.to_string());
        Tokens {
            access: "a".into(),
            refresh: None,
            expires_at: 0,
            id_token: Some(format!("e30.{body}.sig")),
            scope: None,
        }
    }

    #[test]
    fn microsoft_tenant_picks_the_outgoing_server() {
        let smtp = |claims| {
            identity(Provider::Microsoft, &tokens(claims), "app", "")
                .unwrap()
                .1
                .smtp
                .host
        };
        let json = |tid: &str| serde_json::json!({"aud": "APP", "email": "a@b.com", "tid": tid});
        assert_eq!(smtp(json(MICROSOFT_PERSONAL)), "smtp-mail.outlook.com");
        assert_eq!(smtp(json("other")), "smtp.office365.com");
        let by_domain = serde_json::json!({"aud": "app", "email": "a@hotmail.com"});
        assert_eq!(smtp(by_domain), "smtp-mail.outlook.com");
    }

    #[test]
    fn identity_checks_the_audience_and_the_address() {
        let who = |claims, typed| identity(Provider::Google, &tokens(claims), "app", typed);
        let other = serde_json::json!({"aud": "someone-else", "email": "a@b.com"});
        assert!(who(other, "a@b.com").is_err());
        let nobody = serde_json::json!({"aud": "app"});
        assert!(who(nobody.clone(), "").is_err());
        assert_eq!(who(nobody, "ann@b.com").unwrap().0, "ann@b.com");
        let odd = serde_json::json!({"aud": "app", "email": "a\r\nb@c.com"});
        assert!(who(odd, "").is_err());
    }

    #[test]
    fn odd_codes_are_not_repeated() {
        assert_eq!(plain_code("invalid_scope"), "invalid_scope");
        assert_eq!(plain_code("<script>"), "unknown error");
        assert_eq!(plain_code(&"x".repeat(100)), "unknown error");
    }
}
