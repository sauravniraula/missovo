//! Everything the server needs from the mail database.

use std::path::PathBuf;

use opentelex_core::models::*;
use opentelex_core::store::{
    BatchApplied, BatchPreview, BatchStatus, BatchUndone, BulkAction, GroupBy, Include,
    MailSummary, Store, ThreadLine,
};
use opentelex_core::{MailAccess, Result};

/// [`MailAccess`] plus the parts of [`Store`] behind the remaining tools.
pub trait Mailbox: MailAccess {
    /// Contacts matching all words, most relevant first.
    fn contacts(&self, query: &str, limit: u32) -> Result<Vec<Address>>;
    /// Metadata and the file holding the content.
    fn attachment(&self, id: i64) -> Result<(Attachment, PathBuf)>;
    /// Drafts being written, without those in the outbox.
    fn drafts(&self) -> Result<Vec<Draft>>;
    fn delete_draft(&self, id: i64) -> Result<()>;
    fn outbox(&self) -> Result<Vec<OutboxItem>>;
    /// Takes an outbox item back. Returns its draft.
    fn cancel_send(&self, id: i64) -> Result<Draft>;
    fn update_account(&self, id: i64, name: &str, color: &str, signature: &str) -> Result<Account>;

    /// How many conversations match, on all pages together.
    fn count_threads(&self, query: &ThreadQuery) -> Result<i64>;
    /// The page `threads` would give, in few words and of any size.
    fn thread_lines(&self, query: &ThreadQuery) -> Result<(Vec<ThreadLine>, Option<String>)>;
    fn summarize(&self, query: &ThreadQuery, by: GroupBy) -> Result<MailSummary>;
    /// Keeps the list of what it finds for `apply_batch`. Changes no mail.
    fn preview_batch(
        &self,
        query: &ThreadQuery,
        action: BulkAction,
        include: Include,
        now: i64,
    ) -> Result<BatchPreview>;
    fn apply_batch(&self, id: &str, now: i64) -> Result<BatchApplied>;
    fn undo_batch(&self, id: &str) -> Result<BatchUndone>;
    fn batch_status(&self, id: &str) -> Result<BatchStatus>;
    /// Those that were applied, the latest first.
    fn recent_batches(&self, limit: u32) -> Result<Vec<BatchStatus>>;
}

impl Mailbox for Store {
    fn contacts(&self, query: &str, limit: u32) -> Result<Vec<Address>> {
        self.search_contacts(query, limit)
    }
    fn attachment(&self, id: i64) -> Result<(Attachment, PathBuf)> {
        self.attachment(id)
    }
    fn drafts(&self) -> Result<Vec<Draft>> {
        self.drafts()
    }
    fn delete_draft(&self, id: i64) -> Result<()> {
        self.delete_draft(id)
    }
    fn outbox(&self) -> Result<Vec<OutboxItem>> {
        self.outbox()
    }
    fn cancel_send(&self, id: i64) -> Result<Draft> {
        self.cancel_send(id)
    }
    fn update_account(&self, id: i64, name: &str, color: &str, signature: &str) -> Result<Account> {
        self.update_account(id, name, color, signature)
    }
    fn count_threads(&self, query: &ThreadQuery) -> Result<i64> {
        self.count_threads(query)
    }
    fn thread_lines(&self, query: &ThreadQuery) -> Result<(Vec<ThreadLine>, Option<String>)> {
        self.thread_lines(query)
    }
    fn summarize(&self, query: &ThreadQuery, by: GroupBy) -> Result<MailSummary> {
        self.summarize(query, by)
    }
    fn preview_batch(
        &self,
        query: &ThreadQuery,
        action: BulkAction,
        include: Include,
        now: i64,
    ) -> Result<BatchPreview> {
        self.preview_batch(query, action, include, now)
    }
    fn apply_batch(&self, id: &str, now: i64) -> Result<BatchApplied> {
        self.apply_batch(id, now)
    }
    fn undo_batch(&self, id: &str) -> Result<BatchUndone> {
        self.undo_batch(id)
    }
    fn batch_status(&self, id: &str) -> Result<BatchStatus> {
        self.batch_status(id)
    }
    fn recent_batches(&self, limit: u32) -> Result<Vec<BatchStatus>> {
        self.recent_batches(limit)
    }
}
