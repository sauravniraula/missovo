//! The storage surface the AI layer and the MCP server are written against.
//! `Store` implements it over SQLite; tests can supply a fake.

use crate::Result;
use crate::models::*;

/// Every method is synchronous and quick (local SQLite). Changes to mail are
/// applied locally and queued; the running app replays the queue to the mail
/// server, so a process without credentials can use this trait safely.
pub trait MailAccess: Send + Sync {
    fn accounts(&self) -> Result<Vec<Account>>;
    fn folders(&self) -> Result<Vec<Folder>>;
    fn threads(&self, query: &ThreadQuery) -> Result<ThreadPage>;
    /// `Error::NotFound` when the thread does not exist.
    fn thread(&self, id: i64) -> Result<ThreadDetail>;
    fn apply(&self, thread_ids: &[i64], action: &ThreadAction) -> Result<()>;

    /// Creates the draft when `id` is 0. Returns it as stored.
    fn save_draft(&self, draft: &Draft) -> Result<Draft>;
    fn draft(&self, id: i64) -> Result<Draft>;
    /// Queue a saved draft for sending at `send_at` (Unix seconds).
    fn queue_send(&self, draft_id: i64, send_at: i64) -> Result<OutboxItem>;

    fn set_summary(&self, thread_id: i64, summary: &ThreadSummaryAi) -> Result<()>;
    fn set_category(&self, thread_id: i64, category: &str, gist: Option<&str>) -> Result<()>;
    /// Newest inbox threads that have no category yet.
    fn uncategorised(&self, limit: u32) -> Result<Vec<ThreadSummary>>;

    /// Small JSON settings blobs, keyed by name. Never put secrets here.
    fn setting(&self, key: &str) -> Result<Option<serde_json::Value>>;
    fn set_setting(&self, key: &str, value: &serde_json::Value) -> Result<()>;
}

/// Passwords, tokens and API keys. Backed by the OS keychain in the app.
pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}
