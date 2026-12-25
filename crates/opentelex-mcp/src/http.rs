//! The web side: guards, OAuth endpoints and the way to the tools.
//!
//! Any program on this computer and any web page the user opens can send
//! requests here, so nothing is answered before `Host` and `Origin` are checked.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::rejection::{FormRejection, JsonRejection};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, HOST, ORIGIN, REFERRER_POLICY,
    RETRY_AFTER, WWW_AUTHENTICATE, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Extension, Form, Json, Router};
use futures_util::StreamExt;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::handler::{Caller, Handler};
use crate::oauth::{
    ACCESS_LIFE, Authorize, Here, Progress, REQUEST_LIFE, Refused, RefusedKind, Registration,
    SCOPES, TokenRequest,
};
use crate::render;
use crate::server::Shared;

const MAX_BODY: usize = 1024 * 1024;
const MAX_FORM: usize = 16 * 1024;
/// For everything but a tool call, which may wait for the user.
const TIME_LIMIT: Duration = Duration::from_secs(10);

type Mcp = StreamableHttpService<Handler, NeverSessionManager>;

#[derive(Clone)]
struct Web {
    shared: Arc<Shared>,
    port: u16,
    public: Option<String>,
    mcp: Mcp,
}

pub fn router(
    shared: Arc<Shared>,
    port: u16,
    public: Option<String>,
    stop: CancellationToken,
) -> Router {
    // Without sessions there is none to steal, every request shows its token,
    // and a restart of Opentelex goes unnoticed.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_max_request_body_bytes(MAX_BODY)
        .with_cancellation_token(stop)
        // `guard` does this for all paths, and knows the port.
        .disable_allowed_hosts();
    let handler = Handler::new(shared.clone());
    let mcp = StreamableHttpService::new(move || Ok(handler.clone()), Arc::default(), config);
    let web = Web {
        shared,
        port,
        public,
        mcp,
    };
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(server_metadata),
        )
        .route("/register", post(register))
        .route("/authorize", get(authorize))
        .route("/authorize/status", get(status))
        .route("/token", post(token))
        .route("/revoke", post(revoke))
        .route("/mcp", any(tools))
        .layer(DefaultBodyLimit::max(MAX_FORM))
        .layer(from_fn_with_state(web.clone(), guard))
        .with_state(web)
}

// ---- Guards ----

/// The address the request was made to, if it is one of ours. A web page that
/// points its own name at this computer (DNS rebinding) gives itself away here.
fn origin_asked(web: &Web, headers: &HeaderMap, uri: &Uri) -> Option<String> {
    let mut hosts = headers.get_all(HOST).iter();
    let host = hosts.next()?.to_str().ok()?.to_ascii_lowercase();
    if hosts.next().is_some()
        || uri
            .authority()
            .is_some_and(|a| !a.as_str().eq_ignore_ascii_case(&host))
    {
        return None;
    }
    for name in ["127.0.0.1", "localhost", "[::1]"] {
        if host == format!("{name}:{}", web.port) {
            return Some(format!("http://{host}"));
        }
    }
    let public = web.public.as_ref()?;
    let name = public.strip_prefix("https://")?;
    (host == name || host.strip_suffix(":443") == Some(name)).then(|| public.clone())
}

fn here(web: &Web, origin: String) -> Here {
    let origins = if web.public.as_ref() == Some(&origin) {
        vec![origin.clone()]
    } else {
        ["127.0.0.1", "localhost", "[::1]"]
            .iter()
            .map(|n| format!("http://{n}:{}", web.port))
            .collect()
    };
    Here {
        issuer: origin,
        audience: format!("{}/mcp", origins[0]),
        accepts: origins
            .iter()
            .flat_map(|o| ["", "/", "/mcp", "/mcp/"].map(|p| format!("{o}{p}")))
            .collect(),
    }
}

