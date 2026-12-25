//! Everything the server needs from the mail database.

use std::path::PathBuf;

use opentelex_core::models::*;
use opentelex_core::store::Store;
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
}
