//! Types shared by the mail engine, the AI layer, the MCP server and the UI.
//! `src/lib/types.ts` mirrors this file; change both together.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthKind {
    Password,
    OAuth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the first byte.
    Tls,
    /// Plain connection upgraded with STARTTLS before authentication.
    StartTls,
    /// No encryption. Only accepted for loopback hosts.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    /// "gmail", "outlook", "icloud", "yahoo", "fastmail", "proton" or "imap".
    pub provider: String,
    pub username: String,
    pub imap: Endpoint,
    pub smtp: Endpoint,
    /// Sign-in methods to offer, best first.
    pub auth: Vec<AuthKind>,
    /// Shown next to the password field, e.g. how to get an app password.
    pub hint: Option<String>,
    pub help_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: i64,
    pub email: String,
    pub display_name: String,
    pub color: String,
    pub signature: String,
    pub auth: AuthKind,
    pub server: ServerSettings,
    /// "idle", "syncing", "error" or "auth" (needs to sign in again).
    pub status: String,
    pub last_error: Option<String>,
    pub last_sync: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Archive,
    Spam,
    Trash,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    pub path: String,
    pub role: FolderRole,
    pub unread: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Address {
    #[serde(default)]
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: i64,
    pub filename: String,
    pub mime_type: String,
    pub size: i64,
    pub inline: bool,
}

/// All timestamps are Unix seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub id: i64,
    pub account_id: i64,
    pub subject: String,
    pub participants: Vec<Address>,
    pub snippet: String,
    pub date: i64,
    pub message_count: i64,
    pub unread: bool,
    pub starred: bool,
    pub has_attachments: bool,
    /// "important", "personal", "updates", "newsletters" or "promotions".
    pub category: Option<String>,
    /// One-line AI gist, when there is one.
    pub gist: Option<String>,
    pub snoozed_until: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: i64,
    pub thread_id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub message_id: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub text: String,
    /// Sanitised by the core. Remote images are kept as `data-remote-src`
    /// so nothing loads until the reader allows it.
    pub html: Option<String>,
    pub remote_images: i64,
    pub unread: bool,
    pub starred: bool,
    pub outgoing: bool,
    /// An http(s) or mailto address from List-Unsubscribe.
    pub unsubscribe: Option<String>,
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDetail {
    pub thread: ThreadSummary,
    /// Oldest first.
    pub messages: Vec<Message>,
    pub summary: Option<ThreadSummaryAi>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummaryAi {
    pub gist: String,
    pub points: Vec<String>,
    pub actions: Vec<ActionItem>,
    pub created_at: i64,
    /// True when mail arrived after the summary was written.
    #[serde(default)]
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionItem {
    pub text: String,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub due: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    #[default]
    Inbox,
    Starred,
    Snoozed,
    Sent,
    Archive,
    Spam,
    Trash,
    /// Everything except spam and trash.
    All,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThreadQuery {
    pub view: View,
    /// None is the unified view over every account.
    pub account_id: Option<i64>,
    /// Overrides `view` when set.
    pub folder_id: Option<i64>,
    pub category: Option<String>,
    pub unread_only: bool,
    /// Addresses or whole domains: only conversations whose latest received
    /// message is from one of them. Empty means anyone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub senders: Vec<String>,
    /// Free text plus from: to: subject: has:attachment is:unread is:starred
    /// is:bulk before: after: latest_before: latest_after: (YYYY-MM-DD). A minus
    /// in front excludes; from:a,b means either.
    pub search: Option<String>,
    /// Opaque value from `ThreadPage::next_cursor`.
    pub cursor: Option<String>,
    /// 0 means the default of 50. Capped at 200.
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPage {
    pub items: Vec<ThreadSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ThreadAction {
    Archive,
    Trash,
    Spam,
    /// Move back to the inbox.
    Inbox,
    /// Undo the last move: every message returns to the folder it came from.
    /// Does nothing when no move is on record.
    Restore,
    Read,
    Unread,
    Star,
    Unstar,
    Move {
        #[serde(rename = "folderId")]
        folder_id: i64,
    },
    Snooze {
        until: i64,
    },
    Unsnooze,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Draft {
    /// 0 for a draft that has not been saved yet.
    pub id: i64,
    pub account_id: i64,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    /// Plain text. The HTML part is generated from it when sending.
    pub body: String,
    /// Database id of the message being answered.
    pub in_reply_to: Option<i64>,
    /// Absolute paths of files to attach.
    pub attachments: Vec<String>,
    /// The version. Rises with every change of the content and with nothing else.
    pub updated_at: i64,
    /// Written elsewhere with formatting, which the first edit of the text
    /// removes. Ignored by `save_draft`.
    pub formatted: bool,
    /// The conversation of `in_reply_to`, if it is here. Ignored by `save_draft`.
    pub thread_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxItem {
    pub id: i64,
    pub draft: Draft,
    pub send_at: i64,
    pub attempts: i64,
    pub last_error: Option<String>,
}
