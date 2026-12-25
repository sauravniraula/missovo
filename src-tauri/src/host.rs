//! What the MCP server cannot do by itself, because it needs the network, the
//! keychain, a window or the user. See docs/MCP.md.
//!
//! The arguments come from an AI model that may have read hostile mail, so
//! they are checked here again, whatever missovo-mcp did.

use async_trait::async_trait;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use missovo_core::MailAccess;
use missovo_core::models::{AuthKind, Draft, ServerSettings, ThreadQuery};
use missovo_core::store::Store;
use missovo_mcp::{AppHost, ConnectRequest, ConnectedApp, McpPermissions};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::commands::settings::{AppSettings, Theme};
use crate::commands::{accounts, drafts, settings};
use crate::dialog::{self, Question};
use crate::state::{AppState, Reply, blocking};
use crate::{APP_NAME, files, staged, window};

/// Shorter than AI apps wait for a tool, so a late yes never acts unseen.
const ANSWER_LIMIT: Duration = Duration::from_secs(100);
/// After a no, or no answer, the same kind of question is not asked again.
const REFUSED_FOR: Duration = Duration::from_secs(5 * 60);
/// How often connected apps may bring the window in front of others.
const FORWARD_EVERY: Duration = Duration::from_secs(30);
/// Mail sent for a connected app can be taken back for at least this long.
const SEND_DELAY: i64 = 30;
/// More than this does not fit a dialog, and what is not shown is not asked.
const MAX_FILES: usize = 10;
const MAX_RECIPIENTS: usize = 20;
const MAX_SIGNATURE: usize = 1_000;
const MAX_DISPLAY_NAME: usize = 200;
const MAX_APP_NAME: usize = 60;
/// Domains `missovo_auth::detect` answers for without asking anybody.
const KNOWN_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "yahoo.com",
    "aol.com",
    "fastmail.com",
    "proton.me",
    "protonmail.com",
];
/// What mail servers commonly accept in one message.
const MAX_ATTACHED_BYTES: u64 = 25 * 1024 * 1024;

pub struct Host<R: Runtime>(pub AppHandle<R>);

#[async_trait]
impl<R: Runtime> AppHost for Host<R> {
    async fn run(&self, app: &ConnectedApp, kind: &str, args: Value) -> Reply<Value> {
        let caller = Caller {
            app: self.0.clone(),
            id: app.id.clone(),
            name: shorten(&files::plain_line(&app.name), MAX_APP_NAME),
        };
        let kind = kind.to_owned();
        // Its own task: when the AI app hangs up in the middle, the work is
        // still finished properly, and a panic becomes an answer.
        let work = tauri::async_runtime::spawn(async move { caller.handle(&kind, args).await });
        let result = work
            .await
            .unwrap_or_else(|_| Err("Something went wrong in the app.".into()));
        tracing::info!(ok = result.is_ok(), "request from a connected app");
        result
    }

    fn changed(&self) {
        self.0.state::<AppState>().mcp_changed(&self.0);
    }

    fn ask(&self, _request: &ConnectRequest) {
        window::show(&self.0);
        self.changed();
    }
}

/// One request and the connected app it comes from.
struct Caller<R: Runtime> {
    app: AppHandle<R>,
    id: String,
    /// The app's own claim, made safe to show.
    name: String,
}

impl<R: Runtime> Caller<R> {
    async fn handle(&self, kind: &str, args: Value) -> Reply<Value> {
        match kind {
            "save_attachment" => save_attachment(self, parse(args)?).await,
            "attach_files" => attach_files(self, parse(args)?).await,
            "send_draft" => send_draft(self, parse(args)?).await,
            "sync_now" => sync_now(self, parse(args)?).await,
            "detect_settings" => detect_settings(self, parse(args)?).await,
            "add_account" => add_account(self, parse(args)?).await,
            "reauthenticate_account" => reauthenticate_account(self, parse(args)?).await,
            "update_account" => update_account(self, parse(args)?).await,
            "remove_account" => remove_account(self, parse(args)?).await,
            "set_oauth_client" => set_oauth_client(self, parse(args)?).await,
            "update_settings" => update_settings(self, parse(args)?).await,
            "open_in_missovo" => open_in_missovo(self, parse(args)?).await,
            _ => Err("The app does not know this request.".into()),
        }
    }

