//! Runs the real handler, capabilities and storage against a mock window.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use missovo_core::MailAccess;
use missovo_core::models::{AuthKind, FolderRole, ServerSettings};
use missovo_core::store::{Flags, ParsedAttachment, ParsedMessage, Store};
use missovo_mcp::{AppHost, ConnectedApp};
use missovo_sync::Event;
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Listener, Manager, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_fs::FsExt;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::commands::NAMES;
use crate::file_secrets::FileSecrets;
use crate::host::Host;
use crate::state::AppState;

const PAGE: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

/// Command name to argument names, read from the interface's contract.
fn contract() -> BTreeMap<String, Vec<String>> {
    let types = include_str!("../../src/lib/types.ts");
    let (_, body) = types.split_once("export interface Commands {").unwrap();
    let (body, _) = body.split_once("\n}").unwrap();
    body.lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(": [{")?;
            let mut depth = 0;
            let mut arguments = Vec::new();
            let mut word = String::new();
            for c in rest.chars() {
                match c {
                    '{' => depth += 1,
                    '}' if depth == 0 => break,
                    '}' => depth -= 1,
                    ':' if depth == 0 => arguments.push(std::mem::take(&mut word)),
                    ';' => word.clear(),
                    c if depth == 0 && !c.is_whitespace() => word.push(c),
                    _ => {}
                }
            }
            Some((name.to_owned(), arguments))
        })
        .collect()
}

#[test]
fn every_command_in_the_contract_is_registered_and_the_other_way_round() {
    let contract: BTreeSet<_> = contract().into_keys().collect();
    let registered: BTreeSet<_> = NAMES.iter().map(|name| name.to_string()).collect();
    assert!(contract.len() > 25, "types.ts was not understood");
    assert_eq!(contract, registered);

    let permission = include_str!("../permissions/ui.toml");
    let (_, list) = permission.split_once("commands.allow").unwrap();
    let allowed: BTreeSet<_> = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(String::from)
        .collect();
    assert_eq!(allowed, registered);
}

/// The example pair from RFC 7636.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

