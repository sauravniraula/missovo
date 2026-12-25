//! Connecting, staying connected and being thrown out, over real HTTP.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use opentelex_core::MailAccess;
use opentelex_core::store::Store;
use opentelex_mcp::McpPermissions;
use reqwest::header::{HOST, LOCATION, ORIGIN, WWW_AUTHENTICATE};
use reqwest::{Method, Response, StatusCode, Url};
use rmcp::ServiceExt;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::{AuthClient, AuthorizationRequest, OAuthState};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use support::*;
use tempfile::TempDir;
use tokio::time::{Instant, sleep, timeout};

const READ: McpPermissions = McpPermissions {
    allow_changes: false,
    allow_send: false,
    allow_manage: false,
};

fn store() -> (TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("opentelex.db")).unwrap());
    (dir, store)
}

async fn start() -> (TempDir, Arc<Store>, Opentelex) {
    let (dir, store) = store();
    let opentelex = Opentelex::start(store.clone()).await;
    (dir, store, opentelex)
}

/// Everything any test in this file makes the program log.
fn log() -> Arc<Mutex<Vec<u8>>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    struct Writer(Arc<Mutex<Vec<u8>>>);
    impl Write for Writer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(data)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    LOG.get_or_init(|| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let writer = log.clone();
        tracing_subscriber::fmt()
            .with_env_filter("opentelex_mcp=trace,rmcp::transport::streamable_http_server=debug,rmcp::service=debug,hyper=trace,axum=trace")
            .with_writer(move || Writer(writer.clone()))
            .init();
        log
    })
    .clone()
}

async fn is_unauthorized(response: Response) {
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response.headers()[WWW_AUTHENTICATE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(challenge.contains("invalid_token"), "{challenge}");
}

async fn works(opentelex: &Opentelex, token: &str) {
    let response = opentelex.call(token, "list_accounts").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.text().await.unwrap().contains("result"));
}