    fn state(&self) -> State<'_, AppState> {
        self.app.state()
    }

    /// Read from the store every time: the user may have just turned it off,
    /// or disconnected the app.
    async fn require(&self, switch: fn(&McpPermissions) -> bool) -> Reply<()> {
        let server = self.state().mcp.clone();
        let apps = blocking(move || server.apps()).await?;
        match apps.iter().find(|app| app.id == self.id) {
            Some(app) if switch(&app.permissions) => Ok(()),
            _ => Err(
                "The user has not allowed this. The switch is in the app under Settings, MCP."
                    .into(),
            ),
        }
    }

    /// Asks the user. The text must be made of facts the app looked up itself,
    /// passed through `files::plain_line`, never of a caller's own words.
    async fn confirm(
        &self,
        kind: &'static str,
        title: String,
        text: String,
        action: &str,
    ) -> Reply<()> {
        let state = self.state();
        if state.manners.was_refused(kind) {
            return Err(
                "The user said no to this a moment ago. Do not ask again unless they bring it up."
                    .into(),
            );
        }
        let turn = state.dialog.clone().try_lock_owned().map_err(
            |_| "The app is already asking the user something. Wait for that answer first.",
        )?;
        let question = Question {
            title,
            text: format!(
                "The connected app \u{201c}{}\u{201d} asked for this.\n\n{text}",
                self.name
            ),
            action: action.into(),
        };
        let asked = drafts::now();
        if !dialog::confirm(&self.app, question, turn, Some(ANSWER_LIMIT)).await {
            state.manners.refuse(kind);
            return Err("The user did not agree, so nothing was done.".into());
        }
        // By the wall clock: the limit above stands still while the computer sleeps.
        let waited = drafts::now() - asked;
        if (0..=ANSWER_LIMIT.as_secs() as i64 + 5).contains(&waited) {
            Ok(())
        } else {
            Err("The answer came too late, so nothing was done.".into())
        }
    }

    fn show(&self, what: UiOpen) -> Reply<()> {
        if self.state().manners.may_come_forward() {
            window::show(&self.app);
        }
        self.app.emit("ui:open", what).map_err(|e| e.to_string())
    }
}

fn parse<T: DeserializeOwned>(args: Value) -> Reply<T> {
    serde_json::from_value(args).map_err(|e| format!("Invalid arguments: {e}"))
}

const CHANGES: fn(&McpPermissions) -> bool = |allowed| allowed.allow_changes;
const SEND: fn(&McpPermissions) -> bool = |allowed| allowed.allow_send;
const MANAGE: fn(&McpPermissions) -> bool = |allowed| allowed.allow_manage;

/// Keeps connected apps from wearing the user down.
#[derive(Default)]
pub struct Manners {
    refused: Mutex<HashMap<&'static str, Instant>>,
    came_forward: Mutex<Option<Instant>>,
}

impl Manners {
    fn refuse(&self, kind: &'static str) {
        lock(&self.refused).insert(kind, Instant::now());
    }

    fn was_refused(&self, kind: &'static str) -> bool {
        lock(&self.refused)
            .get(kind)
            .is_some_and(|at| at.elapsed() < REFUSED_FOR)
    }

