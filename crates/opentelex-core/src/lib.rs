//! Shared types, the storage traits and the SQLite store.

pub mod access;
mod error;
pub mod models;
pub mod store;

pub use access::{MailAccess, Secrets};
pub use error::{Error, Result};

/// What a mail server accepts as proof of identity. No `Debug` on purpose.
#[derive(Clone)]
pub enum Credential {
    Password(String),
    /// OAuth access token, sent with XOAUTH2.
    Bearer(String),
}
