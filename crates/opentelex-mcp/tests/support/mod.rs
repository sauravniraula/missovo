//! The server on a real port, someone playing the app around it, and an rmcp
//! client that has signed in.
#![allow(dead_code, reason = "each test file uses a part of this")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use opentelex_mcp::{AppHost, ConnectRequest, ConnectedApp, Mailbox, McpPermissions, McpServer};
use reqwest::{Client, Response, StatusCode, Url};
use rmcp::model::{CallToolRequestParams, CallToolResult, JsonObject};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Answer = Box<dyn Fn(&str, &Value) -> Result<Value, String> + Send>;

/// Plays the app.
pub struct Host {
    pub answer: Mutex<Answer>,
    /// How long the user takes.
    pub delay: Mutex<Duration>,
    pub seen: Mutex<Vec<(String, Value)>>,
    pub asked: Mutex<Vec<ConnectRequest>>,
    pub changes: AtomicUsize,
}

#[async_trait::async_trait]
impl AppHost for Host {
    async fn run(&self, _: &ConnectedApp, kind: &str, args: Value) -> Result<Value, String> {
        self.seen
            .lock()
            .unwrap()
            .push((kind.to_owned(), args.clone()));
        let delay = *self.delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        self.answer.lock().unwrap()(kind, &args)
    }
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
    }
    fn ask(&self, request: &ConnectRequest) {
        self.asked.lock().unwrap().push(request.clone());
    }
}

impl Host {
    pub fn answers(&self, f: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static) {
        *self.answer.lock().unwrap() = Box::new(f);
    }
    pub fn last(&self) -> (String, Value) {
        self.seen.lock().unwrap().last().unwrap().clone()
    }
}

pub const CALLBACK: &str = "http://localhost:8787/callback";
pub const VERIFIER: &str = "a-verifier-that-is-long-enough-to-be-accepted-here";

pub fn permissions(changes: bool, send: bool, manage: bool) -> McpPermissions {
    McpPermissions {
        allow_changes: changes,
        allow_send: send,
        allow_manage: manage,
    }
}

pub fn challenge() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER))
}

/// Below the range that outgoing connections take theirs from, which could grab
/// a port between this check and the server's start.
pub fn free_port() -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = std::process::id() as usize * 64;
    loop {
        let port = 20_000 + (start + NEXT.fetch_add(1, Ordering::Relaxed)) % 12_000;
        if std::net::TcpListener::bind(("127.0.0.1", port as u16)).is_ok() {
            return port as u16;
        }
    }
}

#[derive(Clone)]
pub struct Opentelex {
    pub server: McpServer,
    pub host: Arc<Host>,
    pub port: u16,
    pub http: Client,
}

impl Opentelex {
    pub async fn start(mail: Arc<dyn Mailbox>) -> Self {
        Self::start_on(mail, free_port()).await
    }

    pub async fn start_on(mail: Arc<dyn Mailbox>, port: u16) -> Self {
        let host = Arc::new(Host {
            answer: Mutex::new(Box::new(|_, _| Ok(Value::Null))),
            delay: Mutex::default(),
            seen: Mutex::default(),
            asked: Mutex::default(),
            changes: AtomicUsize::default(),
        });
        let server = McpServer::new(mail, host.clone());
        let info = server.apply(true, port, None).await.unwrap();
        assert!(info.running, "{info:?}");
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        Self {
            server,
            host,
            port,
            http,
        }
    }