struct Fixture {
    // Dropped last: the app still has files open in it.
    window: WebviewWindow<MockRuntime>,
    app: App<MockRuntime>,
    events: UnboundedReceiver<Event>,
    folder: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let secrets = Arc::new(FileSecrets::new(folder.path().join("secrets.json")));
        let database = folder.path().join("missovo.db");
        let app = crate::with_commands(mock_builder())
            .build(crate::context())
            .unwrap();
        let (state, events) = tauri::async_runtime::block_on(async {
            AppState::start(app.handle(), &database, secrets)
        })
        .unwrap();
        app.manage(state);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        Self {
            window,
            app,
            events,
            folder,
        }
    }

    fn database(&self) -> PathBuf {
        self.folder.path().join("missovo.db")
    }

    fn call(&self, command: &str, arguments: Value) -> Result<Value, Value> {
        invoke(&self.window, PAGE, command, arguments)
    }

    fn ok(&self, command: &str, arguments: Value) -> Value {
        self.call(command, arguments)
            .unwrap_or_else(|e| panic!("{command}: {e}"))
    }

    fn error(&self, command: &str, arguments: Value) -> String {
        let error = self.call(command, arguments).expect_err(command);
        error.as_str().expect("errors are plain strings").to_owned()
    }

    /// Runs a request the way the MCP server does.
    fn request(&self, kind: &str, args: Value) -> Result<Value, String> {
        let host = Host(self.app.handle().clone());
        tauri::async_runtime::block_on(host.run(&self.connected(), kind, args))
    }

    /// Lets the connected app do these things and no others.
    fn allow(&self, changes: bool, send: bool, manage: bool) {
        let permissions = json!({
            "allowChanges": changes, "allowSend": send, "allowManage": manage,
        });
        let arguments = json!({ "id": self.connected().id, "permissions": permissions });
        self.ok("update_mcp_app", arguments);
    }

    /// Signs in the way an AI app does, with the user allowing it.
    fn connected(&self) -> ConnectedApp {
        let known = self.ok("mcp_apps", json!({}));
        if let Some(app) = known.as_array().unwrap().first() {
            return serde_json::from_value(app.clone()).unwrap();
        }
        let port = {
            // Closed again at the end of this block, so the server can have it.
            let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            free.local_addr().unwrap().port()
        };
        let arguments = json!({ "enabled": true, "port": port, "publicUrl": null });
        let server = self.ok("set_mcp_server", arguments);
        assert_eq!(server["running"], true, "{server}");
        assert_eq!(server["url"], format!("http://127.0.0.1:{port}/mcp"));

        let base = format!("http://127.0.0.1:{port}");
        let back = "http://127.0.0.1:9/callback";
        let http = reqwest::Client::new();
        let (id, page) = tauri::async_runtime::block_on(async {
            let client: Value = http
                .post(format!("{base}/register"))
                .json(&json!({
                    "client_name": "Test\u{202e} app", "redirect_uris": [back],
                    "token_endpoint_auth_method": "none",
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let id = client["client_id"].as_str().expect("a client id");
            let query = [
                ("response_type", "code"),
                ("client_id", id),
                ("redirect_uri", back),
                ("state", "s"),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "S256"),
                ("resource", &format!("{base}/mcp")),
            ];
            let page = http
                .get(format!("{base}/authorize"))
                .query(&query)
                .send()
                .await
                .unwrap();
            assert!(page.status().is_success(), "{}", page.status());
            (id.to_owned(), page.text().await.unwrap())
        });
        let waiting = self.ok("mcp_requests", json!({}));
        let request = &waiting[0]["id"];
        assert!(request.is_string(), "{waiting}");
        let nothing = json!({ "allowChanges": false, "allowSend": false, "allowManage": false });
        let answer = json!({ "id": request, "permissions": nothing });
        self.ok("answer_mcp_request", answer);

        // What the page and then the app do once the user has agreed.
        let ticket = page.split("'x-ticket':'").nth(1).expect("a ticket");
        let ticket = ticket.split('\'').next().unwrap();
        tauri::async_runtime::block_on(async {
            let status: Value = http
                .get(format!("{base}/authorize/status"))
                .header("x-ticket", ticket)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let next = tauri::Url::parse(status["next"].as_str().expect("an address")).unwrap();
            let code = next.query_pairs().find(|(key, _)| key == "code");
            let code = code.expect("a code").1.into_owned();
            let token = http
                .post(format!("{base}/token"))
                .form(&[
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("client_id", &id),
                    ("redirect_uri", back),
                    ("code_verifier", VERIFIER),
                    ("resource", &format!("{base}/mcp")),
                ])
                .send()
                .await
                .unwrap();
            assert!(token.status().is_success(), "{}", token.status());
        });
        let apps = self.ok("mcp_apps", json!({}));
        serde_json::from_value(apps[0].clone()).expect("the app is connected")
    }

    fn opened(&self) -> std::sync::mpsc::Receiver<Value> {
        let (sender, receiver) = std::sync::mpsc::channel();
        self.app.listen_any("ui:open", move |event| {
            let _ = sender.send(serde_json::from_str(event.payload()).unwrap());
        });
        receiver
    }

    fn stop(self) {
        let state = self.app.state::<AppState>();
        tauri::async_runtime::block_on(async {
            state.mcp.stop().await;
            state.engine.stop().await;
        });
    }
}

fn invoke(
    window: &WebviewWindow<MockRuntime>,
    page: &str,
    command: &str,
    arguments: Value,
) -> Result<Value, Value> {
    let request = InvokeRequest {
        cmd: command.into(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: page.parse().unwrap(),
        body: InvokeBody::Json(arguments),
        headers: Default::default(),
        invoke_key: INVOKE_KEY.into(),
    };
    get_ipc_response(window, request).map(|body| body.deserialize().unwrap())
}

/// Nothing listens on this port, so checks fail at once and without a network.
fn unreachable_server() -> ServerSettings {
    let endpoint = json!({ "host": "127.0.0.1", "port": 1, "security": "none" });
    serde_json::from_value(json!({
        "provider": "imap", "username": "ada@example.com", "imap": endpoint, "smtp": endpoint,
        "auth": ["password"], "hint": null, "helpUrl": null,
    }))
    .unwrap()
}

/// One account with one inbox message that has an attachment.
fn fill(store: &Store) -> (i64, i64) {
    let account = store
        .add_account(
            "ada@example.com",
            "Ada",
            AuthKind::Password,
            &unreachable_server(),
        )
        .unwrap();
    let inbox = store
        .upsert_folder(account.id, "INBOX", "Inbox", FolderRole::Inbox)
        .unwrap();
    store
        .upsert_folder(account.id, "Archive", "Archive", FolderRole::Archive)
        .unwrap();
    let attachment = |name: &str, mime_type: &str, content_id: Option<&str>| ParsedAttachment {
        filename: name.into(),
        mime_type: mime_type.into(),
        content_id: content_id.map(Into::into),
        inline: content_id.is_some(),
        data: b"content".to_vec(),
    };
    let message = ParsedMessage {
        message_id: "1@example.com".into(),
        from: serde_json::from_value(json!({ "name": "Bo", "email": "bo@example.com" })).unwrap(),
        subject: "Hello".into(),
        date: 1_700_000_000,
        text: "Hi Ada".into(),
        attachments: vec![
            attachment("notes.txt", "text/plain", None),
            attachment("logo.png", "image/png", Some("logo")),
        ],
        ..Default::default()
    };
    let ids = store
        .insert_messages(inbox.id, &[(1, Flags::default(), message)])
        .unwrap();
    (account.id, ids[0])
}

/// Arguments that may be null, which a command accepts being left out.
const OPTIONAL: &[(&str, &str)] = &[
    ("sync_now", "accountId"),
    ("set_oauth_client", "clientSecret"),
    ("send_draft", "sendAt"),
];

#[test]
fn arguments_have_the_names_in_the_contract() {
    let fixture = Fixture::new();
    let required = |command: &str, name: &str| !OPTIONAL.contains(&(command, name));
    for (command, arguments) in contract() {
        // Of a type no command accepts, so nothing runs by accident.
        let wrong: serde_json::Map<_, _> = arguments
            .iter()
            .map(|name| (name.clone(), json!([[]])))
            .collect();
        for missing in arguments.iter().filter(|name| required(&command, name)) {
            let mut rest = wrong.clone();
            rest.remove(missing);
            let error = fixture.error(&command, Value::Object(rest));
            assert!(
                arguments
                    .iter()
                    .any(|name| error.contains(&format!("`{name}`"))),
                "{command}: {error}"
            );
        }
        // An argument the interface does not send must not be required.
        if arguments.is_empty() {
            let result = format!("{:?}", fixture.call(&command, json!({})));
            assert!(!result.contains("invalid args"), "{command}: {result}");
        }
    }

    // The optional ones, by their effect.
    let error = fixture.error("sync_now", json!({ "accountId": "x" }));
    assert!(error.contains("`accountId`"), "{error}");
    fixture.ok("sync_now", json!({ "accountId": null }));
    let client = json!({ "provider": "gmail", "clientId": "id", "clientSecret": "secret" });
    fixture.ok("set_oauth_client", client);
    let clients = fixture.ok("oauth_clients", json!({}));
    let gmail = clients
        .as_array()
        .unwrap()
        .iter()
        .find(|client| client["provider"] == "gmail")
        .unwrap();
    assert_eq!(gmail["hasSecret"], true);
    fixture.stop();
}

#[test]
fn mail_commands_answer_in_the_shape_of_the_contract() {
    let mut fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, message) = fill(&store);

    assert_eq!(
        fixture.ok("list_accounts", json!({}))[0]["displayName"],
        "Ada"
    );
    let folders = fixture.ok("list_folders", json!({}));
    assert_eq!(folders.as_array().unwrap().len(), 2);
    let page = fixture.ok("list_threads", json!({ "query": { "view": "inbox" } }));
    let thread = page["items"][0]["id"].as_i64().unwrap();
    assert_eq!(page["nextCursor"], Value::Null);
    let detail = fixture.ok("get_thread", json!({ "id": thread }));
    assert_eq!(detail["messages"][0]["from"]["email"], "bo@example.com");
    let people = fixture.ok("search_contacts", json!({ "query": "bo" }));
    assert_eq!(people[0]["email"], "bo@example.com");
    let images = fixture.ok("inline_images", json!({ "messageId": message }));
    assert_eq!(images["logo"], "data:image/png;base64,Y29udGVudA==");

    let action = json!({ "ids": [thread], "action": { "kind": "archive" } });
    assert_eq!(fixture.ok("thread_action", action), Value::Null);
    let inbox = fixture.ok("list_threads", json!({ "query": { "view": "inbox" } }));
    assert_eq!(inbox["items"], json!([]));
    let mut announced = false;
    while let Ok(event) = fixture.events.try_recv() {
        announced |= matches!(event, Event::MailChanged);
    }
    assert!(announced);

    let updated = fixture.ok(
        "update_account",
        json!({ "id": account, "displayName": "Ada L", "color": "#336699", "signature": "A" }),
    );
    assert_eq!(updated["signature"], "A");
    fixture.stop();
}

/// There is no server here, so the missing trash folder cannot be created.
#[test]
fn mail_stays_when_the_folder_for_an_action_cannot_be_created() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    fill(&store);
    let list = || fixture.ok("list_threads", json!({ "query": { "view": "inbox" } }));
    let thread = list()["items"][0]["id"].clone();
    let action = json!({ "ids": [thread], "action": { "kind": "trash" } });
    let error = fixture.error("thread_action", action);
    assert!(
        error.contains("does not have a trash folder") && error.contains("could not be created"),
        "{error}"
    );
    assert_eq!(list()["items"][0]["id"], thread);
    fixture.stop();
}