    /// True at most once per `FORWARD_EVERY`.
    fn may_come_forward(&self) -> bool {
        let mut last = lock(&self.came_forward);
        let may = last.is_none_or(|at| at.elapsed() >= FORWARD_EVERY);
        if may {
            *last = Some(Instant::now());
        }
        may
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the interface can be asked to show. Mirrors `UiOpen` in types.ts.
#[derive(Clone, Serialize)]
#[serde(
    tag = "what",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum UiOpen {
    Thread { thread_id: i64 },
    Draft { draft_id: i64 },
    View { query: ThreadQuery },
    AddAccount { email: String, display_name: String },
    Password { account_id: i64 },
    OauthClient { provider: Provider },
    Settings { tab: SettingsTab },
}

fn waiting(message: &str) -> Reply<Value> {
    Ok(json!({ "status": "waiting for the user", "message": message }))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Gmail,
    Outlook,
}

impl Provider {
    fn id(self) -> &'static str {
        match self {
            Provider::Gmail => "gmail",
            Provider::Outlook => "outlook",
        }
    }
}

// Attachments

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveAttachment {
    attachment_id: i64,
}

async fn save_attachment<R: Runtime>(caller: &Caller<R>, args: SaveAttachment) -> Reply<Value> {
    let state = caller.state();
    caller.require(CHANGES).await?;
    let (attachment, source) = state
        .store(move |store| store.attachment(args.attachment_id))
        .await?;
    let folder = caller
        .app
        .path()
        .download_dir()
        .map_err(|_| "The app could not find the Downloads folder.")?;
    let name = files::safe_name(&attachment.filename);
    let saved = blocking(move || files::save_unique(&source, &folder, &name)).await?;
    Ok(json!(saved))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachFiles {
    draft_id: i64,
    /// Files on this computer.
    #[serde(default)]
    paths: Vec<PathBuf>,
    /// Attachments of received mail.
    #[serde(default)]
    attachment_ids: Vec<i64>,
}

struct NewFile {
    source: PathBuf,
    name: String,
    size: u64,
    from_mail: bool,
}

impl NewFile {
    fn describe(&self) -> String {
        let size = readable_size(self.size);
        if self.from_mail {
            format!("{} ({size}, from your mail)", self.name)
        } else {
            format!("{} ({size})", self.source.display())
        }
    }
}

async fn attach_files<R: Runtime>(caller: &Caller<R>, args: AttachFiles) -> Reply<Value> {
    let state = caller.state();
    caller.require(CHANGES).await?;
    let id = args.draft_id;
    let draft = state.store(move |store| free_draft(store, id)).await?;
    let new = state
        .store(move |store| find_files(store, &args.paths, &args.attachment_ids).map_err(invalid))
        .await?;
    let to = shown_recipients(&draft)?;
    let files: Vec<_> = new.iter().map(NewFile::describe).collect();
    let title = format!("Attach {} to a draft?", these_files(files.len()));
    let text = format!("{}\n\nThe draft is addressed to:\n{to}", files.join("\n"));
    caller
        .confirm("attach_files", title, text, "Attach")
        .await?;

    caller.require(CHANGES).await?;
    let folder = state.staged.clone();
    let saved = state
        .store(move |store| {
            // The user agreed to what was on screen, so it must still be true.
            let mut current = free_draft(store, id)?;
            if recipients(&current) != recipients(&draft) {
                return Err(invalid(
                    "The recipients changed while the user was deciding, so nothing was attached.",
                ));
            }
            for file in &new {
                if !file.from_mail
                    && regular_file(&file.source) != Ok((file.source.clone(), file.size))
                {
                    return Err(invalid(
                        "A file changed while the user was deciding, so nothing was attached.",
                    ));
                }
                // A copy, so that later changes to the file are not sent.
                let copy = staged::copy(&folder, &file.source, &file.name)?;
                current.attachments.push(copy);
            }
            store.save_draft(&current)
        })
        .await?;
    Ok(json!({ "draftId": saved.id, "attachedFiles": saved.attachments.len() }))
}

fn invalid(message: impl Into<String>) -> missovo_core::Error {
    missovo_core::Error::Invalid(message.into())
}

/// A draft that is waiting to go out must not change or be sent again.
fn free_draft(store: &Store, id: i64) -> missovo_core::Result<Draft> {
    if store.outbox()?.iter().any(|item| item.draft.id == id) {
        return Err(invalid(
            "This message is already in the outbox. Cancel sending it first.",
        ));
    }
    store.draft(id)
}

fn recipients(draft: &Draft) -> Vec<&str> {
    let everyone = draft.to.iter().chain(&draft.cc).chain(&draft.bcc);
    everyone.map(|address| address.email.as_str()).collect()
}

fn shown_recipients(draft: &Draft) -> Reply<String> {
    let all = recipients(draft);
    if all.is_empty() {
        return Err("Add the recipients first, so the user can see who gets this.".into());
    }
    if all.len() > MAX_RECIPIENTS {
        return Err("There are too many recipients to show. The user has to do this.".into());
    }
    let all: Vec<_> = all.into_iter().map(files::plain_line).collect();
    Ok(all.join("\n"))
}

fn find_files(store: &Store, paths: &[PathBuf], attachment_ids: &[i64]) -> Reply<Vec<NewFile>> {
    let count = paths.len() + attachment_ids.len();
    if count == 0 || count > MAX_FILES {
        return Err(format!("Attach between 1 and {MAX_FILES} files at a time."));
    }
    let mut found = Vec::new();
    for path in paths {
        let (source, size) = regular_file(path)?;
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.push(NewFile {
            source,
            name,
            size,
            from_mail: false,
        });
    }
    for id in attachment_ids {
        let (attachment, source) = store.attachment(*id).map_err(|e| e.to_string())?;
        found.push(NewFile {
            source,
            name: files::safe_name(&attachment.filename),
            size: attachment.size.max(0) as u64,
            from_mail: true,
        });
    }
    if found.iter().map(|file| file.size).sum::<u64>() > MAX_ATTACHED_BYTES {
        return Err("These files are too large to send by mail.".into());
    }
    Ok(found)
}

/// The real location of a file, with every link followed, and its size.
fn regular_file(path: &Path) -> Reply<(PathBuf, u64)> {
    if !path.is_absolute() {
        return Err("Give the full path of every file.".into());
    }
    let missing = |_| "One of the files does not exist or cannot be read.".to_owned();
    let real = path.canonicalize().map_err(missing)?;
    let meta = std::fs::symlink_metadata(&real).map_err(missing)?;
    if !meta.is_file() {
        return Err("Only ordinary files can be attached, no folders or devices.".into());
    }
    // The path must read in the dialog exactly as it is.
    match real.to_str() {
        Some(text) if files::plain_line(text) == text => Ok((real, meta.len())),
        _ => Err("One of the file names has characters that cannot be shown safely.".into()),
    }
}

fn these_files(count: usize) -> String {
    match count {
        1 => "this file".into(),
        n => format!("these {n} files"),
    }
}

fn readable_size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendDraft {
    draft_id: i64,
    /// What the connected app showed for approval; the draft must say the same.
    recipients: Vec<String>,
    subject: String,
    body: String,
    /// Unix seconds.
    send_at: Option<i64>,
}

/// For drafts with attachments. The server queues the others itself.
async fn send_draft<R: Runtime>(caller: &Caller<R>, args: SendDraft) -> Reply<Value> {
    let state = caller.state();
    caller.require(SEND).await?;
    let id = args.draft_id;
    let draft = state.store(move |store| free_draft(store, id)).await?;
    if sorted(&args.recipients) != sorted(&recipients(&draft))
        || args.subject != draft.subject
        || args.body != draft.body
    {
        return Err("The draft does not say what was approved, so it was not sent.".into());
    }
    let to = shown_recipients(&draft)?;
    let paths = draft.attachments.clone();
    let files = blocking(move || {
        paths
            .iter()
            .map(|path| regular_file(Path::new(path)))
            .collect::<Reply<Vec<_>>>()
    })
    .await?;
    if files.len() > MAX_FILES {
        return Err("There are too many files to show. The user has to send this.".into());
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, size)| format!("{} ({})", path.display(), readable_size(*size)))
        .collect();
    let files = if files.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nWith {}:\n{}",
            these_files(files.len()),
            files.join("\n")
        )
    };
    let text = format!(
        "It goes out {}.\n\nSubject: {}\n\nTo:\n{to}{files}",
        readable_wait(args.send_at.map_or(0, |at| at - drafts::now())),
        shorten(&files::plain_line(&draft.subject), 200),
    );
    caller
        .confirm("send_draft", "Send this message?".into(), text, "Send")
        .await?;

    caller.require(SEND).await?;
    let current = state.store(move |store| free_draft(store, id)).await?;
    if json!(current) != json!(draft) {
        return Err("The draft changed while the user was deciding, so it was not sent.".into());
    }
    let earliest = drafts::now() + SEND_DELAY;
    let send_at = args.send_at.unwrap_or(earliest).max(earliest);
    let item = drafts::send_draft(caller.state(), id, Some(send_at)).await?;
    Ok(json!({ "outboxId": item.id, "sendAt": item.send_at }))
}

