//! What search_mail, summarize_mail and preview_bulk_update have in common: the
//! arguments that say which conversations are meant.

use opentelex_core::models::*;
use opentelex_core::store::check_search;
use serde::Deserialize;
use serde_json::json;

use super::*;

const MAX_SENDERS: usize = 200;

const QUERY: &str = "Words and filters, separated by spaces; all have to match. \
    Matched against one message at a time: words, from:, to:, subject:, has:attachment, before:YYYY-MM-DD (earlier than \
    that day) and after:YYYY-MM-DD (that day or later). So before: also finds a conversation that went on after that \
    day. Matched against the whole conversation: latest_before: and latest_after: (the date of its latest message, which \
    is what cleaning up needs), is:unread, is:read, is:starred and is:bulk (all mail received in it has mailing-list \
    headers, as newsletters, notifications and offers do). A minus excludes every conversation with a message that \
    matches: -from:github.com -subject:invoice -has:attachment. Commas or OR mean any of several people: \
    from:a.example,b.example or from:ann OR from:bob. from: looks for the start of words in names and addresses; for \
    exact addresses use senders. Quotes keep a phrase together. \
    Example: is:bulk latest_before:2026-01-31 -from:bank.example -subject:receipt";

/// `own` are the properties of the tool itself.
pub fn schema(view: &str, own: Value) -> Value {
    let mut all = json!({
        "query": { "type": "string", "description": QUERY },
        "senders": {
            "type": "array", "items": { "type": "string" }, "maxItems": MAX_SENDERS,
            "description": "Only conversations whose latest received message is from one of these: whole addresses or \
                domains, as summarize_mail gives them. A domain does not include its subdomains."
        },
        "view": {
            "type": "string",
            "enum": ["inbox", "starred", "snoozed", "sent", "archive", "spam", "trash", "all"],
            "description": format!("Where to look. all is everything except spam and trash. Defaults to {view}.")
        },
        "account": account_schema("Only this account. All accounts if left out."),
        "folder_id": { "type": "integer", "description": "Look in this folder, from list_folders, instead of a view" },
        "category": { "type": "string", "enum": CATEGORIES, "description": "Only conversations in this category" },
        "unread_only": { "type": "boolean", "default": false },
    });
    if let (Value::Object(all), Value::Object(own)) = (&mut all, own) {
        all.extend(own);
    }
    all
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filters {
    query: Option<String>,
    senders: Option<Vec<String>>,
    view: Option<View>,
    account: Option<AccountRef>,
    folder_id: Option<i64>,
    category: Option<String>,
    unread_only: Option<bool>,
}

const NAMES: [&str; 7] = [
    "query",
    "senders",
    "view",
    "account",
    "folder_id",
    "category",
    "unread_only",
];

impl Filters {
    /// Takes the filters out of the arguments, which leaves those of the tool.
    pub fn take(args: &mut JsonObject) -> Result<Self, String> {
        parse(NAMES.iter().filter_map(|n| args.remove_entry(*n)).collect())
    }

    /// For looking around. Accepts any text, and says what looks like a mistake.
    pub fn search(self, mail: &dyn Mailbox) -> Result<(ThreadQuery, Option<String>), String> {
        let view = match &self.query {
            Some(q) if !q.trim().is_empty() => View::All,
            _ if self.senders.as_ref().is_some_and(|s| !s.is_empty()) => View::All,
            _ => View::Inbox,
        };
        let query = self.query(mail, view)?;
        let doubt = check_search(query.search.as_deref().unwrap_or_default());
        Ok((query, doubt.err().map(failed)))
    }

    /// For numbers that a change will rest on: the inbox unless told
    /// otherwise, and no filter that is only text by mistake.
    pub fn exact(self, mail: &dyn Mailbox) -> Result<ThreadQuery, String> {
        let query = self.query(mail, View::Inbox)?;
        check_search(query.search.as_deref().unwrap_or_default())
            .map_err(|e| format!("The query is not clear. {}.", failed(e)))?;
        Ok(query)
    }

    fn query(self, mail: &dyn Mailbox, view: View) -> Result<ThreadQuery, String> {
        if let Some(category) = &self.category {
            check_category(category)?;
        }
        let senders = self.senders.unwrap_or_default();
        in_range("The number of senders", senders.len(), 0, MAX_SENDERS)?;
        if senders.iter().any(|s| s.trim().is_empty()) {
            return Err("One of the senders is empty".into());
        }
        if let Some(id) = self.folder_id
            && !mail.folders().map_err(failed)?.iter().any(|f| f.id == id)
        {
            return Err(format!(
                "There is no folder with id {id}. Use list_folders to find it."
            ));
        }
        Ok(ThreadQuery {
            view: self.view.unwrap_or(view),
            account_id: self
                .account
                .map(|a| find_account(mail, &a))
                .transpose()?
                .map(|a| a.id),
            folder_id: self.folder_id,
            category: self.category,
            unread_only: self.unread_only.unwrap_or(false),
            senders,
            search: self.query.filter(|q| !q.trim().is_empty()),
            ..ThreadQuery::default()
        })
    }
}

/// Where a query looks, to say so next to its numbers.
pub fn place(mail: &dyn Mailbox, query: &ThreadQuery) -> Result<String, String> {
    let place = match query.folder_id {
        Some(id) => format!("folder {id}"),
        None => match query.view {
            View::Inbox => "the inbox".into(),
            View::Starred => "starred mail".into(),
            View::Snoozed => "snoozed mail".into(),
            View::Sent => "sent mail".into(),
            View::Archive => "the archive".into(),
            View::Spam => "spam".into(),
            View::Trash => "the trash".into(),
            View::All => "all mail except spam and trash".into(),
        },
    };
    let account = match query.account_id {
        Some(id) => account_emails(mail)?.remove(&id).unwrap_or_default(),
        None => "all accounts".into(),
    };
    Ok(format!("{place} of {account}"))
}