#[test]
fn a_draft_waits_for_the_undo_delay_and_can_come_back() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, _) = fill(&store);
    let settings = json!({
        "theme": "dark", "undoSendSeconds": 30, "loadRemoteImages": false, "notifications": false,
        "launchAtLogin": false, "startHidden": true,
    });
    fixture.ok("set_app_settings", json!({ "settings": settings }));
    assert_eq!(fixture.ok("app_settings", json!({})), settings);

    let draft = json!({
        "id": 0, "accountId": account, "to": [{ "name": "", "email": "bo@example.com" }],
        "cc": [], "bcc": [], "subject": "Re", "body": "Hi", "inReplyTo": null,
        "attachments": [], "updatedAt": 0,
    });
    let draft = fixture.ok("save_draft", json!({ "draft": draft }));
    let id = draft["id"].as_i64().unwrap();
    assert_eq!(fixture.ok("list_drafts", json!({}))[0]["id"], id);

    let before = crate::commands::drafts::now();
    let item = fixture.ok("send_draft", json!({ "id": id, "sendAt": null }));
    let wait = item["sendAt"].as_i64().unwrap() - before;
    assert!((30..=35).contains(&wait), "{wait}");
    assert_eq!(fixture.ok("list_outbox", json!({}))[0]["draft"]["id"], id);

    // What waits is what was approved: it has to be taken back before it can be sent differently.
    let later = before + 86_400;
    let error = fixture.error("send_draft", json!({ "id": id, "sendAt": later }));
    assert!(error.contains("Cancel sending it first"), "{error}");
    assert_eq!(
        fixture.ok("list_outbox", json!({}))[0]["sendAt"],
        item["sendAt"]
    );
    fixture.ok("cancel_send", json!({ "id": item["id"] }));
    let item = fixture.ok("send_draft", json!({ "id": id, "sendAt": later }));
    assert_eq!(item["sendAt"], later);

    let back = fixture.ok("cancel_send", json!({ "id": item["id"] }));
    assert_eq!(back["subject"], "Re");
    assert_eq!(fixture.ok("list_outbox", json!({})), json!([]));
    fixture.ok("delete_draft", json!({ "id": back["id"] }));
    assert_eq!(fixture.ok("list_drafts", json!({})), json!([]));
    fixture.stop();
}

