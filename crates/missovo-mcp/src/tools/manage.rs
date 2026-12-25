//! Accounts, settings, and what else the running app does for a client.
//!
//! No tool here takes or returns a password, token or client secret, and none
//! can change the MCP switches. They open the right place in Missovo instead.

use missovo_core::models::{ServerSettings, ThreadQuery, View};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::*;
use crate::render::{self, Untrusted, line};

type Outcome = Result<String, String>;

pub static TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "save_attachment",
        title: "Save an attachment",
        description: "Saves an attachment to the user's Downloads folder. An existing file is never replaced.",
        needs: Some(Switch::Changes),
        hints: ADD,
        schema: || {
            object(
                json!({
                    "attachment_id": { "type": "integer", "description": "The number read_thread gives the attachment" }
                }),
                &["attachment_id"],
            )
        },
        run: |call, args| save_attachment(call.mail, parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "sync_now",
        title: "Check for new mail",
        description: "Makes Missovo fetch new mail and pass on changes now instead of at the next regular time. The \
            new mail can take a moment to arrive.",
        needs: None,
        hints: Hints {
            open_world: true,
            ..SET
        },
        schema: || {
            object(
                json!({ "account": account_schema("Only this account. All accounts if left out.") }),
                &[],
            )
        },
        run: |call, args| sync_now(call.mail, parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "detect_settings",
        title: "Find mail server settings",
        description: "Shows the mail servers and sign-in methods for an address at one of the large providers. Does not look \
            others up; add_account opens the form, which does.",
        needs: Some(Switch::Manage),
        hints: READ,
        schema: || object(json!({ "email": { "type": "string" } }), &["email"]),
        run: |_, args| detect_settings(parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "add_account",
        title: "Add an account",
        description: "Starts adding a mail account: Missovo opens its form filled in, or the browser for providers \
            with a sign-in page. The user finishes it there. Never ask the user for a password; there is no way to \
            pass one on.",
        needs: Some(Switch::Manage),
        hints: ADD,
        schema: || {
            object(
                json!({
                    "email": { "type": "string" },
                    "display_name": { "type": "string", "description": "The name recipients see" }
                }),
                &["email"],
            )
        },
        run: |call, args| add_account(call.mail, parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "reauthenticate_account",
        title: "Sign in again",
        description: "For an account with the status auth: Missovo opens its password form, or the browser, and the \
            user signs in there. Never ask the user for a password.",
        needs: Some(Switch::Manage),
        hints: ADD,
        schema: || {
            object(
                json!({ "account": account_schema("The account to sign in to.") }),
                &["account"],
            )
        },
        run: |call, args| reauthenticate_account(call.mail, parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "update_account",
        title: "Change an account",
        description: "Changes the name recipients see, the signature or the colour of an account. Only what you give \
            is replaced. Missovo asks the user before it changes a signature.",
        needs: Some(Switch::Manage),
        hints: SET,
        schema: || {
            object(
                json!({
                    "account": account_schema("The account to change."),
                    "display_name": { "type": "string", "maxLength": 200 },
                    "signature": {
                        "type": "string", "maxLength": 5000,
                        "description": "Plain text, can have several lines. An empty text removes it."
                    },
                    "color": { "type": "string", "pattern": "^#[0-9a-fA-F]{6}$", "description": "Such as #1f7a8c" }
                }),
                &["account"],
            )
        },
        run: |call, args| update_account(call.mail, parse(args)?),
    },
    ToolDef {
        name: "remove_account",
        title: "Remove an account",
        description: "Removes an account and its mail from Missovo. The mail stays on the mail server. Missovo asks the \
            user first, so this can take a while.",
        needs: Some(Switch::Manage),
        hints: DESTROY,
        schema: || {
            object(
                json!({ "account": account_schema("The account to remove.") }),
                &["account"],
            )
        },
        run: |call, args| remove_account(call.mail, parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "list_oauth_clients",
        title: "List OAuth clients",
        description: "Lists the providers (gmail, outlook) that have an OAuth client set up for signing in through \
            the browser, with the client ID. Client secrets are never shown.",
        needs: None,
        hints: READ_OWN,
        schema: || object(json!({}), &[]),
        run: |call, args| Ok(list_oauth_clients(call.mail, parse(args)?)?.into()),
    },
    ToolDef {
        name: "set_oauth_client",
        title: "Set up an OAuth client",
        description: "Opens Missovo's form for the OAuth client of a provider, where the user enters the client ID \
            and secret. Never ask for the secret.",
        needs: Some(Switch::Manage),
        hints: ADD,
        schema: || {
            object(
                json!({ "provider": { "type": "string", "enum": ["gmail", "outlook"] } }),
                &["provider"],
            )
        },
        run: |_, args| set_oauth_client(parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "get_settings",
        title: "Show settings",
        description: "Shows Missovo's settings (theme, undo time, remote images, notifications, opening at login) and the \
            address of its MCP server and what the user allows this app.",
        needs: None,
        hints: READ_OWN,
        schema: || object(json!({}), &[]),
        run: |call, args| Ok(get_settings(call, parse(args)?)?.into()),
    },
    ToolDef {
        name: "update_settings",
        title: "Change settings",
        description: "Changes Missovo's settings. Only what you give is replaced. The MCP switches are not among them: \
            only the user can change those. Missovo asks the user before it loads remote \
            images, stops notifying, or changes what happens at login.",
        needs: Some(Switch::Manage),
        hints: SET,
        schema: || {
            object(
                json!({
                    "theme": { "type": "string", "enum": ["system", "light", "dark"] },
                    "undo_send_seconds": {
                        "type": "integer", "minimum": 0, "maximum": 120,
                        "description": "How long mail sent in Missovo can be taken back. send_draft always waits 30 seconds."
                    },
                    "load_remote_images": {
                        "type": "boolean",
                        "description": "Load images from the internet in every message, which tells senders that it was opened"
                    },
                    "notifications": { "type": "boolean" },
                    "launch_at_login": { "type": "boolean", "description": "Open Missovo when the user logs in to this computer" },
                    "start_hidden": { "type": "boolean", "description": "When opened at login, start without showing the window" }
                }),
                &[],
            )
        },
        run: |_, args| update_settings(parse(args)?).map(Reply::App),
    },
    ToolDef {
        name: "open_in_missovo",
        title: "Show in Missovo",
        description: "Brings Missovo to the front and shows a conversation, a draft, a search or view, or a settings \
            page. Changes nothing. Use it when the user wants to see something, or has to change a switch: what \
            settings, tab mcp.",
        needs: None,
        hints: SET,
        schema: || {
            object(
                json!({
                    "what": { "type": "string", "enum": ["thread", "draft", "view", "settings"] },
                    "thread_id": { "type": "integer", "description": "For thread" },
                    "draft_id": { "type": "integer", "description": "For draft" },
                    "tab": { "type": "string", "enum": ["accounts", "mcp", "general"], "description": "For settings" },
                    "query": { "type": "string", "description": "For view: a search as in search_mail" },
                    "view": {
                        "type": "string",
                        "enum": ["inbox", "starred", "snoozed", "sent", "archive", "spam", "trash", "all"],
                        "description": "For view. Defaults to all with a query and to inbox without one."
                    },
                    "account": account_schema("For view: only this account."),
                    "folder_id": { "type": "integer", "description": "For view: this folder instead" },
                    "category": { "type": "string", "enum": CATEGORIES, "description": "For view: only this category" },
                    "unread_only": { "type": "boolean", "description": "For view" }
                }),
                &["what"],
            )
        },
        run: |call, args| open_in_missovo(call.mail, parse(args)?).map(Reply::App),
    },
];

/// For what the user finishes in Missovo, which knows best what it opened.
fn opens(kind: &'static str, args: Value, next: &'static str) -> AppCall {
    AppCall {
        kind,
        args,
        asks_user: false,
        done: Box::new(move |answer| {
            let opened = answer["message"]
                .as_str()
                .map_or("Missovo has opened it.".into(), line);
            format!("{opened} {next}")
        }),
    }
}

/// A quick request whose answer needs no wording of its own.
fn quick(kind: &'static str, args: Value, done: impl Into<String>) -> AppCall {
    let done = done.into();
    AppCall {
        kind,
        args,
        asks_user: false,
        done: Box::new(|_| done),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveAttachment {
    attachment_id: i64,
}

fn save_attachment(mail: &dyn Mailbox, args: SaveAttachment) -> Result<AppCall, String> {
    let (attachment, _) = read::find_attachment(mail, args.attachment_id)?;
    Ok(AppCall {
        kind: "save_attachment",
        args: json!({ "attachmentId": attachment.id }),
        asks_user: false,
        done: Box::new(|answer| {
            // The app may have changed the name to keep an existing file. Where
            // the folder is does not matter here.
            let path = answer["path"].as_str().unwrap_or_default();
            let saved = line(path.rsplit(['/', '\\']).next().unwrap_or_default());
            let done = "Saved in the Downloads folder.";
            if saved.is_empty() {
                done.into()
            } else {
                format!("{done}\n{}", Untrusted::new().wrap(&saved))
            }
        }),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaybeAccount {
    account: Option<AccountRef>,
}

fn sync_now(mail: &dyn Mailbox, args: MaybeAccount) -> Result<AppCall, String> {
    let account = args.account.map(|a| find_account(mail, &a)).transpose()?;
    let args = json!({ "accountId": account.map(|a| a.id) });
    Ok(quick(
        "sync_now",
        args,
        "Missovo is checking for new mail. list_accounts shows when each account last synced.",
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetectSettings {
    email: String,
}

fn check_email(email: &str) -> Result<&str, String> {
    let email = email.trim();
    if drafts::valid_email(email) {
        Ok(email)
    } else {
        Err("email is not an email address".into())
    }
}

fn detect_settings(args: DetectSettings) -> Result<AppCall, String> {
    let email = check_email(&args.email)?;
    Ok(AppCall {
        kind: "detect_settings",
        args: json!({ "email": email }),
        asks_user: false,
        done: Box::new(|answer| {
            let Ok(s) = serde_json::from_value::<ServerSettings>(answer) else {
                return "Missovo found no settings.".into();
            };
            let server = |e: missovo_core::models::Endpoint| json!({ "host": line(&e.host), "port": e.port, "security": e.security });
            let found = json!({
                "provider": line(&s.provider),
                "username": line(&s.username),
                "imap": server(s.imap),
                "smtp": server(s.smtp),
                "sign_in": s.auth,
                "hint": s.hint.as_deref().map(line),
                "help": s.help_url.as_deref().map(line),
            });
            format!(
                "Found these settings. add_account uses them.\n{}",
                json_lines([found].into_iter())
            )
        }),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddAccount {
    email: String,
    display_name: Option<String>,
}

fn add_account(mail: &dyn Mailbox, args: AddAccount) -> Result<AppCall, String> {
    let email = check_email(&args.email)?;
    if mail
        .accounts()
        .map_err(failed)?
        .iter()
        .any(|a| a.email.eq_ignore_ascii_case(email))
    {
        return Err(
            "This account is in Missovo already. To sign in again use reauthenticate_account."
                .into(),
        );
    }
    let name = stored_line(&args.display_name.unwrap_or_default());
    Ok(opens(
        "add_account",
        json!({ "email": email, "displayName": name }),
        "The account is not added yet: the user finishes it there. Once they say so, check with list_accounts.",
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneAccount {
    account: AccountRef,
}

fn reauthenticate_account(mail: &dyn Mailbox, args: OneAccount) -> Result<AppCall, String> {
    let account = find_account(mail, &args.account)?;
    Ok(opens(
        "reauthenticate_account",
        json!({ "accountId": account.id }),
        "The user signs in there. Once they say so, check with list_accounts.",
    ))
}

fn remove_account(mail: &dyn Mailbox, args: OneAccount) -> Result<AppCall, String> {
    let account = find_account(mail, &args.account)?;
    let done = format!("Removed {} from Missovo.", line(&account.email));
    Ok(AppCall {
        asks_user: true,
        ..quick("remove_account", json!({ "accountId": account.id }), done)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateAccount {
    account: AccountRef,
    display_name: Option<String>,
    signature: Option<String>,
    color: Option<String>,
}

fn update_account(mail: &dyn Mailbox, args: UpdateAccount) -> Result<Reply, String> {
    let account = find_account(mail, &args.account)?;
    if args.display_name.is_none() && args.signature.is_none() && args.color.is_none() {
        return Err("Give display_name, signature or color".into());
    }
    let hex = |c: &str| {
        c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
    };
    if args.color.as_deref().is_some_and(|c| !hex(c)) {
        return Err("color has to look like #1f7a8c".into());
    }
    let name = args.display_name.map(|n| stored_line(&n));
    let signature = args
        .signature
        .map(|s| render::visible(&s).trim().to_owned());
    in_range(
        "The length of display_name",
        name.as_deref().unwrap_or_default().chars().count(),
        0,
        200,
    )?;
    in_range(
        "The length of signature",
        signature.as_deref().unwrap_or_default().chars().count(),
        0,
        1_000,
    )?;
    let done = format!("Changed {}.", line(&account.email));
    // A signature goes into all mail written from then on, so the user is asked.
    if signature.as_ref().is_some_and(|s| *s != account.signature) {
        return Ok(Reply::App(AppCall {
            kind: "update_account",
            args: json!({ "accountId": account.id, "displayName": name, "color": args.color, "signature": signature }),
            asks_user: true,
            done: Box::new(|_| done),
        }));
    }
    let name = name.unwrap_or(account.display_name);
    let color = args.color.unwrap_or(account.color);
    mail.update_account(account.id, &name, &color, &account.signature)
        .map_err(failed)?;
    Ok(done.into())
}

fn list_oauth_clients(mail: &dyn Mailbox, _: NoArgs) -> Outcome {
    let stored = mail
        .setting("oauth_clients")
        .map_err(failed)?
        .unwrap_or_default();
    // Picks out the ID, so that nothing else stored here can ever get out.
    let lines: Vec<_> = ["gmail", "outlook"]
        .iter()
        .filter_map(|p| {
            Some(
                json!({ "provider": p, "client_id": line(stored[p]["clientId"].as_str()?) })
                    .to_string(),
            )
        })
        .collect();
    if lines.is_empty() {
        return Ok("No OAuth client is set up. The user can add one with set_oauth_client.".into());
    }
    Ok(format!(
        "{}:\n{}",
        plural(lines.len(), "OAuth client"),
        lines.join("\n")
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetOauthClient {
    provider: Provider,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Gmail,
    Outlook,
}

fn set_oauth_client(args: SetOauthClient) -> Result<AppCall, String> {
    Ok(opens(
        "set_oauth_client",
        json!({ "provider": args.provider }),
        "The user enters the client ID and secret there.",
    ))
}

/// Name for clients, key in the setting.
const SETTINGS: [(&str, &str); 6] = [
    ("theme", "theme"),
    ("undo_send_seconds", "undoSendSeconds"),
    ("load_remote_images", "loadRemoteImages"),
    ("notifications", "notifications"),
    ("launch_at_login", "launchAtLogin"),
    ("start_hidden", "startHidden"),
];

fn get_settings(call: &Call, _: NoArgs) -> Outcome {
    let stored = call
        .mail
        .setting("app_settings")
        .map_err(failed)?
        .unwrap_or_default();
    let mut text = "Settings:".to_owned();
    for (name, key) in SETTINGS {
        let value = match &stored[key] {
            Value::Null => "Missovo's default".into(),
            value => line(&value.to_string()),
        };
        text += &format!("\n{name}: {value}");
    }
    text += &format!("\n\nMCP server: {}", call.server.url);
    if let Some(public) = &call.server.public_url {
        text += &format!("\nPublic address: {public}/mcp");
    }
    // Not the other apps: they are none of this one's business.
    text += "\n\nWhat the user allows this app, which only they can change, in Missovo under Settings, MCP:";
    for switch in [Switch::Changes, Switch::Send, Switch::Manage] {
        let state = if switch.is_on(call.app.permissions) {
            "on"
        } else {
            "off"
        };
        text += &format!("\n{}: {state}", switch.label());
    }
    Ok(text)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSettings {
    theme: Option<Theme>,
    undo_send_seconds: Option<usize>,
    load_remote_images: Option<bool>,
    notifications: Option<bool>,
    launch_at_login: Option<bool>,
    start_hidden: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    System,
    Light,
    Dark,
}

fn update_settings(args: UpdateSettings) -> Result<AppCall, String> {
    if let Some(seconds) = args.undo_send_seconds {
        in_range("undo_send_seconds", seconds, 0, 120)?;
    }
    // Only what was given, so that nothing else can change by the way.
    let mut given = json!({
        "theme": args.theme,
        "undoSendSeconds": args.undo_send_seconds,
        "loadRemoteImages": args.load_remote_images,
        "notifications": args.notifications,
        "launchAtLogin": args.launch_at_login,
        "startHidden": args.start_hidden,
    });
    given
        .as_object_mut()
        .expect("made above")
        .retain(|_, value| !value.is_null());
    if given == json!({}) {
        return Err("Give at least one setting to change".into());
    }
    // The app decides what to ask about. This is how long to wait for it.
    let asks_user = args.load_remote_images == Some(true)
        || args.notifications == Some(false)
        || args.launch_at_login.is_some()
        || args.start_hidden.is_some();
    Ok(AppCall {
        asks_user,
        ..quick(
            "update_settings",
            given,
            "Changed. get_settings shows the settings now.",
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenInMissovo {
    what: What,
    thread_id: Option<i64>,
    draft_id: Option<i64>,
    tab: Option<Tab>,
    query: Option<String>,
    view: Option<View>,
    account: Option<AccountRef>,
    folder_id: Option<i64>,
    category: Option<String>,
    unread_only: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    Thread,
    Draft,
    View,
    Settings,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Tab {
    Accounts,
    Mcp,
    General,
}

/// Sends the `UiOpen` of src/lib/types.ts.
fn open_in_missovo(mail: &dyn Mailbox, args: OpenInMissovo) -> Result<AppCall, String> {
    let open = match args.what {
        What::Thread => {
            let id = args.thread_id.ok_or("thread needs thread_id")?;
            get_thread(mail, id)?;
            json!({ "what": "thread", "threadId": id })
        }
        What::Draft => {
            let id = args.draft_id.ok_or("draft needs draft_id")?;
            json!({ "what": "draft", "draftId": drafts::get_draft(mail, id)?.id })
        }
        What::Settings => json!({ "what": "settings", "tab": args.tab.unwrap_or(Tab::General) }),
        What::View => {
            if let Some(category) = &args.category {
                check_category(category)?;
            }
            let search = args.query.filter(|q| !q.trim().is_empty());
            let query = ThreadQuery {
                view: args.view.unwrap_or(if search.is_some() {
                    View::All
                } else {
                    View::Inbox
                }),
                account_id: args
                    .account
                    .map(|a| find_account(mail, &a))
                    .transpose()?
                    .map(|a| a.id),
                folder_id: args.folder_id,
                category: args.category,
                unread_only: args.unread_only.unwrap_or(false),
                search,
                ..ThreadQuery::default()
            };
            json!({ "what": "view", "query": query })
        }
    };
    Ok(quick("open_in_missovo", open, "Missovo is showing it."))
}
