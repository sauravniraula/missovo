//! Reading and writing RFC 5322 / MIME messages, and making HTML mail safe.

use opentelex_core::Result;
use opentelex_core::models::{Account, Draft, Message};
use opentelex_core::store::{ParsedDraft, ParsedMessage};

mod build;
mod css;
mod draft;
mod headers;
mod html;
mod media;
mod mime;
mod text;
mod visible;

/// Never fails: whatever cannot be decoded is shown as best it can be.
pub fn parse(raw: &[u8]) -> ParsedMessage {
    // The parser is tested not to panic, but it runs third-party decoders on
    // hostile input and one bad message must not stop a sync.
    std::panic::catch_unwind(|| mime::parse(raw)).unwrap_or_else(|_| mime::fallback(raw))
}

/// Tells the copies of one draft from those of others. Means nothing outside
/// the Drafts folder, and never leaves with mail that is sent.
pub const DRAFT_HEADER: &str = "X-Opentelex-Draft";

/// A message from the Drafts folder. Never fails, like `parse`.
pub fn parse_draft(raw: &[u8]) -> ParsedDraft {
    let message = parse(raw);
    let head = std::panic::catch_unwind(|| draft::head(raw)).unwrap_or_default();
    ParsedDraft {
        formatted: message.html.as_deref().is_some_and(draft::is_formatted),
        message,
        bcc: head.bcc,
        key: head.key,
    }
}

/// Message-ID and key from the header of a draft, as far as it has them.
pub fn draft_ids(header: &[u8]) -> (Option<String>, Option<String>) {
    let head = std::panic::catch_unwind(|| draft::head(header)).unwrap_or_default();
    (head.message_id, head.key)
}

pub struct Outgoing {
    /// CRLF line endings, without a Bcc header.
    pub raw: Vec<u8>,
    /// Without angle brackets.
    pub message_id: String,
    pub sender: String,
    /// Every To, Cc and Bcc address, once each.
    pub recipients: Vec<String>,
}

/// Reads the attachment files. `parent` is the message being answered and
/// `references` its reference chain, oldest first. Without the parent the last
/// reference is the one that is answered. The signature is already part of the
/// draft body.
pub fn build(
    draft: &Draft,
    account: &Account,
    parent: Option<&Message>,
    references: &[String],
) -> Result<Outgoing> {
    build::build(draft, account, parent, references)
}

/// The same for a draft that keeps the formatting it was written with:
/// `original` is the message as it was downloaded.
pub fn build_formatted(
    draft: &Draft,
    account: &Account,
    parent: Option<&Message>,
    references: &[String],
    original: &[u8],
) -> Result<Outgoing> {
    build::build_formatted(draft, account, parent, references, original)
}

/// The copy for the Drafts folder, with Bcc and `key`. Recipients may be
/// missing or unfinished. With `original` only its headers are replaced.
/// Returns the message and its Message-ID.
pub fn build_draft(
    draft: &Draft,
    account: &Account,
    key: &str,
    references: &[String],
    original: Option<&[u8]>,
) -> Result<(Vec<u8>, String)> {
    build::build_draft(draft, account, key, references, original)
}