#[test]
fn a_failed_check_names_the_server_and_stores_nothing() {
    let fixture = Fixture::new();
    let input = json!({
        "email": "ada@example.com", "displayName": "Ada", "password": "hunter2",
        "server": unreachable_server(),
    });
    let error = fixture.error("add_account", json!({ "input": input }));
    assert!(error.starts_with("Incoming mail (IMAP): "), "{error}");
    assert_eq!(fixture.ok("list_accounts", json!({})), json!([]));
    assert!(!fixture.folder.path().join("secrets.json").exists());

    let store = Store::open(&fixture.database()).unwrap();
    let (account, _) = fill(&store);
    let mut again = input;
    again["email"] = json!(" ADA@example.com ");
    let error = fixture.error("add_account", json!({ "input": again }));
    assert!(error.contains("already set up"), "{error}");

    let error = fixture.error(
        "set_account_password",
        json!({ "id": account, "password": "new" }),
    );
    assert!(error.starts_with("Incoming mail (IMAP): "), "{error}");

    fixture.ok("remove_account", json!({ "id": account }));
    assert_eq!(fixture.ok("list_accounts", json!({})), json!([]));
    fixture.stop();
}

#[test]
fn attachments_are_only_written_where_the_user_said() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (_, message) = fill(&store);
    let message = store.message(message).unwrap();
    let id = message.attachments[0].id;

    // Outside the temp folder, which the interface may use by itself.
    let folder = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let target = folder.path().join("saved.txt");
    let arguments = json!({ "id": id, "path": target });
    fixture.error("save_attachment", arguments.clone());
    assert!(!target.exists());

    // What the dialog plugin does with the user's choice.
    fixture.app.fs_scope().allow_file(&target).unwrap();
    fixture.ok("save_attachment", arguments);
    assert_eq!(std::fs::read(&target).unwrap(), b"content");

    let elsewhere = std::env::temp_dir().join("missovo-test-not-picked.txt");
    fixture.error("save_attachment", json!({ "id": id, "path": elsewhere }));
    assert!(!elsewhere.exists());
    fixture.stop();
}