/// The text of a result in a server-sent event.
async fn text(response: Response) -> String {
    let body = response.text().await.unwrap();
    let last = body
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data:")?).ok())
        .next_back();
    last.unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn the_oauth_client_of_rmcp() {
    let (_dir, _store, opentelex) = start().await;
    let mut oauth = OAuthState::new(opentelex.at("/mcp"), None).await.unwrap();
    let request =
        AuthorizationRequest::new("http://localhost:4000/callback").with_client_name("rmcp test");
    oauth.start_authorization(request).await.unwrap();
    let url = oauth.get_authorization_url().await.unwrap();
    let page = opentelex.http.get(&url).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let ticket = ticket(&page.text().await.unwrap());

    let asked = opentelex.host.asked.lock().unwrap()[0].clone();
    assert_eq!(
        (asked.name.as_str(), asked.returns_to.as_str()),
        ("rmcp test", "this computer")
    );
    assert_eq!(
        asked.permissions, READ,
        "an app asks for reading unless it wants more"
    );
    opentelex.answer(Some(READ));
    let next = opentelex.next(&ticket).await;
    oauth.handle_callback_url(next.as_str()).await.unwrap();

    let manager = oauth.into_authorization_manager().unwrap();
    let before = manager.get_access_token().await.unwrap();
    manager.refresh_token().await.unwrap();
    assert_ne!(manager.get_access_token().await.unwrap(), before);
    let config = StreamableHttpClientTransportConfig::with_uri(opentelex.at("/mcp"));
    let client = AuthClient::new(reqwest::Client::new(), manager);
    let session =
        ().serve(StreamableHttpClientTransport::with_client(client, config))
            .await
            .unwrap();
    assert_eq!(session.list_all_tools().await.unwrap().len(), 34);
    assert_eq!(opentelex.server.apps().unwrap()[0].name, "rmcp test");
}

#[tokio::test]
async fn how_to_sign_in_can_be_found() {
    let (_dir, _store, opentelex) = start().await;
    let response = opentelex
        .http
        .post(opentelex.at("/mcp"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let expected = format!(
        "Bearer resource_metadata=\"{}\", scope=\"mail.read\"",
        opentelex.at("/.well-known/oauth-protected-resource/mcp")
    );
    assert_eq!(response.headers()[WWW_AUTHENTICATE], expected);
    is_unauthorized(opentelex.call("nonsense", "list_accounts").await).await;

    // Whatever loopback name the user typed into the app has to come back.
    for name in ["127.0.0.1", "localhost"] {
        let origin = format!("http://{name}:{}", opentelex.port);
        let get = async |path: &str| {
            let request = opentelex
                .http
                .get(opentelex.at(path))
                .header(HOST, format!("{name}:{}", opentelex.port));
            request.send().await.unwrap().json::<Value>().await.unwrap()
        };
        for path in [
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-protected-resource/mcp",
        ] {
            let body = get(path).await;
            assert_eq!(body["resource"], format!("{origin}/mcp"));
            assert_eq!(body["authorization_servers"], json!([origin]));
        }
        let body = get("/.well-known/oauth-authorization-server").await;
        assert_eq!(body["issuer"], origin);
        for (key, path) in [
            ("authorization_endpoint", "/authorize"),
            ("token_endpoint", "/token"),
            ("registration_endpoint", "/register"),
            ("revocation_endpoint", "/revoke"),
        ] {
            assert_eq!(body[key], format!("{origin}{path}"));
        }
        assert_eq!(body["code_challenge_methods_supported"], json!(["S256"]));
    }
}

#[tokio::test]
async fn the_page_cannot_approve_and_the_user_can_refuse() {
    let (_dir, _store, opentelex) = start().await;
    let client = opentelex
        .registered("<script>alert(1)</script>\u{202e}\nBank")
        .await;
    let response = opentelex
        .authorize(
            &client,
            json!({ "scope": "mail.read mail.send offline_access" }),
        )
        .await;
    let headers = response.headers().clone();
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'") && policy.contains("default-src 'none'"));
    assert_eq!(
        (&headers["x-frame-options"], &headers["cache-control"]),
        (&"DENY".parse().unwrap(), &"no-store".parse().unwrap())
    );
    let page = response.text().await.unwrap();
    assert!(
        page.contains("&lt;script&gt;alert(1)&lt;/script&gt; Bank")
            && !page.contains("<script>alert"),
        "{page}"
    );
    assert!(!page.contains("<button") && !page.contains("<form") && !page.contains("<a "));

    let request = opentelex.host.asked.lock().unwrap()[0].clone();
    assert!(page.contains(&format!(">{}<", request.code)) && request.code.len() == 4);
    assert!(
        !page.contains(&request.id),
        "the page must not hold what answers the question"
    );
    assert_eq!(request.permissions, permissions(false, true, false));
    assert_eq!(opentelex.server.requests(), std::slice::from_ref(&request));

    let ticket = ticket(&page);
    let waiting: Value = opentelex.status(&ticket).await.json().await.unwrap();
    assert_eq!(waiting, json!({ "next": null }));
    opentelex.server.answer(&request.id, None).unwrap();
    assert!(opentelex.server.requests().is_empty());
    assert!(
        opentelex.server.answer(&request.id, Some(READ)).is_err(),
        "a no stays a no"
    );
    let next = opentelex.next(&ticket).await;
    assert!(next.as_str().starts_with(CALLBACK));
    assert_eq!(parameter(&next, "error").as_deref(), Some("access_denied"));
    assert_eq!(parameter(&next, "state").as_deref(), Some("a b&c"));
    assert_eq!(parameter(&next, "iss"), Some(opentelex.at("")));
    assert_eq!(parameter(&next, "code"), None);
    assert!(opentelex.server.apps().unwrap().is_empty());
    assert_eq!(opentelex.status("guess").await.status(), StatusCode::GONE);
}

#[tokio::test]
async fn bad_redirects_and_requests_go_nowhere() {
    let (_dir, _store, opentelex) = start().await;
    for bad in [
        "javascript:alert(1)",
        "data:text/html,x",
        "http://127.0.0.1.evil.example/cb",
        "http://localhost.evil.example/cb",
        "http://localhost@evil.example/cb",
        "http://evil.example/cb",
        "vscode://evil/cb",
        "https://good.example/cb#frag",
    ] {
        // One bad address spoils the others.
        let response = opentelex.register("x", &[CALLBACK, bad]).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(error(response).await, "invalid_redirect_uri");
    }
    assert_eq!(
        opentelex.register("x", &[]).await.status(),
        StatusCode::BAD_REQUEST
    );
    // As Cursor does it.
    let cursor = [
        "cursor://anysphere.cursor-mcp/oauth/callback",
        "https://www.cursor.com/agents/mcp/oauth/callback",
        CALLBACK,
    ];
    let response = opentelex.register("Cursor", &cursor).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let client = response.json::<Value>().await.unwrap()["client_id"]
        .as_str()
        .unwrap()
        .to_owned();

    for change in [
        json!({ "redirect_uri": "https://evil.example/cb" }),
        json!({ "redirect_uri": "https://www.cursor.com/agents/mcp/oauth/callback/x" }),
        json!({ "redirect_uri": "http://localhost.evil.example:8787/callback" }),
        json!({ "redirect_uri": "http://localhost:8787/other" }),
        json!({ "redirect_uri": null }),
        json!({ "client_id": "unknown" }),
        json!({ "response_type": "token" }),
        json!({ "code_challenge": null }),
        json!({ "code_challenge": "short" }),
        json!({ "code_challenge_method": "plain" }),
        json!({ "code_challenge_method": null }),
        json!({ "resource": "https://other.example/mcp" }),
    ] {
        let response = opentelex.authorize(&client, change.clone()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{change}");
        assert!(response.headers().get(LOCATION).is_none());
        let page = response.text().await.unwrap();
        assert!(
            !page.contains("evil") && !page.contains("<script"),
            "{page}"
        );
    }
    assert!(
        opentelex.host.asked.lock().unwrap().is_empty(),
        "the user is not bothered"
    );

    for (redirect, returns_to) in [
        (
            "https://www.cursor.com/agents/mcp/oauth/callback",
            "www.cursor.com",
        ),
        ("cursor://anysphere.cursor-mcp/oauth/callback", "cursor://"),
        ("http://localhost:61000/callback", "this computer"),
    ] {
        let response = opentelex
            .authorize(&client, json!({ "redirect_uri": redirect }))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{redirect}");
        assert_eq!(opentelex.server.requests()[0].returns_to, returns_to);
        let ticket = ticket(&response.text().await.unwrap());
        opentelex.answer(None);
        assert!(opentelex.next(&ticket).await.as_str().starts_with(redirect));
    }
}

#[tokio::test]
async fn a_code_works_once_and_only_for_its_app() {
    let (_dir, _store, opentelex) = start().await;
    let client = opentelex.registered("A").await;
    let other = opentelex.registered("B").await;
    for change in [
        json!({ "code_verifier": "another-verifier-that-is-long-enough-as-well-ok" }),
        json!({ "code_verifier": null }),
        json!({ "client_id": other }),
        json!({ "redirect_uri": "http://localhost:8788/callback" }),
    ] {
        let code = opentelex.code(&client, READ).await;
        let mut form = exchange(&client, &code);
        for (key, value) in change.as_object().unwrap() {
            form[key] = value.clone();
        }
        let response = opentelex.token(form).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{change}");
        assert_eq!(error(response).await, "invalid_grant");
        // It is burnt now, even for who does it right.
        assert_eq!(
            error(opentelex.exchange(&client, &code).await).await,
            "invalid_grant"
        );
    }
    assert!(opentelex.server.apps().unwrap().is_empty());

    let code = opentelex.code(&client, READ).await;
    let mut form = exchange(&client, &code);
    form["resource"] = json!("https://other.example/mcp");
    assert_eq!(error(opentelex.token(form).await).await, "invalid_target");
    let response = opentelex.exchange("unknown", &code).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(error(response).await, "invalid_client");
    let form = json!({ "grant_type": "password", "client_id": client });
    assert_eq!(
        error(opentelex.token(form).await).await,
        "unsupported_grant_type"
    );

    let (access, _) = tokens(opentelex.exchange(&client, &code).await).await;
    works(&opentelex, &access).await;
    // Used twice: one of the two is a thief, so nobody keeps access.
    assert_eq!(
        error(opentelex.exchange(&client, &code).await).await,
        "invalid_grant"
    );
    is_unauthorized(opentelex.call(&access, "list_accounts").await).await;
    assert!(opentelex.server.apps().unwrap().is_empty());
}

#[tokio::test]
async fn refresh_tokens_rotate() {
    let (_dir, _store, opentelex) = start().await;
    let (client, access, first) = opentelex.connect("A", READ).await;
    let (_, other_access, other) = opentelex.connect("B", READ).await;
    assert_eq!(
        error(opentelex.refresh(&client, &other).await).await,
        "invalid_grant"
    );
    assert_eq!(
        error(opentelex.refresh(&client, "made.up").await).await,
        "invalid_grant"
    );

    let (second_access, second) = tokens(opentelex.refresh(&client, &first).await).await;
    works(&opentelex, &access).await;
    works(&opentelex, &second_access).await;
    let (third_access, third) = tokens(opentelex.refresh(&client, &second).await).await;
    works(&opentelex, &third_access).await;

    let changes = opentelex
        .host
        .changes
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        error(opentelex.refresh(&client, &first).await).await,
        "invalid_grant"
    );
    for token in [&access, &second_access, &third_access] {
        is_unauthorized(opentelex.call(token, "list_accounts").await).await;
    }
    // Tells the app to register again.
    assert_eq!(
        error(opentelex.refresh(&client, &third).await).await,
        "invalid_client"
    );
    assert!(
        opentelex
            .host
            .changes
            .load(std::sync::atomic::Ordering::Relaxed)
            > changes,
        "the window hears of it"
    );
    works(&opentelex, &other_access).await;
}

#[tokio::test]
async fn tokens_run_out() {
    let (_dir, store, opentelex) = start().await;
    let (client, access, refresh) = opentelex.connect("A", READ).await;
    opentelex.server.stop().await;

    // An hour passes, as far as the access token knows.
    let mut stored = store.setting("mcp_apps").unwrap().unwrap();
    let now = jiff::Timestamp::now().as_second();
    let expires = stored[0]["access"][0]["expiresAt"].as_i64().unwrap();
    assert!((3_590..=3_600).contains(&(expires - now)));
    let expires = stored[0]["refresh"]["expiresAt"].as_i64().unwrap();
    assert!((60 * 86_400 - 10..=60 * 86_400).contains(&(expires - now)));
    stored[0]["access"][0]["expiresAt"] = json!(now - 1);
    store.set_setting("mcp_apps", &stored).unwrap();
    let opentelex = Opentelex::start_on(store.clone(), opentelex.port).await;
    is_unauthorized(opentelex.call(&access, "list_accounts").await).await;
    let (access, refresh) = tokens(opentelex.refresh(&client, &refresh).await).await;
    works(&opentelex, &access).await;
    opentelex.server.stop().await;

    let mut stored = store.setting("mcp_apps").unwrap().unwrap();
    stored[0]["refresh"]["expiresAt"] = json!(now - 1);
    store.set_setting("mcp_apps", &stored).unwrap();
    let opentelex = Opentelex::start_on(store, opentelex.port).await;
    assert_eq!(
        error(opentelex.refresh(&client, &refresh).await).await,
        "invalid_grant"
    );
    // The app knows how to go on: it asks the user again under the same id.
    let code = opentelex.code(&client, READ).await;
    assert_eq!(
        opentelex.exchange(&client, &code).await.status(),
        StatusCode::OK
    );
    assert_eq!(opentelex.server.apps().unwrap().len(), 1);
}

/// Starts a call the user never answers, and waits until it is under way.
async fn stuck_call(
    opentelex: &Opentelex,
    access: &str,
) -> tokio::task::JoinHandle<reqwest::Result<String>> {
    *opentelex.host.delay.lock().unwrap() = Duration::from_secs(60);
    let calls = opentelex.host.seen.lock().unwrap().len();
    let request = opentelex.call_request(access, "sync_now");
    let call = tokio::spawn(async move { request.send().await?.text().await });
    while opentelex.host.seen.lock().unwrap().len() == calls {
        sleep(Duration::from_millis(10)).await;
    }
    call
}

async fn ends_without_a_result(call: tokio::task::JoinHandle<reqwest::Result<String>>) {
    let started = Instant::now();
    let result = timeout(Duration::from_secs(5), call)
        .await
        .expect("cut off")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!result.is_ok_and(|body| body.contains("\"result\"")));
}

#[tokio::test]
async fn disconnecting_cuts_off_what_is_open() {
    let (_dir, _store, opentelex) = start().await;
    let (id, access, refresh) = opentelex.connect("A", READ).await;
    let (_, other, _) = opentelex.connect("B", READ).await;
    let call = stuck_call(&opentelex, &access).await;
    let bystander = stuck_call(&opentelex, &other).await;
    opentelex.server.disconnect(&id).unwrap();
    ends_without_a_result(call).await;
    assert!(!bystander.is_finished());
    is_unauthorized(opentelex.call(&access, "list_accounts").await).await;
    assert_eq!(
        error(opentelex.refresh(&id, &refresh).await).await,
        "invalid_client"
    );
    assert!(opentelex.server.disconnect(&id).is_err());
    works(&opentelex, &other).await;

    // An app can also leave by itself.
    let revoke = async |token: &str| {
        let form = [("token", token)];
        opentelex
            .http
            .post(opentelex.at("/revoke"))
            .form(&form)
            .send()
            .await
            .unwrap()
            .status()
    };
    assert_eq!(revoke("unknown").await, StatusCode::OK);
    assert_eq!(opentelex.server.apps().unwrap().len(), 1);
    assert_eq!(revoke(&other).await, StatusCode::OK);
    is_unauthorized(opentelex.call(&other, "list_accounts").await).await;
    let (_, access, refresh) = opentelex.connect("C", READ).await;
    assert_eq!(revoke(&refresh).await, StatusCode::OK);
    is_unauthorized(opentelex.call(&access, "list_accounts").await).await;
    assert!(opentelex.server.apps().unwrap().is_empty());
}

#[tokio::test]
async fn turning_the_server_off_ends_everything_open_and_keeps_the_apps() {
    let (_dir, _store, opentelex) = start().await;
    let session = Session::on(&opentelex, "A").await;
    let (id, access, refresh) = opentelex
        .connect("B", permissions(true, false, false))
        .await;
    let ticket = opentelex.ask(&opentelex.registered("C").await).await;
    let call = stuck_call(&opentelex, &access).await;
    let apps = opentelex.server.apps().unwrap();
    assert_eq!(apps.len(), 2);

    let before = opentelex
        .host
        .changes
        .load(std::sync::atomic::Ordering::Relaxed);
    let info = opentelex
        .server
        .apply(false, opentelex.port, None)
        .await
        .unwrap();
    assert_eq!(
        (info.enabled, info.running, info.error),
        (false, false, None)
    );
    assert!(
        opentelex
            .host
            .changes
            .load(std::sync::atomic::Ordering::Relaxed)
            > before
    );
    ends_without_a_result(call).await;
    assert!(
        opentelex
            .call_request(&access, "list_accounts")
            .send()
            .await
            .is_err(),
        "nothing listens"
    );
    assert!(session.0.list_all_tools().await.is_err());
    assert!(
        opentelex.server.requests().is_empty(),
        "an open question is withdrawn"
    );
    let kept = opentelex.server.apps().unwrap();
    assert_eq!(
        kept.iter().map(|a| &a.id).collect::<Vec<_>>(),
        apps.iter().map(|a| &a.id).collect::<Vec<_>>()
    );

    *opentelex.host.delay.lock().unwrap() = Duration::ZERO;
    assert!(
        opentelex
            .server
            .apply(true, opentelex.port, None)
            .await
            .unwrap()
            .running
    );
    works(&opentelex, &access).await;
    session.ok("list_accounts", json!({})).await;
    assert_eq!(
        opentelex.refresh(&id, &refresh).await.status(),
        StatusCode::OK
    );
    assert!(
        opentelex
            .server
            .apps()
            .unwrap()
            .iter()
            .any(|a| a.id == id && a.permissions.allow_changes)
    );
    assert_eq!(opentelex.status(&ticket).await.status(), StatusCode::GONE);
}

#[tokio::test]
async fn permissions_apply_at_once_and_to_one_app() {
    let (_dir, _store, opentelex) = start().await;
    let (a, b) = (
        Session::on(&opentelex, "A").await,
        Session::on(&opentelex, "B").await,
    );
    let read = json!({ "thread_ids": [1], "action": "read" });
    assert!(
        a.err("update_threads", read.clone())
            .await
            .contains("Make changes")
    );
    a.allow(true, false, false);
    assert!(
        !a.err("update_threads", read.clone())
            .await
            .contains("Make changes")
    );
    assert!(
        b.err("update_threads", read.clone())
            .await
            .contains("Make changes")
    );
    a.allow(false, false, true);
    assert!(a.err("update_threads", read).await.contains("Make changes"));
    let settings = a.ok("get_settings", json!({})).await;
    assert!(
        settings.contains("Manage accounts and settings: on")
            && settings.contains("Make changes: off")
    );
    // There are no sessions: a session id gives nothing that the token does not.
    let (_, own, _) = opentelex.connect("C", READ).await;
    let request = opentelex
        .call_request(&own, "get_settings")
        .header("mcp-session-id", &a.2);
    assert!(
        text(request.send().await.unwrap())
            .await
            .contains("Manage accounts and settings: off")
    );
}

#[tokio::test]
async fn other_hosts_and_origins_are_refused() {
    let (_dir, _store, opentelex) = start().await;
    let (_, access, _) = opentelex.connect("A", READ).await;
    let port = opentelex.port;
    let paths = [
        (Method::POST, "/mcp"),
        (Method::GET, "/authorize"),
        (Method::GET, "/authorize/status"),
        (Method::POST, "/register"),
        (Method::POST, "/token"),
        (Method::POST, "/revoke"),
        (Method::GET, "/.well-known/oauth-protected-resource"),
        (Method::GET, "/.well-known/oauth-authorization-server"),
        (Method::GET, "/nothing"),
    ];
    for (method, path) in paths {
        let send = async |name, value: String| {
            let request = opentelex
                .http
                .request(method.clone(), opentelex.at(path))
                .bearer_auth(&access)
                .header(name, value);
            let response = request.send().await.unwrap();
            assert!(
                response
                    .headers()
                    .keys()
                    .all(|k| !k.as_str().starts_with("access-control"))
            );
            response.status()
        };
        for host in [
            "evil.example".to_owned(),
            format!("evil.example:{port}"),
            "127.0.0.1".into(),
            format!("127.0.0.1:{}", port ^ 1),
            format!("127.0.0.1.evil.example:{port}"),
            format!("192.168.1.2:{port}"),
        ] {
            assert_eq!(
                send(HOST, host.clone()).await,
                StatusCode::MISDIRECTED_REQUEST,
                "{path} {host}"
            );
        }
        for origin in [
            "https://evil.example".to_owned(),
            "null".into(),
            format!("https://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
            "http://127.0.0.1:3000".into(),
        ] {
            assert_eq!(
                send(ORIGIN, origin.clone()).await,
                StatusCode::FORBIDDEN,
                "{path} {origin}"
            );
        }
    }
    let own = opentelex
        .http
        .get(opentelex.at("/authorize/status"))
        .header(ORIGIN, opentelex.at(""))
        .send()
        .await
        .unwrap();
    assert_eq!(own.status(), StatusCode::GONE);
    // What a browser asks before a page may send a token.
    let preflight = opentelex
        .http
        .request(Method::OPTIONS, opentelex.at("/mcp"))
        .header(ORIGIN, "https://evil.example");
    assert_eq!(
        preflight.send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn a_public_address_has_its_own_tokens() {
    let (_dir, _store, opentelex) = start().await;
    let (_, local, _) = opentelex.connect("Local", READ).await;
    let host = "birds.example";
    let info = opentelex
        .server
        .apply(
            true,
            opentelex.port,
            Some("https://Birds.example/mcp".into()),
        )
        .await
        .unwrap();
    assert_eq!(info.public_url.as_deref(), Some("https://birds.example"));

    let get = async |path: &str| {
        opentelex
            .http
            .get(opentelex.at(path))
            .header(HOST, host)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    assert_eq!(
        get("/.well-known/oauth-protected-resource").await["resource"],
        "https://birds.example/mcp"
    );
    let server = get("/.well-known/oauth-authorization-server").await;
    assert_eq!(
        (&server["issuer"], &server["token_endpoint"]),
        (
            &json!("https://birds.example"),
            &json!("https://birds.example/token")
        )
    );

    let client = opentelex.registered("Cloud").await;
    let query = json!({ "response_type": "code", "client_id": client, "redirect_uri": CALLBACK, "code_challenge": challenge(),
        "code_challenge_method": "S256", "resource": "https://birds.example/mcp" });
    let page = opentelex
        .http
        .get(opentelex.at("/authorize"))
        .query(&query)
        .header(HOST, host)
        .send()
        .await
        .unwrap();
    let ticket = ticket(&page.text().await.unwrap());
    opentelex.answer(Some(READ));
    let next = opentelex.next(&ticket).await;
    assert_eq!(
        parameter(&next, "iss").as_deref(),
        Some("https://birds.example")
    );
    let form = exchange(&client, &parameter(&next, "code").unwrap());
    let response = opentelex
        .http
        .post(opentelex.at("/token"))
        .form(&form)
        .header(HOST, host)
        .send()
        .await
        .unwrap();
    let (public, _) = tokens(response).await;

    let at = async |token: &str, host: String| {
        opentelex
            .call_request(token, "list_accounts")
            .header(HOST, host)
            .send()
            .await
            .unwrap()
            .status()
    };
    let here = format!("127.0.0.1:{}", opentelex.port);
    assert_eq!(at(&public, host.into()).await, StatusCode::OK);
    assert_eq!(
        at(&public, "birds.example:443".into()).await,
        StatusCode::OK
    );
    assert_eq!(at(&public, here.clone()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(at(&local, host.into()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        at(&local, here).await,
        StatusCode::OK,
        "still connected after the change"
    );
}

#[tokio::test]
async fn floods_are_stopped() {
    let (_dir, _store, opentelex) = start().await;
    let (_, access, _) = opentelex.connect("A", READ).await;
    let mut clients = Vec::new();
    for i in 1..20 {
        clients.push(opentelex.registered(&format!("App {i}")).await);
    }
    let response = opentelex.register("One more", &[CALLBACK]).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(response.headers().contains_key("retry-after"));

    for client in &clients[..5] {
        opentelex.ask(client).await;
    }
    // The same app asking again takes the place of its first question.
    opentelex.ask(&clients[0]).await;
    assert_eq!(opentelex.server.requests().len(), 5);
    assert_eq!(
        opentelex.authorize(&clients[5], json!({})).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    // Answering makes room, but not without end.
    let mut asked = 7;
    loop {
        opentelex.answer(None);
        if opentelex.authorize(&clients[6], json!({})).await.status() != StatusCode::OK {
            break;
        }
        asked += 1;
        assert!(asked <= 20);
    }
    assert_eq!(asked, 20);

    let mut refused = 0;
    while opentelex.call("wrong", "list_accounts").await.status() == StatusCode::UNAUTHORIZED {
        refused += 1;
        assert!(refused <= 60);
    }
    assert_eq!(refused, 60);
    assert_eq!(
        opentelex.refresh(&clients[0], "wro.ng").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    works(&opentelex, &access).await;

    let huge = "x".repeat(2 << 20);
    let request = opentelex
        .http
        .post(opentelex.at("/mcp"))
        .bearer_auth(&access)
        .body(huge.clone());
    assert_eq!(
        request.send().await.unwrap().status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let request = opentelex
        .http
        .post(opentelex.at("/token"))
        .form(&[("grant_type", huge)]);
    assert!(
        request
            .send()
            .await
            .map_or(true, |r| r.status().is_client_error())
    );
}

#[tokio::test]
async fn a_port_in_use_is_reported() {
    let (_dir, _store, opentelex) = start().await;
    let (_, access, _) = opentelex.connect("A", READ).await;
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let changes = || {
        opentelex
            .host
            .changes
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let before = changes();
    let info = opentelex.server.apply(true, port, None).await.unwrap();
    assert!(info.enabled && !info.running && info.port == port);
    assert!(
        info.error
            .as_ref()
            .unwrap()
            .contains(&format!("Port {port} is in use")),
        "{info:?}"
    );
    assert_eq!(opentelex.server.info().unwrap(), info);
    assert!(
        changes() > before,
        "the window hears that the port is taken"
    );
    let before = changes();
    drop(taken);
    let info = opentelex.server.apply(true, port, None).await.unwrap();
    assert!(changes() > before, "and that it started");
    assert!(info.running && info.error.is_none());
    assert_eq!(info.url, format!("http://127.0.0.1:{port}/mcp"));

    opentelex
        .server
        .apply(true, opentelex.port, None)
        .await
        .unwrap();
    let call = stuck_call(&opentelex, &access).await;
    opentelex
        .server
        .apply(true, opentelex.port, None)
        .await
        .unwrap();
    sleep(Duration::from_millis(100)).await;
    assert!(
        !call.is_finished(),
        "nothing changed, so nothing is restarted"
    );

    assert!(opentelex.server.apply(true, 0, None).await.is_err());
    for bad in [
        "http://x.example",
        "https://x.example/path",
        "https://x.example/mcp/more",
    ] {
        assert!(
            opentelex
                .server
                .apply(true, port, Some(bad.into()))
                .await
                .is_err(),
            "{bad}"
        );
    }
    assert!(
        opentelex.server.info().unwrap().running,
        "a mistake leaves the server as it is"
    );
    opentelex.server.stop().await;
    std::net::TcpListener::bind(("127.0.0.1", opentelex.port)).expect("the port is free at once");
}

#[tokio::test]
async fn a_restart_keeps_connections_and_secrets_stay_secret() {
    let log = log();
    let (_dir, store, opentelex) = start().await;
    let client = opentelex.registered("A").await;
    let ticket = opentelex.ask(&client).await;
    opentelex.answer(Some(permissions(true, false, false)));
    let code = parameter(&opentelex.next(&ticket).await, "code").unwrap();
    let (access, refresh) = tokens(opentelex.exchange(&client, &code).await).await;
    works(&opentelex, &access).await;
    let (id, port) = (client, opentelex.port);
    opentelex.server.stop().await;
    drop(opentelex);

    let opentelex = Opentelex::start_on(store.clone(), port).await;
    let app = opentelex.server.apps().unwrap().remove(0);
    assert_eq!(
        (app.id.as_str(), app.permissions),
        (id.as_str(), permissions(true, false, false))
    );
    assert!(app.last_used.is_some());
    works(&opentelex, &access).await;
    let (new_access, new_refresh) = tokens(opentelex.refresh(&id, &refresh).await).await;
    works(&opentelex, &new_access).await;
    opentelex
        .call("a-wrong-token-somebody-tried", "list_accounts")
        .await;

    let stored = store.setting("mcp_apps").unwrap().unwrap().to_string();
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("list_accounts"),
        "calls are logged by name: {log}"
    );
    let secrets = [&access, &new_access, &code, &ticket];
    let parts = [&refresh, &new_refresh].map(|r| r.split_once('.').unwrap());
    for secret in secrets
        .into_iter()
        .map(String::as_str)
        .chain(parts.iter().flat_map(|(a, b)| [*a, *b]))
    {
        assert!(secret.len() >= 43);
        assert!(!stored.contains(secret), "stored in the clear");
        assert!(!log.contains(secret), "logged in the clear");
    }
    assert!(!log.contains("a-wrong-token"));
    // Types as in src/lib/types.ts.
    let shown = serde_json::to_value(&opentelex.server.apps().unwrap()[0]).unwrap();
    let keys: Vec<_> = shown
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = [
        "id",
        "name",
        "returnsTo",
        "createdAt",
        "lastUsed",
        "allowChanges",
        "allowSend",
        "allowManage",
    ];
    expected.sort_unstable();
    let mut keys = keys;
    keys.sort_unstable();
    assert_eq!(keys, expected);
    let _: Url = opentelex.server.info().unwrap().url.parse().unwrap();
}
