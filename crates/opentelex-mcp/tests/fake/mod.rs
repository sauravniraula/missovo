//! An in-memory mailbox, for what is awkward to arrange with a real database.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use opentelex_core::models::*;
use opentelex_core::store::{
    BatchApplied, BatchPreview, BatchStatus, BatchUndone, BulkAction, GroupBy, Include,
    MailSummary, ThreadLine,
};
use opentelex_core::{Error, MailAccess, Result};
use opentelex_mcp::Mailbox;
use serde_json::Value;

#[derive(Default)]
pub struct State {
    pub threads: Vec<ThreadDetail>,
    pub drafts: Vec<Draft>,
    pub outbox: Vec<OutboxItem>,
    pub settings: HashMap<String, Value>,
    pub applied: Vec<(Vec<i64>, String)>,
    pub queries: Vec<ThreadQuery>,
    /// Makes `accounts` fail or panic.
    pub broken: Option<&'static str>,
}

#[derive(Default)]
pub struct Fake(pub Mutex<State>);

pub fn person(name: &str, email: &str) -> Address {
    Address {
        name: name.into(),
        email: email.into(),
    }
}

pub fn message(id: i64, thread_id: i64, from: Address, text: &str) -> Message {
    Message {
        id,
        thread_id,
        account_id: 1,
        folder_id: 1,
        message_id: format!("{id}@test"),
        from,
        to: vec![person("Me", "me@home.example")],
        cc: vec![],
        reply_to: vec![],
        subject: "Lunch".into(),
        date: 1_790_000_000 + id,
        text: text.into(),
        html: None,
        remote_images: 0,
        unread: false,
        starred: false,
        outgoing: false,
        unsubscribe: None,
        attachments: vec![],
    }
}

pub fn thread(id: i64, messages: Vec<Message>) -> ThreadDetail {
    let last = messages.last().unwrap();
    ThreadDetail {
        thread: ThreadSummary {
            id,
            account_id: 1,
            subject: last.subject.clone(),
            participants: vec![last.from.clone()],
            snippet: last.text.chars().take(80).collect(),
            date: last.date,
            message_count: messages.len() as i64,
            unread: last.unread,
            starred: false,
            has_attachments: false,
            category: None,
            gist: None,
            snoozed_until: None,
        },
        messages,
        summary: None,
    }
}

fn account(id: i64, email: &str, signature: &str) -> Account {
    let endpoint = Endpoint {
        host: "localhost".into(),
        port: 1,
        security: Security::Tls,
    };
    Account {
        id,
        email: email.into(),
        display_name: "Me".into(),
        color: String::new(),
        signature: signature.into(),
        auth: AuthKind::Password,
        server: ServerSettings {
            provider: "imap".into(),
            username: email.into(),
            imap: endpoint.clone(),
            smtp: endpoint,
            auth: vec![AuthKind::Password],
            hint: None,
            help_url: None,
        },
        status: "idle".into(),
        last_error: None,
        last_sync: None,
    }
}