#[test]
fn staged_files_live_as_long_as_a_draft_needs_them() {
    use crate::staged::sweep;
    use std::time::Duration;

    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, message) = fill(&store);
    let id = store.message(message).unwrap().attachments[0].id;
    let folder = fixture.folder.path().join("staged");
    let stage = || {
        let path = fixture.ok("stage_attachment", json!({ "id": id }));
        PathBuf::from(path.as_str().unwrap())
    };

    let (kept, queued, unused) = (stage(), stage(), stage());
    assert_ne!(kept, queued);
    assert!(kept.starts_with(&folder) && kept.ends_with("notes.txt"));
    assert_eq!(std::fs::read(&kept).unwrap(), b"content");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &std::path::Path| {
            let meta = std::fs::metadata(path).unwrap();
            meta.permissions().mode() & 0o777
        };
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&kept), 0o600);
    }

    let draft = |path: &PathBuf| {
        let to = [{ json!({ "name": "", "email": "bo@example.com" }) }];
        let draft = json!({ "accountId": account, "to": to, "attachments": [path] });
        let draft = fixture.ok("save_draft", json!({ "draft": draft }));
        draft["id"].as_i64().unwrap()
    };
    let first = draft(&kept);
    store.queue_send(draft(&queued), i64::MAX / 2).unwrap();

    // Nothing this new is touched.
    sweep(&store, &folder, Duration::from_secs(60)).unwrap();
    assert!(unused.exists());
    sweep(&store, &folder, Duration::ZERO).unwrap();
    assert!(kept.exists() && queued.exists() && !unused.exists());

    fixture.ok("delete_draft", json!({ "id": first }));
    // The interface can still undo that.
    assert!(kept.exists());
    sweep(&store, &folder, Duration::ZERO).unwrap();
    assert!(!kept.exists() && queued.exists());
    fixture.stop();
}

/// Tests are a development build, which must never touch the login items.
#[test]
fn a_refused_login_item_leaves_every_setting_as_it_was() {
    let fixture = Fixture::new();
    let before = fixture.ok("app_settings", json!({}));
    assert_eq!(before["launchAtLogin"], false);
    let mut wanted = before.clone();
    wanted["launchAtLogin"] = json!(true);
    wanted["theme"] = json!("dark");
    let error = fixture.error("set_app_settings", json!({ "settings": wanted }));
    assert!(error.contains("development build"), "{error}");
    assert_eq!(fixture.ok("app_settings", json!({})), before);

    // What is stored does not matter, only what the system does.
    let store = Store::open(&fixture.database()).unwrap();
    store.set_setting("app_settings", &wanted).unwrap();
    assert_eq!(
        fixture.ok("app_settings", json!({}))["launchAtLogin"],
        false
    );
    let copy = store.setting("app_settings").unwrap().unwrap();
    assert_eq!(copy["launchAtLogin"], false);
    fixture.stop();
}

#[test]
fn only_a_login_launch_can_start_hidden() {
    let settings = |hidden| crate::settings::AppSettings {
        start_hidden: hidden,
        ..Default::default()
    };
    assert!(crate::starts_hidden(true, &settings(true)));
    assert!(!crate::starts_hidden(false, &settings(true)));
    assert!(!crate::starts_hidden(true, &settings(false)));
}