async fn guard(State(web): State<Web>, mut request: Request, next: Next) -> Response {
    let Some(origin) = origin_asked(&web, request.headers(), request.uri()) else {
        return (StatusCode::MISDIRECTED_REQUEST, "Wrong host").into_response();
    };
    // Apps send no Origin. Browsers do, and only our own page has business here.
    if request
        .headers()
        .get_all(ORIGIN)
        .iter()
        .any(|o| o.as_bytes() != origin.as_bytes())
    {
        return (StatusCode::FORBIDDEN, "Wrong origin").into_response();
    }
    let waits = request.uri().path() == "/mcp";
    request
        .extensions_mut()
        .insert(Arc::new(here(&web, origin)));
    let mut response = if waits {
        next.run(request).await
    } else {
        match timeout(TIME_LIMIT, next.run(request)).await {
            Ok(response) => response,
            Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
        }
    };
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

// ---- OAuth ----

type At = Extension<Arc<Here>>;

async fn resource_metadata(Extension(here): At) -> Json<Value> {
    Json(json!({
        "resource": format!("{}/mcp", here.issuer),
        "authorization_servers": [here.issuer],
        // By the spec the least an app needs. Some apps ask for all that is
        // listed here. The rest is in the server's metadata.
        "scopes_supported": [SCOPES[0]],
        "bearer_methods_supported": ["header"],
        "resource_name": "Opentelex",
    }))
}

async fn server_metadata(Extension(here): At) -> Json<Value> {
    let at = |path: &str| format!("{}{path}", here.issuer);
    Json(json!({
        "issuer": here.issuer,
        "authorization_endpoint": at("/authorize"),
        "token_endpoint": at("/token"),
        "registration_endpoint": at("/register"),
        "revocation_endpoint": at("/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
        "authorization_response_iss_parameter_supported": true,
    }))
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = json!({ "error": self.error, "error_description": self.message });
        let mut response = (status, Json(body)).into_response();
        if status == StatusCode::TOO_MANY_REQUESTS {
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

impl Refused {
    fn status(&self) -> StatusCode {
        match self.kind {
            RefusedKind::Request => StatusCode::BAD_REQUEST,
            RefusedKind::Client => StatusCode::UNAUTHORIZED,
            RefusedKind::TooMany => StatusCode::TOO_MANY_REQUESTS,
            RefusedKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

fn unreadable(error: &'static str, message: String) -> Refused {
    Refused {
        error,
        message,
        kind: RefusedKind::Request,
    }
}

async fn register(
    State(web): State<Web>,
    body: Result<Json<Registration>, JsonRejection>,
) -> Result<Response, Refused> {
    let Json(new) = body.map_err(|e| unreadable("invalid_client_metadata", e.body_text()))?;
    let redirects = new.redirect_uris.clone();
    let client = web
        .shared
        .oauth(move |r, _| r.register(new, render::now()))
        .await??;
    let body = json!({
        "client_id": client.id,
        "client_id_issued_at": render::now(),
        "client_name": client.name,
        "redirect_uris": redirects,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

async fn authorize(
    State(web): State<Web>,
    Extension(here): At,
    query: Result<Query<Authorize>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let asked = match query {
        Err(e) => Err(unreadable("invalid_request", e.body_text())),
        Ok(Query(query)) => web
            .shared
            .oauth(move |r, _| r.ask(query, &here, render::now()))
            .await
            .and_then(|asked| asked),
    };
    let asked = match asked {
        Ok(asked) => asked,
        Err(e) => {
            return page(
                e.status(),
                "This did not work",
                &format!("<p>{}</p>", escape(&e.message)),
                None,
            );
        }
    };
    let request = asked.request;
    let host = web.shared.host.clone();
    host.ask(&request);
    host.changed();
    // So that the question goes away in Opentelex too.
    let shared = web.shared.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(REQUEST_LIFE as u64 + 1)).await;
        shared.host.changed();
    });
    let body = format!(
        "<p>\u{201c}{}\u{201d} wants to connect to your mail. Opentelex asks you about it in its own window.</p>\
         <p>Allow it only if Opentelex shows the same number:</p><p class=\"code\">{}</p>\
         <p id=\"state\" role=\"status\">Waiting for your answer in Opentelex.</p>\
         <noscript><p>Turn on JavaScript for this page to finish.</p></noscript>",
        escape(&request.name),
        request.code
    );
    page(
        StatusCode::OK,
        "Allow this app in Opentelex",
        &body,
        Some(&asked.ticket),
    )
}

const STYLE: &str = "\
:root{color-scheme:light dark}\
body{font:16px/1.5 system-ui,sans-serif;max-width:26rem;margin:18vh auto 0;padding:0 1.5rem}\
h1{font-size:1.25rem;margin:0 0 .75rem}\
.code{font:600 2.5rem/1.2 ui-monospace,monospace;letter-spacing:.2em;margin:.5rem 0 1rem}";

/// The ticket is base64url, so it needs no escaping.
fn script(ticket: &str) -> String {
    format!(
        "const say=t=>document.getElementById('state').textContent=t;\
         const ask=async()=>{{let r;\
         try{{r=await fetch('/authorize/status',{{headers:{{'x-ticket':'{ticket}'}},cache:'no-store'}})}}\
         catch{{say('Opentelex does not answer. Is it still open?');return setTimeout(ask,2000)}}\
         if(!r.ok)return say('This request has run out. Connect again from the app.');\
         const{{next}}=await r.json();\
         if(!next)return setTimeout(ask,700);\
         say('Done. You can close this page.');location.replace(next)}};ask()"
    )
}

fn page(status: StatusCode, title: &str, body: &str, ticket: Option<&str>) -> Response {
    let nonce = format!("{:032x}", rand::random::<u128>());
    let script = ticket
        .map(|t| format!("<script nonce=\"{nonce}\">{}</script>", script(t)))
        .unwrap_or_default();
    let html = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title>\
         <style nonce=\"{nonce}\">{STYLE}</style><h1>{title}</h1>{body}{script}</html>"
    );
    let policy = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; connect-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let mut response = (status, Html(html)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        policy.parse().expect("made of safe characters"),
    );
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// How the question stands, for the page that shows it.
async fn status(State(web): State<Web>, headers: HeaderMap) -> Result<Response, Refused> {
    let ticket = headers
        .get("x-ticket")
        .and_then(|t| t.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let progress = web
        .shared
        .oauth(move |r, _| r.progress(&ticket, render::now()))
        .await?;
    Ok(match progress {
        Progress::Waiting => Json(json!({ "next": null })).into_response(),
        Progress::Go(next) => Json(json!({ "next": next.as_str() })).into_response(),
        Progress::Gone => StatusCode::GONE.into_response(),
    })
}

async fn token(
    State(web): State<Web>,
    Extension(here): At,
    form: Result<Form<TokenRequest>, FormRejection>,
) -> Result<Response, Refused> {
    let Form(request) = form.map_err(|e| unreadable("invalid_request", e.body_text()))?;
    let (before, result, after) = web
        .shared
        .oauth(move |r, mail| {
            let before = r.apps();
            let result = r.token(mail, request, &here, render::now());
            (before, result, r.apps())
        })
        .await?;
    // A new app, or one thrown out for using something twice.
    if before != after {
        web.shared.host.changed();
    }
    let tokens = result?;
    Ok(Json(json!({
        "access_token": tokens.access,
        "token_type": "Bearer",
        "expires_in": ACCESS_LIFE,
        "refresh_token": tokens.refresh,
        "scope": tokens.scope,
    }))
    .into_response())
}

#[derive(Deserialize)]
struct Revoke {
    token: String,
}

async fn revoke(
    State(web): State<Web>,
    form: Result<Form<Revoke>, FormRejection>,
) -> Result<StatusCode, Refused> {
    let Form(Revoke { token }) = form.map_err(|e| unreadable("invalid_request", e.body_text()))?;
    if web
        .shared
        .oauth(move |r, mail| r.revoke(mail, &token))
        .await??
    {
        web.shared.host.changed();
    }
    Ok(StatusCode::OK)
}

// ---- Tools ----

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// Asks for reading only: the user can allow more in Opentelex at any time.
fn unauthorized(here: &Here, with_token: bool) -> Response {
    let error = if with_token {
        "error=\"invalid_token\", "
    } else {
        ""
    };
    let challenge = format!(
        "Bearer {error}resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", scope=\"{}\"",
        here.issuer, SCOPES[0]
    );
    (
        StatusCode::UNAUTHORIZED,
        [(WWW_AUTHENTICATE, challenge)],
        "Sign in first",
    )
        .into_response()
}

async fn tools(State(web): State<Web>, Extension(here): At, request: Request) -> Response {
    let Some(token) = bearer(request.headers()).map(str::to_owned) else {
        return unauthorized(&here, false);
    };
    let audience = here.audience.clone();
    let known = web
        .shared
        .oauth(move |r, mail| {
            let now = render::now();
            r.authenticate(mail, &token, &audience, now)
                .ok_or_else(|| r.may_fail(now))
        })
        .await;
    let (id, live) = match known {
        Ok(Ok(known)) => known,
        Ok(Err(true)) => return unauthorized(&here, true),
        Ok(Err(false)) => {
            return (StatusCode::TOO_MANY_REQUESTS, [(RETRY_AFTER, "60")]).into_response();
        }
        Err(e) => return e.into_response(),
    };

    let (mut parts, body) = request.into_parts();
    let body = match timeout(TIME_LIMIT, to_bytes(body, MAX_BODY)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    // The token has done its work and goes no further.
    parts.headers.remove(AUTHORIZATION);
    let ended = live.ended.clone();
    parts.extensions.insert(Caller { id, live });
    let request = Request::from_parts(parts, Body::from(body));
    tokio::select! {
        response = web.mcp.handle(request) => {
            let (parts, body) = response.into_parts();
            let body = Body::new(body).into_data_stream().take_until(ended.cancelled_owned());
            Response::from_parts(parts, Body::from_stream(body))
        }
        () = ended.cancelled() => unauthorized(&here, true),
    }
}
