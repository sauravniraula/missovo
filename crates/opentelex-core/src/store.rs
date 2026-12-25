//! SQLite storage. Safe to open from several processes at once (WAL).

mod accounts;
mod bulk;
mod contacts;
mod copies;
mod drafts;
mod files;
mod missovo;
mod ops;
mod query;
mod search;
mod sync;
mod text;
mod threads;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::access::MailAccess;
use crate::models::*;
use crate::{Error, Result};

pub use bulk::{
    BatchApplied, BatchFailure, BatchPreview, BatchStatus, BatchUndone, BulkAction, GroupBy,
    Include, MailSummary, SenderGroup, Skipped, ThreadLine,
};
pub use copies::{DraftUpload, Received, StaleCopy};
pub use missovo::adopt_missovo;
pub use search::check_search;

/// Entry n brings the database from version n to n + 1. Never edit one that shipped.
const MIGRATIONS: &[&str] = &[
    include_str!("store/schema.sql"),
    include_str!("store/bulk.sql"),
];

/// How long to wait for another process that is writing.
const BUSY: Duration = Duration::from_secs(20);
const IDLE_READERS: usize = 4;

/// One connection writes; any number read at the same time, each from its own
/// snapshot, so a long sync never blocks the UI.
pub struct Store {
    path: PathBuf,
    /// Attachment directory.
    files: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
    /// Never writes, so that `PRAGMA data_version` sees every commit.
    watcher: Mutex<Connection>,
    /// Proves to other processes that this one is alive while it sends.
    sender: Mutex<Option<drafts::Sender>>,
}

/// A parsed message as it came off the wire, before it has a database id.
#[derive(Debug, Clone, Default)]
pub struct ParsedMessage {
    /// Without angle brackets. Synthesised from a content hash when missing.
    pub message_id: String,
    pub in_reply_to: Option<String>,
    /// Oldest first, without angle brackets.
    pub references: Vec<String>,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    pub date: i64,
    pub text: String,
    /// Already sanitised.
    pub html: Option<String>,
    pub remote_images: i64,
    pub unsubscribe: Option<String>,
    /// The headers say that it went to a list or to many people.
    pub bulk: bool,
    pub attachments: Vec<ParsedAttachment>,
}