#[test]
fn turning_mcp_off_closes_everything_but_forgets_nobody() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let fixture = Fixture::new();
    let app = fixture.connected();
    let info = fixture.ok("mcp_server", json!({}));
    let port = info["port"].as_u64().unwrap() as u16;
    let mut open = TcpStream::connect(("127.0.0.1", port)).unwrap();
    open.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(open, "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut buffer = [0; 4096];
    assert!(open.read(&mut buffer).unwrap() > 0);

    let switch = |on: bool| {
        let arguments = json!({ "enabled": on, "port": port, "publicUrl": null });
        fixture.ok("set_mcp_server", arguments)
    };
    assert_eq!(switch(false)["running"], false);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    // The open connection ends as well.
    let rest = loop {
        match open.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    rest.unwrap();
    assert_eq!(fixture.ok("mcp_apps", json!({}))[0]["id"], app.id);

    // The choice, off and on, is still there at the next start.
    let next_start = || {
        let state = fixture.app.state::<AppState>();
        tauri::async_runtime::block_on(async {
            state.mcp.stop().await;
            crate::commands::mcp::start(&state).await.unwrap()
        })
    };
    assert!(!next_start().enabled);
    assert_eq!(switch(true)["running"], true);
    let info = next_start();
    assert!(info.enabled && info.running, "{info:?}");
    assert_eq!(fixture.ok("mcp_apps", json!({}))[0]["id"], app.id);
    fixture.stop();
}

#[test]
fn the_visible_name_is_set_in_two_places_only() {
    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(config["productName"], crate::APP_NAME);
}

#[test]
fn the_mcp_server_starts_and_apps_connect_only_through_the_user() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let server = fixture.ok("mcp_server", json!({}));
    assert_eq!(server["enabled"], false);
    assert_eq!(server["running"], false);

    let (sender, changed) = std::sync::mpsc::channel();
    fixture.app.listen_any("mcp:changed", move |_| {
        let _ = sender.send(());
    });
    let app = fixture.connected();
    changed.try_recv().unwrap();
    assert_eq!(app.permissions, Default::default());
    let setting = store.setting("mcp_server").unwrap().unwrap();
    assert_eq!(setting["enabled"], true);
    assert_eq!(setting["publicUrl"], Value::Null);

    fixture.allow(true, false, false);
    assert!(fixture.connected().permissions.allow_changes);
    fixture.ok("disconnect_mcp_app", json!({ "id": app.id }));
    assert_eq!(fixture.ok("mcp_apps", json!({})), json!([]));

    // A request that was under way when the user disconnected the app.
    let host = Host(fixture.app.handle().clone());
    let late = host.run(&app, "save_attachment", json!({ "attachmentId": 1 }));
    let error = tauri::async_runtime::block_on(late).unwrap_err();
    assert!(error.contains("has not allowed"), "{error}");
    fixture.stop();
}

#[test]
fn nothing_but_the_main_window_on_the_apps_page_can_call_commands() {
    let fixture = Fixture::new();
    let refused = |window: &WebviewWindow<MockRuntime>, page: &str, command: &str| {
        let error = invoke(window, page, command, json!({ "path": "/etc/passwd" }))
            .expect_err("must be refused")
            .to_string();
        assert!(
            error.contains("not allowed"),
            "{command} on {page}: {error}"
        );
    };
    // Message frames and foreign pages.
    for page in ["about:srcdoc", "https://example.com", "data:text/html,x"] {
        refused(&fixture.window, page, "list_accounts");
    }
    let other = WebviewWindowBuilder::new(&fixture.app, "other", Default::default())
        .build()
        .unwrap();
    refused(&other, PAGE, "list_accounts");
    // Plugins that are present but not granted.
    for command in [
        "plugin:fs|read_file",
        "plugin:fs|write_file",
        "plugin:opener|open_path",
        "plugin:event|emit",
        "plugin:window|close",
    ] {
        refused(&fixture.window, PAGE, command);
    }
    fixture.stop();
}

#[test]
fn requests_obey_the_switches_and_refuse_strange_arguments() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, message) = fill(&store);
    let attachment = store.message(message).unwrap().attachments[0].id;

    let requests = [
        ("save_attachment", json!({ "attachmentId": attachment })),
        (
            "attach_files",
            json!({ "draftId": 1, "paths": ["/etc/hosts"] }),
        ),
        ("detect_settings", json!({ "email": "a@example.com" })),
        ("add_account", json!({ "email": "a@example.com" })),
        ("reauthenticate_account", json!({ "accountId": account })),
        ("remove_account", json!({ "accountId": account })),
        ("set_oauth_client", json!({ "provider": "gmail" })),
        (
            "send_draft",
            json!({ "draftId": 1, "recipients": [], "subject": "", "body": "" }),
        ),
        (
            "update_account",
            json!({ "accountId": account, "signature": "x" }),
        ),
        ("update_settings", json!({ "theme": "dark" })),
    ];
    for (kind, args) in requests {
        let error = fixture.request(kind, args.clone()).unwrap_err();
        assert!(error.contains("has not allowed"), "{kind}: {error}");
        let mut extra = args;
        extra["password"] = json!("x");
        let error = fixture.request(kind, extra).unwrap_err();
        assert!(error.starts_with("Invalid arguments"), "{kind}: {error}");
    }
    for kind in ["set_mcp_server", "update_mcp_app", "nonsense"] {
        assert!(fixture.request(kind, json!({})).is_err());
    }
    assert_eq!(store.accounts().unwrap().len(), 1);
    fixture.stop();
}