impl MailAccess for Fake {
    fn accounts(&self) -> Result<Vec<Account>> {
        match self.0.lock().unwrap().broken {
            Some("panic") => {}
            Some(message) => return Err(Error::Storage(message.into())),
            None => {
                return Ok(vec![
                    account(1, "me@home.example", "Me\r\nHome"),
                    account(2, "me@work.example", ""),
                ]);
            }
        }
        panic!("SECRET mail text")
    }
    fn folders(&self) -> Result<Vec<Folder>> {
        Ok(vec![])
    }
    fn threads(&self, query: &ThreadQuery) -> Result<ThreadPage> {
        let mut state = self.0.lock().unwrap();
        state.queries.push(query.clone());
        if query.cursor.as_deref().is_some_and(|c| c != "2") {
            return Err(Error::Invalid(
                "This page is no longer available. Start the search again.".into(),
            ));
        }
        Ok(ThreadPage {
            items: state.threads.iter().map(|t| t.thread.clone()).collect(),
            next_cursor: Some("2".into()),
        })
    }
    fn thread(&self, id: i64) -> Result<ThreadDetail> {
        self.0
            .lock()
            .unwrap()
            .threads
            .iter()
            .find(|t| t.thread.id == id)
            .cloned()
            .ok_or(Error::NotFound("Conversation"))
    }
    fn apply(&self, thread_ids: &[i64], action: &ThreadAction) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .applied
            .push((thread_ids.to_vec(), format!("{action:?}")));
        Ok(())
    }
    fn save_draft(&self, draft: &Draft) -> Result<Draft> {
        let mut state = self.0.lock().unwrap();
        let mut draft = draft.clone();
        draft.id = state.drafts.len() as i64 + 1;
        state.drafts.push(draft.clone());
        Ok(draft)
    }
    fn draft(&self, id: i64) -> Result<Draft> {
        self.0
            .lock()
            .unwrap()
            .drafts
            .iter()
            .find(|d| d.id == id)
            .cloned()
            .ok_or(Error::NotFound("Draft"))
    }
    fn queue_send(&self, draft_id: i64, send_at: i64) -> Result<OutboxItem> {
        let draft = self.draft(draft_id)?;
        let item = OutboxItem {
            id: draft_id,
            draft,
            send_at,
            attempts: 0,
            last_error: None,
        };
        self.0.lock().unwrap().outbox.push(item.clone());
        Ok(item)
    }
    fn set_summary(&self, thread_id: i64, summary: &ThreadSummaryAi) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        let thread = state
            .threads
            .iter_mut()
            .find(|t| t.thread.id == thread_id)
            .unwrap();
        thread.summary = Some(summary.clone());
        Ok(())
    }
    fn set_category(&self, thread_id: i64, category: &str, gist: Option<&str>) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        let thread = state
            .threads
            .iter_mut()
            .find(|t| t.thread.id == thread_id)
            .unwrap();
        thread.thread.category = Some(category.into());
        thread.thread.gist = gist.map(Into::into);
        Ok(())
    }
    fn uncategorised(&self, _: u32) -> Result<Vec<ThreadSummary>> {
        let state = self.0.lock().unwrap();
        Ok(state
            .threads
            .iter()
            .map(|t| t.thread.clone())
            .filter(|t| t.category.is_none())
            .collect())
    }
    fn setting(&self, key: &str) -> Result<Option<Value>> {
        Ok(self.0.lock().unwrap().settings.get(key).cloned())
    }
    fn set_setting(&self, key: &str, value: &Value) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .settings
            .insert(key.into(), value.clone());
        Ok(())
    }
}

impl Mailbox for Fake {
    fn contacts(&self, _: &str, _: u32) -> Result<Vec<Address>> {
        Ok(vec![])
    }
    fn attachment(&self, _: i64) -> Result<(Attachment, PathBuf)> {
        Err(Error::NotFound("Attachment"))
    }
    fn drafts(&self) -> Result<Vec<Draft>> {
        Ok(self.0.lock().unwrap().drafts.clone())
    }
    fn delete_draft(&self, _: i64) -> Result<()> {
        unimplemented!()
    }
    fn outbox(&self) -> Result<Vec<OutboxItem>> {
        Ok(self.0.lock().unwrap().outbox.clone())
    }
    fn cancel_send(&self, _: i64) -> Result<Draft> {
        unimplemented!()
    }
    fn update_account(&self, _: i64, _: &str, _: &str, _: &str) -> Result<Account> {
        unimplemented!()
    }
    fn count_threads(&self, _: &ThreadQuery) -> Result<i64> {
        Ok(self.0.lock().unwrap().threads.len() as i64)
    }
    fn thread_lines(&self, _: &ThreadQuery) -> Result<(Vec<ThreadLine>, Option<String>)> {
        unimplemented!()
    }
    fn summarize(&self, _: &ThreadQuery, _: GroupBy) -> Result<MailSummary> {
        unimplemented!()
    }
    fn preview_batch(
        &self,
        _: &ThreadQuery,
        _: BulkAction,
        _: Include,
        _: i64,
    ) -> Result<BatchPreview> {
        unimplemented!()
    }
    fn apply_batch(&self, _: &str, _: i64) -> Result<BatchApplied> {
        unimplemented!()
    }
    fn undo_batch(&self, _: &str) -> Result<BatchUndone> {
        unimplemented!()
    }
    fn batch_status(&self, _: &str) -> Result<BatchStatus> {
        unimplemented!()
    }
    fn recent_batches(&self, _: u32) -> Result<Vec<BatchStatus>> {
        unimplemented!()
    }
}
