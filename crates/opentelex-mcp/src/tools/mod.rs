//! The tools of docs/MCP.md. Each `run` is synchronous, takes the raw arguments
//! and returns the result, or an error the client model can act on.

mod bulk;
mod drafts;
mod filters;
mod manage;
mod organise;
mod read;

use std::collections::HashMap;

use opentelex_core::Error;
use opentelex_core::models::*;
use rmcp::model::{ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::render::{Untrusted, date, line, now, stored_line};
use crate::{ConnectedApp, Mailbox, McpPermissions, McpServerInfo};

const CATEGORIES: [&str; 5] = [
    "important",
    "personal",
    "updates",
    "newsletters",
    "promotions",
];
const MAX_THREADS: usize = 50;
/// The same for conversations in few words.
const MAX_COMPACT: usize = 500;
const PAGE_CHARS: usize = 20_000;

pub struct ToolDef {
    pub name: &'static str,
    title: &'static str,
    description: &'static str,
    /// Checked before every call, and added to the description.
    needs: Option<Switch>,
    hints: Hints,
    schema: fn() -> Value,
    run: fn(&Call, JsonObject) -> Result<Reply, String>,
}

/// One call and where it comes from.
pub struct Call<'a> {
    pub mail: &'a dyn Mailbox,
    pub app: &'a ConnectedApp,
    pub server: &'a McpServerInfo,
}

pub enum Reply {
    Text(String),
    Blocks(Vec<ContentBlock>),
    App(AppCall),
}

impl From<String> for Reply {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

/// Work for the app around this server, which has the network, the keychain and a window.
pub struct AppCall {
    /// The tool name.
    pub kind: &'static str,
    /// The arguments in camelCase, as docs/MCP.md has it.
    pub args: Value,
    /// The app puts a question to the user first, so the answer can take a while.
    pub asks_user: bool,
    /// Turns the app's answer into the text of the result.
    pub done: Box<dyn FnOnce(Value) -> String + Send>,
}

#[derive(Clone, Copy)]
enum Switch {
    Changes,
    Send,
    Manage,
}

impl Switch {
    /// As Opentelex calls it.
    fn label(self) -> &'static str {
        match self {
            Self::Changes => "Make changes",
            Self::Send => "Send mail",
            Self::Manage => "Manage accounts and settings",
        }
    }

    fn is_on(self, permissions: McpPermissions) -> bool {
        match self {
            Self::Changes => permissions.allow_changes,
            Self::Send => permissions.allow_send,
            Self::Manage => permissions.allow_manage,
        }
    }
}

struct Hints {
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    /// Brings in text written by strangers, or reaches them.
    open_world: bool,
}

/// Reads mail.
const READ: Hints = Hints {
    read_only: true,
    destructive: false,
    idempotent: true,
    open_world: true,
};
/// Reads what the user has set up.
const READ_OWN: Hints = Hints {
    open_world: false,
    ..READ
};
/// Changes something that can simply be changed again.
const SET: Hints = Hints {
    read_only: false,
    ..READ_OWN
};
/// Makes something new each time.
const ADD: Hints = Hints {
    idempotent: false,
    ..SET
};
const DESTROY: Hints = Hints {
    destructive: true,
    ..SET
};

fn all() -> impl Iterator<Item = &'static ToolDef> {
    [
        read::TOOLS,
        organise::TOOLS,
        bulk::TOOLS,
        drafts::TOOLS,
        manage::TOOLS,
    ]
    .into_iter()
    .flatten()
}

pub fn find(name: &str) -> Option<&'static ToolDef> {
    all().find(|t| t.name == name)
}

pub fn list() -> Vec<Tool> {
    all()
        .map(|t| {
            let Value::Object(schema) = (t.schema)() else {
                unreachable!("schemas are objects")
            };
            let description = match t.needs {
                Some(switch) => format!(
                    "{} Needs the switch \"{}\", which the user has for each app in Opentelex under Settings, MCP.",
                    t.description,
                    switch.label()
                ),
                None => t.description.to_owned(),
            };
            Tool::new(t.name, description, schema)
                .with_title(t.title)
                .with_annotations(
                    ToolAnnotations::with_title(t.title)
                        .read_only(t.hints.read_only)
                        .destructive(t.hints.destructive)
                        .idempotent(t.hints.idempotent)
                        .open_world(t.hints.open_world),
                )
        })
        .collect()
}

pub fn run(tool: &ToolDef, call: &Call, args: JsonObject) -> Result<Reply, String> {
    if let Some(switch) = tool.needs
        && !switch.is_on(call.app.permissions)
    {
        return Err(format!(
            "Nothing was done: the switch \"{}\" is off for this app. Only the user can turn it on, in Opentelex under \
             Settings, MCP.",
            switch.label()
        ));
    }
    (tool.run)(call, args)
}

// ---- Schemas ----

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn thread_schema() -> Value {
    json!({ "type": "integer", "description": "thread_id from search_mail" })
}

fn account_schema(description: &str) -> Value {
    json!({ "type": "string", "description": format!("Email address or id. {description}") })
}