#[test]
fn requests_open_forms_and_pages_but_no_addresses() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, _) = fill(&store);
    fixture.allow(false, false, true);
    let opened = fixture.opened();
    let thread = store.threads(&Default::default()).unwrap().items[0].id;

    let cases = [
        (
            "add_account",
            json!({ "email": " a@example.com ", "displayName": "A\u{202e}\nB" }),
            json!({ "what": "addAccount", "email": "a@example.com", "displayName": "A B" }),
        ),
        (
            "reauthenticate_account",
            json!({ "accountId": account }),
            json!({ "what": "password", "accountId": account }),
        ),
        (
            "set_oauth_client",
            json!({ "provider": "outlook" }),
            json!({ "what": "oauthClient", "provider": "outlook" }),
        ),
        (
            "open_in_missovo",
            json!({ "what": "thread", "threadId": thread }),
            json!({ "what": "thread", "threadId": thread }),
        ),
        (
            "open_in_missovo",
            json!({ "what": "settings", "tab": "mcp" }),
            json!({ "what": "settings", "tab": "mcp" }),
        ),
    ];
    for (kind, args, expected) in cases {
        fixture.request(kind, args).unwrap();
        assert_eq!(opened.try_recv().unwrap(), expected, "{kind}");
    }
    let args = json!({ "what": "view", "query": { "search": "from:bo" } });
    fixture.request("open_in_missovo", args).unwrap();
    assert_eq!(opened.try_recv().unwrap()["query"]["search"], "from:bo");

    for args in [
        json!({ "what": "url", "url": "https://example.com" }),
        json!({ "what": "thread", "threadId": 999 }),
        json!({ "what": "thread", "threadId": thread, "url": "https://example.com" }),
        json!({ "what": "settings", "tab": "https://example.com" }),
    ] {
        assert!(fixture.request("open_in_missovo", args).is_err());
    }
    let known = json!({ "email": "a@gmail.com" });
    let known = fixture.request("detect_settings", known).unwrap();
    assert_eq!(known["provider"], "gmail");
    let unknown = json!({ "email": "stolen.text@evil.example" });
    let error = fixture.request("detect_settings", unknown).unwrap_err();
    assert!(error.contains("not built in"), "{error}");

    for email in ["", "a", "a@b", "a b@example.com", "a@example.com\u{200b}"] {
        let result = fixture.request("add_account", json!({ "email": email }));
        assert!(result.is_err(), "{email:?}");
    }
    assert!(opened.try_recv().is_err());
    fixture.stop();
}

#[test]
fn a_connected_app_changes_only_known_settings() {
    let fixture = Fixture::new();
    fixture.allow(false, false, true);
    let (sender, changed) = std::sync::mpsc::channel();
    fixture
        .app
        .listen_any("settings:changed", move |_| sender.send(()).unwrap());

    let new = fixture
        .request("update_settings", json!({ "theme": "dark" }))
        .unwrap();
    assert_eq!(new, fixture.ok("app_settings", json!({})));
    assert_eq!(new["theme"], "dark");
    assert_eq!(new["undoSendSeconds"], 10);
    changed.try_recv().unwrap();

    for args in [
        json!({ "allowSend": true }),
        json!({ "theme": "pink" }),
        json!({ "undoSendSeconds": 100_000 }),
        json!({ "undoSendSeconds": -1 }),
    ] {
        assert!(fixture.request("update_settings", args).is_err());
    }
    assert!(changed.try_recv().is_err());
    fixture.stop();
}