    pub fn at(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub async fn register(&self, name: &str, redirects: &[&str]) -> Response {
        let body = json!({ "client_name": name, "redirect_uris": redirects });
        self.http
            .post(self.at("/register"))
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    pub async fn registered(&self, name: &str) -> String {
        let response = self.register(name, &[CALLBACK]).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        response.json::<Value>().await.unwrap()["client_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// A correct request, with `change` on top. Null leaves a parameter out.
    pub async fn authorize(&self, client: &str, change: Value) -> Response {
        let mut query = json!({ "response_type": "code", "client_id": client, "redirect_uri": CALLBACK,
            "code_challenge": challenge(), "code_challenge_method": "S256", "state": "a b&c",
            "resource": self.at("/mcp") });
        for (key, value) in change.as_object().unwrap() {
            query[key] = value.clone();
        }
        query.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        self.http
            .get(self.at("/authorize"))
            .query(&query)
            .send()
            .await
            .unwrap()
    }

    /// The ticket in the browser page.
    pub async fn ask(&self, client: &str) -> String {
        let response = self.authorize(client, json!({})).await;
        assert_eq!(response.status(), StatusCode::OK);
        ticket(&response.text().await.unwrap())
    }

    pub async fn status(&self, ticket: &str) -> Response {
        self.http
            .get(self.at("/authorize/status"))
            .header("x-ticket", ticket)
            .send()
            .await
            .unwrap()
    }

    /// What the page sends the browser on to.
    pub async fn next(&self, ticket: &str) -> Url {
        let body: Value = self.status(ticket).await.json().await.unwrap();
        body["next"].as_str().expect("an answer").parse().unwrap()
    }

    pub fn answer(&self, permissions: Option<McpPermissions>) {
        let request = self.server.requests().pop().expect("an open request");
        self.server.answer(&request.id, permissions).unwrap();
    }

    pub async fn code(&self, client: &str, permissions: McpPermissions) -> String {
        let ticket = self.ask(client).await;
        self.answer(Some(permissions));
        parameter(&self.next(&ticket).await, "code").unwrap()
    }

    pub async fn token(&self, form: Value) -> Response {
        let mut form = form;
        form.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        self.http
            .post(self.at("/token"))
            .form(&form)
            .send()
            .await
            .unwrap()
    }

    pub async fn exchange(&self, client: &str, code: &str) -> Response {
        self.token(exchange(client, code)).await
    }

    pub async fn refresh(&self, client: &str, token: &str) -> Response {
        self.token(
            json!({ "grant_type": "refresh_token", "client_id": client, "refresh_token": token }),
        )
        .await
    }

    /// (client id, access token, refresh token)
    pub async fn connect(
        &self,
        name: &str,
        permissions: McpPermissions,
    ) -> (String, String, String) {
        let client = self.registered(name).await;
        let code = self.code(&client, permissions).await;
        let response = self.exchange(&client, &code).await;
        assert_eq!(response.status(), StatusCode::OK);
        let (access, refresh) = tokens(response).await;
        (client, access, refresh)
    }

    /// One call without rmcp's client.
    pub async fn call(&self, token: &str, tool: &str) -> Response {
        self.call_request(token, tool).send().await.unwrap()
    }

    pub fn call_request(&self, token: &str, tool: &str) -> reqwest::RequestBuilder {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": {} } });
        self.http
            .post(self.at("/mcp"))
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18")
            .json(&body)
    }
}

pub fn exchange(client: &str, code: &str) -> Value {
    json!({ "grant_type": "authorization_code", "client_id": client, "code": code, "redirect_uri": CALLBACK,
        "code_verifier": VERIFIER })
}

pub async fn tokens(response: Response) -> (String, String) {
    let body: Value = response.json().await.unwrap();
    let get = |key: &str| {
        body[key]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .to_owned()
    };
    (get("access_token"), get("refresh_token"))
}

pub async fn error(response: Response) -> String {
    let body: Value = response.json().await.unwrap();
    body["error"].as_str().unwrap().to_owned()
}

pub fn ticket(page: &str) -> String {
    let rest = page
        .split_once("'x-ticket':'")
        .expect("a page that waits")
        .1;
    rest.split_once('\'').unwrap().0.to_owned()
}

pub fn parameter(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The client, the server and the app id.
pub struct Session(
    pub RunningService<RoleClient, ()>,
    pub Opentelex,
    pub String,
);

pub fn object(value: Value) -> JsonObject {
    value.as_object().unwrap().clone()
}

impl Session {
    /// A server of its own, and an app that may only read.
    pub async fn with(mail: Arc<dyn Mailbox>) -> Self {
        Self::on(&Opentelex::start(mail).await, "Test").await
    }

    pub async fn on(opentelex: &Opentelex, name: &str) -> Self {
        let (id, access, _) = opentelex.connect(name, McpPermissions::default()).await;
        let config =
            StreamableHttpClientTransportConfig::with_uri(opentelex.at("/mcp")).auth_header(access);
        let client = ().serve(StreamableHttpClientTransport::from_config(config)).await.unwrap();
        Self(client, opentelex.clone(), id)
    }

    /// The user flips the switches.
    pub fn allow(&self, changes: bool, send: bool, manage: bool) {
        self.1
            .server
            .update_app(&self.2, permissions(changes, send, manage))
            .unwrap();
    }

    pub async fn result(&self, tool: &str, args: Value) -> CallToolResult {
        let request = CallToolRequestParams::new(tool.to_owned()).with_arguments(object(args));
        let result = self.0.call_tool(request).await.unwrap();
        assert!(
            result.structured_content.is_none(),
            "structured content would bypass the untrusted block"
        );
        result
    }

    /// (is an error, text)
    pub async fn call(&self, tool: &str, args: Value) -> (bool, String) {
        let result = self.result(tool, args).await;
        assert_eq!(result.content.len(), 1);
        (
            result.is_error.unwrap(),
            result.content[0].as_text().unwrap().text.clone(),
        )
    }

    pub async fn ok(&self, tool: &str, args: Value) -> String {
        let (failed, text) = self.call(tool, args).await;
        assert!(!failed, "{tool}: {text}");
        text
    }

    pub async fn err(&self, tool: &str, args: Value) -> String {
        let (failed, text) = self.call(tool, args).await;
        assert!(failed, "{tool}: {text}");
        text
    }
}

/// (before the block, inside it). Checks that the block is closed exactly once,
/// at the very end.
pub fn split(text: &str) -> (&str, &str) {
    let at = text.find("\n<untrusted-mail-").expect("an untrusted block") + 1;
    let (tag, rest) = text[at..].split_once('\n').unwrap();
    let close = tag.replacen('<', "</", 1);
    let inside = rest
        .strip_suffix(&close)
        .expect("the block ends the result");
    assert!(!inside.contains(&close));
    (&text[..at], inside)
}

/// The JSON objects in a result, one per line.
pub fn rows(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn number_after(text: &str, label: &str) -> i64 {
    let rest = text
        .split_once(label)
        .unwrap_or_else(|| panic!("no {label:?} in {text}"))
        .1;
    rest.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}