/// A message from the Drafts folder.
#[derive(Debug, Clone, Default)]
pub struct ParsedDraft {
    pub message: ParsedMessage,
    pub bcc: Vec<Address>,
    /// Which draft it is a copy of, if this app made it.
    pub key: Option<String>,
    /// It looks different from its text.
    pub formatted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedAttachment {
    pub filename: String,
    pub mime_type: String,
    pub content_id: Option<String>,
    pub inline: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderState {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub highest_modseq: u64,
    /// Lowest UID fetched so far; older mail is backfilled below it.
    pub lowest_uid: Option<u32>,
    pub backfill_done: bool,
}

/// A queued change to replay on the mail server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingOp {
    pub id: i64,
    pub account_id: i64,
    pub attempts: i64,
    pub kind: OpKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OpKind {
    SetFlags {
        folder: String,
        uids: Vec<u32>,
        seen: Option<bool>,
        flagged: Option<bool>,
    },
    /// `messages` pairs each database id with its UID in `from`.
    Move {
        from: String,
        to: String,
        messages: Vec<(i64, u32)>,
    },
}

/// `<data dir>/Opentelex/opentelex.db` for this OS. `OPENTELEX_DATA_DIR` overrides the directory.
pub fn default_path() -> PathBuf {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = var("OPENTELEX_DATA_DIR").unwrap_or_else(|| {
        let base = if cfg!(windows) {
            var("APPDATA")
        } else if cfg!(target_os = "macos") {
            var("HOME").map(|home| home.join("Library/Application Support"))
        } else {
            var("XDG_DATA_HOME")
                .filter(|dir| dir.is_absolute())
                .or_else(|| var("HOME").map(|home| home.join(".local/share")))
        };
        base.unwrap_or_default().join("Opentelex")
    });
    dir.join("opentelex.db")
}

impl Store {
    /// Creates and migrates the database. Attachments live in a sibling directory.
    pub fn open(path: &Path) -> Result<Store> {
        files::prepare(path)?;
        let mut writer = connect(path)?;
        migrate(&mut writer)?;
        let store = Store {
            path: path.to_owned(),
            files: sibling(path, "attachments"),
            writer: Mutex::new(writer),
            readers: Mutex::new(Vec::new()),
            watcher: Mutex::new(connect_reader(path)?),
            sender: Mutex::new(None),
        };
        files::restrict_database(path)?;
        files::create_dir(&store.files).map_err(storage)?;
        store.purge()?;
        Ok(store)
    }

    /// Changes whenever any process writes. Cheap enough to poll every second.
    pub fn change_counter(&self) -> Result<i64> {
        Ok(lock(&self.watcher).query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    /// Runs `f` on one consistent snapshot.
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let pooled = lock(&self.readers).pop();
        let mut conn = match pooled {
            Some(conn) => conn,
            None => connect_reader(&self.path)?,
        };
        let tx = conn.transaction()?;
        let result = f(&tx);
        drop(tx);
        let mut idle = lock(&self.readers);
        if idle.len() < IDLE_READERS {
            idle.push(conn);
        }
        result
    }

    /// Runs `f` holding the write lock; an error undoes everything.
    fn write<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        write_on(&mut lock(&self.writer), f)
    }
}

fn write_on<T>(conn: &mut Connection, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = f(&tx)?;
    tx.commit()?;
    Ok(value)
}

/// A panic while holding a connection has already rolled its transaction back.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn connect(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(BUSY)?;
    conn.set_prepared_statement_cache_capacity(128);
    // Switching a new file to WAL can report "busy" without waiting.
    let start = std::time::Instant::now();
    while let Err(e) = conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16000;",
    ) {
        let busy = matches!(
            e.sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        );
        if !busy || start.elapsed() > BUSY {
            return Err(e.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(conn)
}

fn connect_reader(path: &Path) -> Result<Connection> {
    let conn = connect(path)?;
    conn.execute_batch("PRAGMA query_only = ON")?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version = |c: &Connection| {
        c.query_row("PRAGMA user_version", [], |r| {
            r.get::<_, i64>(0).map(|v| v as usize)
        })
    };
    if version(conn)? == MIGRATIONS.len() {
        return Ok(());
    }
    write_on(conn, |tx| {
        // Another process may have migrated while this one waited.
        let current = version(tx)?;
        let pending = MIGRATIONS.get(current..).ok_or_else(|| {
            Error::Storage("the mail database was made by a newer version of Opentelex".into())
        })?;
        for sql in pending {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
        Ok(())
    })
}

/// `opentelex-attachments` next to `opentelex.db`.
fn sibling(path: &Path, name: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem}-{name}"))
}

fn storage(e: std::io::Error) -> Error {
    Error::Storage(e.to_string())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn to_json(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

/// Reads a JSON column.
fn json<T: DeserializeOwned>(row: &rusqlite::Row, index: &str) -> rusqlite::Result<T> {
    let text = row.get_ref(index)?.as_str()?;
    serde_json::from_str(text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn role_name(role: FolderRole) -> &'static str {
    match role {
        FolderRole::Inbox => "inbox",
        FolderRole::Sent => "sent",
        FolderRole::Drafts => "drafts",
        FolderRole::Archive => "archive",
        FolderRole::Spam => "spam",
        FolderRole::Trash => "trash",
        FolderRole::Other => "other",
    }
}

fn role_from(name: &str) -> FolderRole {
    match name {
        "inbox" => FolderRole::Inbox,
        "sent" => FolderRole::Sent,
        "drafts" => FolderRole::Drafts,
        "archive" => FolderRole::Archive,
        "spam" => FolderRole::Spam,
        "trash" => FolderRole::Trash,
        _ => FolderRole::Other,
    }
}

impl MailAccess for Store {
    fn accounts(&self) -> Result<Vec<Account>> {
        self.list_accounts()
    }
    fn folders(&self) -> Result<Vec<Folder>> {
        self.list_folders()
    }
    fn threads(&self, query: &ThreadQuery) -> Result<ThreadPage> {
        self.list_threads(query)
    }
    fn thread(&self, id: i64) -> Result<ThreadDetail> {
        self.thread_detail(id)
    }
    fn apply(&self, thread_ids: &[i64], action: &ThreadAction) -> Result<()> {
        self.apply_action(thread_ids, action)
    }
    fn save_draft(&self, draft: &Draft) -> Result<Draft> {
        self.store_draft(draft)
    }
    fn draft(&self, id: i64) -> Result<Draft> {
        self.read(|c| drafts::load(c, id))
    }
    fn queue_send(&self, draft_id: i64, send_at: i64) -> Result<OutboxItem> {
        self.enqueue_send(draft_id, send_at)
    }
    fn set_summary(&self, thread_id: i64, summary: &ThreadSummaryAi) -> Result<()> {
        self.store_summary(thread_id, summary)
    }
    fn set_category(&self, thread_id: i64, category: &str, gist: Option<&str>) -> Result<()> {
        self.store_category(thread_id, category, gist)
    }
    fn uncategorised(&self, limit: u32) -> Result<Vec<ThreadSummary>> {
        self.list_uncategorised(limit)
    }
    fn setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        self.load_setting(key)
    }
    fn set_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        self.store_setting(key, value)
    }
}