/// Holding the dialog's turn makes every question fail at once, which shows
/// that it would have been asked.
#[test]
fn what_needs_a_yes_is_not_done_without_one() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, message) = fill(&store);
    let attachment = store.message(message).unwrap().attachments[0].id;
    fixture.allow(true, true, true);
    let draft = json!({ "accountId": account, "to": [{ "email": "bo@example.com" }] });
    let draft = store
        .save_draft(&serde_json::from_value(draft).unwrap())
        .unwrap()
        .id;

    let approved = |to: &str, body: &str| {
        json!({
            "draftId": draft, "recipients": [to], "subject": "", "body": body, "sendAt": null,
        })
    };
    for args in [
        approved("eve@example.com", ""),
        approved("bo@example.com", "x"),
    ] {
        let error = fixture.request("send_draft", args).unwrap_err();
        assert!(error.contains("what was approved"), "{error}");
    }

    let dialog = fixture.app.state::<AppState>().dialog.clone();
    let turn = dialog.try_lock_owned().unwrap();
    for (kind, args) in [
        (
            "attach_files",
            json!({ "draftId": draft, "attachmentIds": [attachment] }),
        ),
        ("send_draft", approved("BO@example.com", "")),
        ("remove_account", json!({ "accountId": account })),
        (
            "update_account",
            json!({ "accountId": account, "signature": "Visit evil.example" }),
        ),
        ("update_settings", json!({ "loadRemoteImages": true })),
        (
            "update_settings",
            json!({ "theme": "dark", "notifications": false }),
        ),
        ("update_settings", json!({ "launchAtLogin": true })),
        ("update_settings", json!({ "startHidden": true })),
    ] {
        let error = fixture.request(kind, args).unwrap_err();
        assert!(error.contains("already asking"), "{kind}: {error}");
    }
    assert!(store.outbox().unwrap().is_empty());
    assert!(store.draft(draft).unwrap().attachments.is_empty());
    assert_eq!(store.account(account).unwrap().signature, "");
    let settings = fixture.ok("app_settings", json!({}));
    assert_eq!(settings["theme"], "system");
    assert_eq!(settings["loadRemoteImages"], false);

    // These do not need the user.
    for (kind, args) in [
        (
            "update_account",
            json!({ "accountId": account, "displayName": "A", "signature": "" }),
        ),
        (
            "update_settings",
            json!({
                "loadRemoteImages": false, "notifications": true, "undoSendSeconds": 5,
                "launchAtLogin": false, "startHidden": false,
            }),
        ),
    ] {
        fixture.request(kind, args).unwrap();
    }
    assert_eq!(store.account(account).unwrap().display_name, "A");
    drop(turn);
    fixture.stop();
}

/// Everything up to the dialog, which a test cannot answer.
#[test]
fn files_are_checked_before_the_user_is_asked() {
    let fixture = Fixture::new();
    let store = Store::open(&fixture.database()).unwrap();
    let (account, _) = fill(&store);
    fixture.allow(true, false, false);
    let draft = |to: Value| {
        let draft = json!({ "accountId": account, "to": to, "subject": "s" });
        store
            .save_draft(&serde_json::from_value(draft).unwrap())
            .unwrap()
            .id
    };
    let nobody = draft(json!([]));
    let bo = draft(json!([{ "name": "Bo", "email": "bo@example.com" }]));
    let file = fixture.folder.path().join("a.txt");
    std::fs::write(&file, b"a").unwrap();

    let cases = [
        (bo, json!([]), "between 1 and"),
        (bo, json!(["a.txt"]), "full path"),
        (bo, json!([fixture.folder.path()]), "ordinary files"),
        (bo, json!(["/dev/null"]), "ordinary files"),
        (bo, json!(["/nowhere/a"]), "does not exist"),
        (nobody, json!([file]), "recipients"),
        (999, json!([file]), "not found"),
    ];
    for (draft, paths, expected) in cases {
        let args = json!({ "draftId": draft, "paths": paths });
        let error = fixture.request("attach_files", args).unwrap_err();
        assert!(error.contains(expected), "{paths}: {error}");
    }

    // While one question is open, a second is refused at once.
    let dialog = fixture.app.state::<AppState>().dialog.clone();
    let turn = dialog.try_lock_owned().unwrap();
    let args = json!({ "draftId": bo, "paths": [file] });
    let error = fixture.request("attach_files", args).unwrap_err();
    assert!(error.contains("already asking"), "{error}");
    drop(turn);

    store.queue_send(bo, i64::MAX / 2).unwrap();
    let args = json!({ "draftId": bo, "paths": [file] });
    let error = fixture.request("attach_files", args).unwrap_err();
    assert!(error.contains("outbox"), "{error}");
    assert!(store.draft(bo).unwrap().attachments.is_empty());
    fixture.stop();
}
