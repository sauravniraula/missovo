mod docker;
mod drafts;
mod engine;
mod fake;
mod protocol;

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelex_core::models::*;
use opentelex_core::store::Store;
use opentelex_core::{Credential, Error, MailAccess, Result};

use crate::Event;
use crate::engine::Inner;
use crate::session::{Credentials, Timing};

/// Hands out the queued credentials, repeating the last one.
#[derive(Default)]
pub struct Creds {
    pub list: Mutex<HashMap<i64, VecDeque<Credential>>>,
    pub invalidated: Mutex<Vec<i64>>,
}

impl Credentials for Creds {
    fn credential<'a>(
        &'a self,
        account: &'a Account,
    ) -> Pin<Box<dyn Future<Output = Result<Credential>> + Send + 'a>> {
        Box::pin(async {
            let list = self.list.lock().unwrap();
            let list = list
                .get(&account.id)
                .ok_or_else(|| Error::Auth("no password".into()))?;
            Ok(list[0].clone())
        })
    }
    fn invalidate(&self, account_id: i64) {
        self.invalidated.lock().unwrap().push(account_id);
        let mut list = self.list.lock().unwrap();
        let list = list.get_mut(&account_id).unwrap();
        if list.len() > 1 {
            list.pop_front();
        }
    }
}

pub fn settings(imap: u16, smtp: u16) -> ServerSettings {
    let endpoint = |port| Endpoint {
        host: "127.0.0.1".into(),
        port,
        security: Security::None,
    };
    ServerSettings {
        provider: "imap".into(),
        username: "me@example.org".into(),
        imap: endpoint(imap),
        smtp: endpoint(smtp),
        auth: vec![AuthKind::Password],
        hint: None,
        help_url: None,
    }
}

pub fn fast() -> Timing {
    let ms = Duration::from_millis;
    Timing {
        silence: Duration::from_secs(5),
        inbox: ms(150),
        others: ms(250),
        relist: Duration::from_secs(600),
        full_scan: Duration::from_secs(600),
        idle: Duration::from_secs(600),
        pause: ms(5),
        tick: ms(30),
        retry: (ms(50), ms(300)),
    }
}

pub struct Rig {
    pub store: Arc<Store>,
    pub creds: Arc<Creds>,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub engine: Option<Inner>,
    pub timing: Timing,
    pub dir: tempfile::TempDir,
}

impl Rig {
    pub fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("opentelex.db")).unwrap());
        Rig {
            store,
            creds: Arc::default(),
            events: Arc::default(),
            engine: None,
            timing: fast(),
            dir,
        }
    }
    pub fn account(&self, email: &str, server: &ServerSettings, credentials: &[Credential]) -> i64 {
        let id = self
            .store
            .add_account(email, "Me", AuthKind::Password, server)
            .unwrap()
            .id;
        self.creds
            .list
            .lock()
            .unwrap()
            .insert(id, credentials.iter().cloned().collect());
        id
    }
    pub fn start(&mut self) {
        let events = self.events.clone();
        self.engine = Some(Inner::start(
            self.store.clone(),
            self.creds.clone(),
            Arc::new(move |e| events.lock().unwrap().push(e)),
            self.timing.clone(),
        ));
    }
    pub fn engine(&self) -> &Inner {
        self.engine.as_ref().unwrap()
    }
    pub async fn stop(&mut self) {
        self.engine.take().unwrap().stop().await;
    }

    pub fn folder(&self, account: i64, path: &str) -> Option<Folder> {
        self.store
            .folders()
            .unwrap()
            .into_iter()
            .find(|f| f.account_id == account && f.path == path)
    }
    pub fn threads(&self, account: i64, path: &str) -> Vec<ThreadSummary> {
        let Some(folder) = self.folder(account, path) else {
            return vec![];
        };
        let mut all = Vec::new();
        let mut query = ThreadQuery {
            folder_id: Some(folder.id),
            limit: 200,
            ..Default::default()
        };
        loop {
            let page = self.store.threads(&query).unwrap();
            all.extend(page.items);
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                return all;
            }
        }
    }
    pub fn subjects(&self, account: i64, path: &str) -> Vec<String> {
        let mut subjects: Vec<_> = self
            .threads(account, path)
            .into_iter()
            .map(|t| t.subject)
            .collect();
        subjects.sort();
        subjects
    }
    pub fn thread(&self, account: i64, path: &str, subject: &str) -> ThreadSummary {
        self.threads(account, path)
            .into_iter()
            .find(|t| t.subject == subject)
            .expect(subject)
    }
    pub fn status(&self, account: i64) -> (String, Option<String>) {
        let account = self.store.account(account).unwrap();
        (account.status, account.last_error)
    }
    pub fn announced(&self) -> Vec<i64> {
        let events = self.events.lock().unwrap();
        let ids = events.iter().filter_map(|e| match e {
            Event::NewMail { message_ids, .. } => Some(message_ids.clone()),
            _ => None,
        });
        ids.flatten().collect()
    }
    /// Every folder was looked at and all old mail is here.
    pub fn complete(&self, account: i64) -> bool {
        let folders: Vec<_> = self
            .store
            .folders()
            .unwrap()
            .into_iter()
            .filter(|f| f.account_id == account)
            .collect();
        !folders.is_empty()
            && folders
                .iter()
                .all(|f| self.store.folder_state(f.id).unwrap().backfill_done)
            && self.status(account).0 == "idle"
    }
    pub fn send(&self, account: i64, subject: &str, in_reply_to: Option<i64>) {
        let to = vec![Address {
            name: String::new(),
            email: "you@example.org".into(),
        }];
        let draft = Draft {
            account_id: account,
            to,
            subject: subject.into(),
            body: "Hello".into(),
            in_reply_to,
            ..Default::default()
        };
        let draft = self.store.save_draft(&draft).unwrap();
        self.store
            .queue_send(draft.id, crate::session::unix_now())
            .unwrap();
    }
}

pub async fn wait(what: &str, limit: u64, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(limit),
            "waited in vain: {what}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

pub async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}