fn offset_schema() -> Value {
    json!({ "type": "integer", "minimum": 0, "default": 0, "description": "Where to start, in characters" })
}

fn max_chars_schema() -> Value {
    json!({
        "type": "integer", "minimum": 1000, "maximum": 50000, "default": PAGE_CHARS,
        "description": "How much to return at once"
    })
}

// ---- Arguments ----

fn parse<T: DeserializeOwned>(args: JsonObject) -> Result<T, String> {
    serde_json::from_value(Value::Object(args))
        .map_err(|e| format!("The arguments are not valid: {e}"))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AccountRef {
    Id(i64),
    Text(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn in_range(name: &str, value: usize, min: usize, max: usize) -> Result<usize, String> {
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(format!("{name} must be between {min} and {max}"))
    }
}

/// A single line to store, within `max` characters.
fn note(name: &str, text: &str, max: usize) -> Result<String, String> {
    let text = stored_line(text);
    match text.chars().count() {
        0 => Err(format!("{name} is empty")),
        n if n > max => Err(format!("{name} is {n} characters long, the most is {max}")),
        _ => Ok(text),
    }
}

fn check_category(category: &str) -> Result<(), String> {
    if CATEGORIES.contains(&category) {
        return Ok(());
    }
    Err(format!(
        "The category has to be one of {}",
        CATEGORIES.join(", ")
    ))
}

fn find_account(mail: &dyn Mailbox, wanted: &AccountRef) -> Result<Account, String> {
    let accounts = mail.accounts().map_err(failed)?;
    let known = known_accounts(&accounts);
    accounts
        .into_iter()
        .find(|a| match wanted {
            AccountRef::Id(id) => a.id == *id,
            AccountRef::Text(t) => {
                a.email.eq_ignore_ascii_case(t.trim()) || t.trim() == a.id.to_string()
            }
        })
        .ok_or_else(|| format!("There is no such account. {known}"))
}

fn known_accounts(accounts: &[Account]) -> String {
    if accounts.is_empty() {
        return "No account has been added to Opentelex yet.".into();
    }
    let list: Vec<_> = accounts
        .iter()
        .map(|a| format!("{} (id {})", line(&a.email), a.id))
        .collect();
    format!("Accounts: {}.", list.join(", "))
}

/// A time in the future, as Unix seconds.
fn future(name: &str, text: &str) -> Result<i64, String> {
    let time: jiff::Timestamp = text.trim().parse().map_err(|_| {
        format!("{name} has to be in RFC 3339 with a UTC offset, such as 2026-03-02T09:00:00+01:00")
    })?;
    let now = now();
    if time.as_second() <= now {
        return Err(format!(
            "{name} has to be in the future. It is now {}.",
            date(now)
        ));
    }
    Ok(time.as_second())
}

// ---- Results ----

fn failed(e: Error) -> String {
    line(&e.to_string())
}

fn account_emails(mail: &dyn Mailbox) -> Result<HashMap<i64, String>, String> {
    Ok(mail
        .accounts()
        .map_err(failed)?
        .into_iter()
        .map(|a| (a.id, line(&a.email)))
        .collect())
}

fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

fn get_thread(mail: &dyn Mailbox, id: i64) -> Result<ThreadDetail, String> {
    mail.thread(id).map_err(|e| match e {
        Error::NotFound(_) => {
            format!("There is no conversation with thread_id {id}. Use search_mail to find it.")
        }
        e => failed(e),
    })
}

/// One JSON object per line, marked as untrusted.
fn json_lines(rows: impl Iterator<Item = Value>) -> String {
    let lines: Vec<_> = rows.map(|r| r.to_string()).collect();
    Untrusted::new().wrap(&lines.join("\n"))
}

/// A part of a long text. Offsets count characters.
struct Page {
    text: String,
    start: usize,
    end: usize,
    length: usize,
}

impl Page {
    fn cut(text: &str, offset: Option<usize>, max: Option<usize>) -> Result<Self, String> {
        let max = in_range("max_chars", max.unwrap_or(PAGE_CHARS), 1_000, 50_000)?;
        let start = offset.unwrap_or(0);
        let length = text.chars().count();
        if start > 0 && start >= length {
            return Err(format!(
                "offset {start} is past the end: there are {length} characters"
            ));
        }
        let mut text: String = text.chars().skip(start).take(max).collect();
        if start + text.chars().count() < length {
            // End on a line break if there is one near the end.
            if let Some(at) = text.rfind('\n').filter(|at| *at > text.len() / 5 * 4) {
                text.truncate(at + 1);
            }
        }
        let end = start + text.chars().count();
        Ok(Self {
            text,
            start,
            end,
            length,
        })
    }

    /// Empty when this is all of it.
    fn position(&self) -> String {
        let Self {
            start, end, length, ..
        } = self;
        if end < length {
            format!(" This is {start} to {end} of {length} characters. Continue with offset {end}.")
        } else if *start > 0 {
            format!(" This is {start} to {end} of {length} characters, the end.")
        } else {
            String::new()
        }
    }
}