/// Every address once, whatever the order and case.
fn sorted(addresses: &[impl AsRef<str>]) -> BTreeSet<String> {
    let addresses = addresses.iter();
    addresses.map(|a| a.as_ref().to_lowercase()).collect()
}

fn readable_wait(seconds: i64) -> String {
    let (count, unit) = match seconds.max(SEND_DELAY) {
        s @ ..120 => (s, "seconds"),
        s @ ..7_200 => (s / 60, "minutes"),
        s @ ..172_800 => (s / 3_600, "hours"),
        s => (s / 86_400, "days"),
    };
    format!("in {count} {unit}")
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        text.chars().take(max).chain(['\u{2026}']).collect()
    }
}

// Accounts

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncNow {
    account_id: Option<i64>,
}

async fn sync_now<R: Runtime>(caller: &Caller<R>, args: SyncNow) -> Reply<Value> {
    let state = caller.state();
    if let Some(id) = args.account_id {
        state.store(move |store| store.account(id)).await?;
    }
    accounts::sync_now(state, args.account_id).await?;
    Ok(json!({ "status": "started" }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DetectSettings {
    email: String,
}

/// Known providers only. Looking up a domain talks to whoever runs it, so a
/// made-up address could carry mail out of here.
async fn detect_settings<R: Runtime>(caller: &Caller<R>, args: DetectSettings) -> Reply<Value> {
    caller.require(MANAGE).await?;
    let settings = known_settings(&email(&args.email)?).await?.ok_or(
        "This provider is not built in. add_account opens the form, which looks up the settings.",
    )?;
    serde_json::to_value(settings).map_err(|e| e.to_string())
}

async fn known_settings(email: &str) -> Reply<Option<ServerSettings>> {
    let domain = email.rsplit('@').next().unwrap_or_default().to_lowercase();
    if !KNOWN_DOMAINS.contains(&domain.as_str()) {
        return Ok(None);
    }
    accounts::detect_settings(email.to_owned()).await.map(Some)
}

fn email(raw: &str) -> Reply<String> {
    let email = raw.trim();
    let valid = email.len() <= 254
        && !email.contains(char::is_whitespace)
        && files::plain_line(email) == email
        && email
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.'));
    if valid {
        Ok(email.to_owned())
    } else {
        Err("That is not an email address.".into())
    }
}

/// No servers here: a form filled in with someone else's server would be a
/// trap for the password. The form looks them up itself.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddAccount {
    email: String,
    #[serde(default)]
    display_name: Option<String>,
}

async fn add_account<R: Runtime>(caller: &Caller<R>, args: AddAccount) -> Reply<Value> {
    let state = caller.state();
    caller.require(MANAGE).await?;
    let email = email(&args.email)?;
    let display_name = display_name(&args.display_name.unwrap_or_default())?;
    if let Some(provider) = oauth_provider(&state, &email).await? {
        return sign_in(caller, provider, email, display_name);
    }
    caller.show(UiOpen::AddAccount {
        email,
        display_name,
    })?;
    waiting("The form for the new account is open. The user finishes it there.")
}

fn display_name(raw: &str) -> Reply<String> {
    let name = files::plain_line(raw);
    if name.chars().count() > MAX_DISPLAY_NAME {
        return Err("The display name is too long.".into());
    }
    Ok(name)
}

/// The provider to sign in with in the browser, if that is set up.
async fn oauth_provider(state: &AppState, email: &str) -> Reply<Option<Provider>> {
    let mut ready = Vec::new();
    for provider in [Provider::Gmail, Provider::Outlook] {
        if has_oauth_client(state, provider).await? {
            ready.push(provider);
        }
    }
    if ready.is_empty() {
        return Ok(None);
    }
    let Some(settings) = known_settings(email).await? else {
        return Ok(None);
    };
    Ok(ready.into_iter().find(|provider| {
        provider.id() == settings.provider && settings.auth.contains(&AuthKind::OAuth)
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountId {
    account_id: i64,
}

async fn reauthenticate_account<R: Runtime>(caller: &Caller<R>, args: AccountId) -> Reply<Value> {
    let state = caller.state();
    caller.require(MANAGE).await?;
    let id = args.account_id;
    let account = state.store(move |store| store.account(id)).await?;
    if account.auth == AuthKind::Password {
        caller.show(UiOpen::Password { account_id: id })?;
        return waiting("The password form is open. The user finishes it there.");
    }
    let provider = match account.server.provider.as_str() {
        "gmail" => Provider::Gmail,
        "outlook" => Provider::Outlook,
        _ => return Err("This account cannot sign in through the browser.".into()),
    };
    if !has_oauth_client(&state, provider).await? {
        caller.show(UiOpen::OauthClient { provider })?;
        return waiting("Signing in needs a client ID first. The form for it is open.");
    }
    sign_in(caller, provider, account.email, account.display_name)
}

async fn has_oauth_client(state: &AppState, provider: Provider) -> Reply<bool> {
    let clients = state.auth(|auth| auth.oauth_clients()).await?;
    Ok(clients
        .iter()
        .any(|client| client.provider == provider.id() && !client.client_id.is_empty()))
}

/// Opens the browser and answers at once; the user may take minutes.
fn sign_in<R: Runtime>(
    caller: &Caller<R>,
    provider: Provider,
    email: String,
    display_name: String,
) -> Reply<Value> {
    let turn = caller.state().sign_in.clone().try_lock_owned().map_err(
        |_| "A sign-in is already open in the browser. The user has to finish it first.",
    )?;
    // The browser comes forward by itself.
    let app = caller.app.clone();
    tauri::async_runtime::spawn(async move {
        let _turn = turn;
        let state = app.state::<AppState>();
        let provider = provider.id().to_owned();
        let added =
            accounts::add_account_oauth(app.clone(), state, provider, email, display_name).await;
        if let Err(e) = added {
            app.dialog()
                .message(e)
                .title("Could not sign in")
                .kind(MessageDialogKind::Warning)
                .show(|_| {});
        }
    });
    waiting("The sign-in page is open in the browser. The user finishes it there.")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateAccount {
    account_id: i64,
    display_name: Option<String>,
    color: Option<String>,
    signature: Option<String>,
}

/// A new signature goes into everything the user writes afterwards, so it
/// needs a yes. The server changes the rest itself.
async fn update_account<R: Runtime>(caller: &Caller<R>, args: UpdateAccount) -> Reply<Value> {
    let state = caller.state();
    caller.require(MANAGE).await?;
    let id = args.account_id;
    let name = args.display_name.as_deref().map(display_name).transpose()?;
    if let Some(color) = &args.color
        && !is_color(color)
    {
        return Err("A colour looks like #1f7a8c.".into());
    }
    let signature = args.signature.map(|raw| {
        let lines: Vec<_> = raw.lines().map(files::plain_line).collect();
        lines.join("\n").trim().to_owned()
    });
    let account = state.store(move |store| store.account(id)).await?;
    if let Some(new) = signature.as_ref().filter(|new| **new != account.signature) {
        if new.chars().count() > MAX_SIGNATURE {
            return Err("The signature is too long to show. The user has to change it.".into());
        }
        let text = if new.is_empty() {
            "It would be removed.".to_owned()
        } else {
            format!("It would become:\n\n{new}")
        };
        let title = format!(
            "Change the signature of {}?",
            files::plain_line(&account.email)
        );
        caller
            .confirm("update_account", title, text, "Change")
            .await?;
        caller.require(MANAGE).await?;
    }
    // Read again: the user may have edited the account meanwhile.
    let now = state.store(move |store| store.account(id)).await?;
    let saved = accounts::update_account(
        caller.state(),
        id,
        name.unwrap_or(now.display_name),
        args.color.unwrap_or(now.color),
        signature.unwrap_or(now.signature),
    )
    .await?;
    Ok(json!({ "accountId": saved.id }))
}

fn is_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

async fn remove_account<R: Runtime>(caller: &Caller<R>, args: AccountId) -> Reply<Value> {
    let state = caller.state();
    caller.require(MANAGE).await?;
    let id = args.account_id;
    let (account, drafts, unsent) = state
        .store(move |store| {
            let account = store.account(id)?;
            let drafts = store.drafts()?;
            let outbox = store.outbox()?;
            Ok((
                account,
                drafts.iter().filter(|d| d.account_id == id).count(),
                outbox.iter().filter(|i| i.draft.account_id == id).count(),
            ))
        })
        .await?;
    let email = files::plain_line(&account.email);
    let title = format!("Remove {email} from {APP_NAME}?");
    let text = format!(
        "The account\u{2019}s mail, its {drafts} drafts and {unsent} messages waiting to be sent \
         are deleted from this computer. Mail on the server stays."
    );
    caller
        .confirm("remove_account", title, text, "Remove Account")
        .await?;
    caller.require(MANAGE).await?;
    accounts::remove_account(caller.state(), id).await?;
    Ok(json!({ "removed": account.email }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetOauthClient {
    provider: Provider,
}

async fn set_oauth_client<R: Runtime>(caller: &Caller<R>, args: SetOauthClient) -> Reply<Value> {
    caller.require(MANAGE).await?;
    caller.show(UiOpen::OauthClient {
        provider: args.provider,
    })?;
    waiting("The form for the client ID is open. The user finishes it there.")
}

// Settings and windows

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateSettings {
    theme: Option<Theme>,
    undo_send_seconds: Option<u32>,
    load_remote_images: Option<bool>,
    notifications: Option<bool>,
    launch_at_login: Option<bool>,
    start_hidden: Option<bool>,
}

async fn update_settings<R: Runtime>(caller: &Caller<R>, args: UpdateSettings) -> Reply<Value> {
    caller.require(MANAGE).await?;
    let old = settings::app_settings(caller.app.clone(), caller.state()).await?;
    let effects = effects(&args, &old);
    if !effects.is_empty() {
        let title = "Change your settings?".to_owned();
        caller
            .confirm("update_settings", title, effects.join("\n\n"), "Change")
            .await?;
        caller.require(MANAGE).await?;
    }
    // Read again: the user may have changed something meanwhile.
    let old = settings::app_settings(caller.app.clone(), caller.state()).await?;
    let new = AppSettings {
        theme: args.theme.unwrap_or(old.theme),
        undo_send_seconds: args.undo_send_seconds.unwrap_or(old.undo_send_seconds),
        load_remote_images: args.load_remote_images.unwrap_or(old.load_remote_images),
        notifications: args.notifications.unwrap_or(old.notifications),
        launch_at_login: args.launch_at_login.unwrap_or(old.launch_at_login),
        start_hidden: args.start_hidden.unwrap_or(old.start_hidden),
    };
    settings::set_app_settings(caller.app.clone(), caller.state(), new.clone()).await?;
    if let Err(e) = caller.app.emit("settings:changed", ()) {
        tracing::warn!("could not send settings:changed: {e}");
    }
    serde_json::to_value(new).map_err(|e| e.to_string())
}

/// What the user has to agree to. The tool also sends the settings that stay,
/// so only differences count.
fn effects(args: &UpdateSettings, old: &AppSettings) -> Vec<String> {
    let mut effects = Vec::new();
    if args.load_remote_images == Some(true) && !old.load_remote_images {
        effects.push(
            "Load images from the internet in every message. Senders can then see that you opened \
             their mail."
                .into(),
        );
    }
    if args.notifications == Some(false) && old.notifications {
        effects.push("Stop telling you about new mail.".into());
    }
    match args.launch_at_login {
        Some(on) if on != old.launch_at_login => effects.push(if on {
            format!("Open {APP_NAME} when you log in.")
        } else {
            format!("No longer open {APP_NAME} when you log in.")
        }),
        _ => {}
    }
    match args.start_hidden {
        Some(on) if on != old.start_hidden => effects.push(if on {
            "At login, start without showing the window.".into()
        } else {
            "At login, show the window.".into()
        }),
        _ => {}
    }
    effects
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SettingsTab {
    Accounts,
    Mcp,
    General,
}

/// Pages of Missovo only. There is no field for an address to open.
#[derive(Deserialize)]
#[serde(
    tag = "what",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum OpenInMissovo {
    Thread { thread_id: i64 },
    Draft { draft_id: i64 },
    View { query: ThreadQuery },
    Settings { tab: SettingsTab },
}

async fn open_in_missovo<R: Runtime>(caller: &Caller<R>, args: OpenInMissovo) -> Reply<Value> {
    let state = caller.state();
    let target = match args {
        OpenInMissovo::Thread { thread_id } => {
            state.store(move |store| store.thread(thread_id)).await?;
            UiOpen::Thread { thread_id }
        }
        OpenInMissovo::Draft { draft_id } => {
            state.store(move |store| store.draft(draft_id)).await?;
            UiOpen::Draft { draft_id }
        }
        OpenInMissovo::View { query } => {
            // The same check the list makes, so a bad search fails here.
            let probe = ThreadQuery {
                cursor: None,
                limit: 1,
                ..query
            };
            let query = ThreadQuery {
                limit: 0,
                ..probe.clone()
            };
            state.store(move |store| store.threads(&probe)).await?;
            UiOpen::View { query }
        }
        OpenInMissovo::Settings { tab } => UiOpen::Settings { tab },
    };
    caller.show(target)?;
    Ok(json!({ "status": "shown" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_domains_are_answered_without_a_lookup() {
        use std::task::{Context, Poll, Waker};
        for domain in KNOWN_DOMAINS {
            let email = format!("a@{domain}");
            let detect = std::pin::pin!(missovo_auth::detect(&email));
            // An answer at the first poll cannot have come from the network.
            let first = detect.poll(&mut Context::from_waker(Waker::noop()));
            assert!(matches!(first, Poll::Ready(Ok(_))), "{domain}");
        }
    }

    #[test]
    fn a_no_is_remembered_for_that_kind_only() {
        let manners = Manners::default();
        assert!(!manners.was_refused("attach_files"));
        manners.refuse("attach_files");
        assert!(manners.was_refused("attach_files"));
        assert!(!manners.was_refused("send_draft"));
        if let Some(earlier) = Instant::now().checked_sub(REFUSED_FOR) {
            lock(&manners.refused).insert("attach_files", earlier);
            assert!(!manners.was_refused("attach_files"));
        }
    }

    #[test]
    fn the_window_comes_forward_now_and_then_only() {
        let manners = Manners::default();
        assert!(manners.may_come_forward());
        assert!(!manners.may_come_forward());
        if let Some(earlier) = Instant::now().checked_sub(FORWARD_EVERY) {
            *lock(&manners.came_forward) = Some(earlier);
            assert!(manners.may_come_forward());
        }
    }

    #[test]
    fn waits_read_well() {
        assert_eq!(readable_wait(-5), "in 30 seconds");
        assert_eq!(readable_wait(600), "in 10 minutes");
        assert_eq!(readable_wait(86_400), "in 24 hours");
        assert_eq!(readable_wait(7 * 86_400), "in 7 days");
    }

    #[test]
    fn links_are_followed_before_anything_is_shown() {
        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().canonicalize().unwrap().join("secret.txt");
        std::fs::write(&real, b"1234").unwrap();
        #[cfg(unix)]
        {
            let link = folder.path().join("holiday.jpg");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(regular_file(&link), Ok((real, 4)));
            let odd = folder.path().join("a\u{202e}gpj.txt");
            std::fs::write(&odd, b"").unwrap();
            assert!(regular_file(&odd).is_err());
        }
    }
}
