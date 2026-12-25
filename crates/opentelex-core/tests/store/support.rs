//! A store in a temporary directory and shorthand for making mail.

use std::ops::Deref;
use std::path::PathBuf;

use opentelex_core::MailAccess;
use opentelex_core::models::*;
use opentelex_core::store::*;

pub struct TestStore {
    pub store: Store,
    dir: tempfile::TempDir,
}

impl Deref for TestStore {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl TestStore {
    pub fn path(&self) -> PathBuf {
        self.dir.path().join("opentelex.db")
    }

    /// A second handle on the same file, as another process would have.
    pub fn again(&self) -> Store {
        Store::open(&self.path()).unwrap()
    }

    /// A connection of its own, to look behind the interface.
    pub fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path()).unwrap()
    }

    pub fn count(&self, table: &str) -> i64 {
        self.sql()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    pub fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for dir in std::fs::read_dir(self.dir.path().join("opentelex-attachments")).unwrap() {
            for file in std::fs::read_dir(dir.unwrap().path()).unwrap() {
                found.push(file.unwrap().path());
            }
        }
        found
    }

    pub fn list(&self, view: View) -> Vec<i64> {
        ids(&self
            .threads(&ThreadQuery {
                view,
                ..Default::default()
            })
            .unwrap())
    }

    pub fn find(&self, search: &str) -> Vec<i64> {
        let query = ThreadQuery {
            view: View::All,
            search: Some(search.into()),
            ..Default::default()
        };
        ids(&self
            .threads(&query)
            .unwrap_or_else(|e| panic!("search {search:?}: {e}")))
    }

    pub fn folder(&self, id: i64) -> Folder {
        self.folders()
            .unwrap()
            .into_iter()
            .find(|f| f.id == id)
            .unwrap()
    }

    /// (unread, total)
    pub fn counts(&self, id: i64) -> (i64, i64) {
        let folder = self.folder(id);
        (folder.unread, folder.total)
    }

    pub fn act(&self, thread: i64, action: ThreadAction) {
        self.apply(&[thread], &action).unwrap();
    }
}

pub fn ids(page: &ThreadPage) -> Vec<i64> {
    page.items.iter().map(|t| t.id).collect()
}

pub fn empty() -> TestStore {
    let dir = tempfile::tempdir().unwrap();
    TestStore {
        store: Store::open(&dir.path().join("opentelex.db")).unwrap(),
        dir,
    }
}

pub fn server() -> ServerSettings {
    let endpoint = Endpoint {
        host: "127.0.0.1".into(),
        port: 1,
        security: Security::None,
    };
    ServerSettings {
        provider: "imap".into(),
        username: "me".into(),
        imap: endpoint.clone(),
        smtp: endpoint,
        auth: vec![AuthKind::Password],
        hint: None,
        help_url: None,
    }
}

/// An account with the usual folders.
pub struct Mailbox {
    pub account: i64,
    pub inbox: i64,
    pub sent: i64,
    pub archive: i64,
    pub spam: i64,
    pub trash: i64,
    pub work: i64,
}

pub fn mailbox(store: &Store, email: &str) -> Mailbox {
    let account = store
        .add_account(email, "Me", AuthKind::Password, &server())
        .unwrap()
        .id;
    let folder = |path: &str, role| store.upsert_folder(account, path, path, role).unwrap().id;
    Mailbox {
        account,
        inbox: folder("INBOX", FolderRole::Inbox),
        sent: folder("Sent", FolderRole::Sent),
        archive: folder("Archive", FolderRole::Archive),
        spam: folder("Spam", FolderRole::Spam),
        trash: folder("Trash", FolderRole::Trash),
        work: folder("Work", FolderRole::Other),
    }
}

pub fn setup() -> (TestStore, Mailbox) {
    let store = empty();
    let mailbox = mailbox(&store, "me@example.com");
    (store, mailbox)
}

pub fn person(name: &str, email: &str) -> Address {
    Address {
        name: name.into(),
        email: email.into(),
    }
}

/// A message from Ann to the user.
pub fn mail(id: &str, date: i64) -> ParsedMessage {
    ParsedMessage {
        message_id: id.into(),
        from: Some(person("Ann", "ann@example.org")),
        to: vec![person("Me", "me@example.com")],
        subject: format!("Subject {id}"),
        text: format!("Body of {id}"),
        date,
        ..Default::default()
    }
}

pub fn reply(id: &str, date: i64, references: &[&str]) -> ParsedMessage {
    ParsedMessage {
        references: references.iter().map(|r| r.to_string()).collect(),
        in_reply_to: references.last().map(|r| r.to_string()),
        ..mail(id, date)
    }
}

/// A message the user wrote to Ann.
pub fn own(message: ParsedMessage) -> ParsedMessage {
    ParsedMessage {
        from: Some(person("Me", "me@example.com")),
        to: vec![person("Ann", "ann@example.org")],
        ..message
    }
}

pub const UNREAD: Flags = Flags {
    seen: false,
    flagged: false,
};
pub const READ: Flags = Flags {
    seen: true,
    flagged: false,
};

/// Stores one unread message and returns its thread.
pub fn put(store: &Store, folder: i64, uid: u32, message: ParsedMessage) -> i64 {
    put_flagged(store, folder, uid, UNREAD, message)
}

pub fn put_flagged(
    store: &Store,
    folder: i64,
    uid: u32,
    flags: Flags,
    message: ParsedMessage,
) -> i64 {
    let new = store
        .insert_messages(folder, &[(uid, flags, message)])
        .unwrap();
    store.message(new[0]).unwrap().thread_id
}
