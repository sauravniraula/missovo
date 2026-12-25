//! Address book built from the mail itself.

use rusqlite::{Transaction, params};

use super::{ParsedMessage, Store};
use crate::Result;
use crate::models::Address;

/// Called once per message: people the user wrote to, or else the sender.
pub(super) fn learn(
    tx: &Transaction,
    account_id: i64,
    own_email: &str,
    message: &ParsedMessage,
    outgoing: bool,
) -> Result<()> {
    let people: Vec<&Address> = if outgoing {
        message.to.iter().chain(&message.cc).collect()
    } else {
        message.from.iter().collect()
    };
    let mut done: Vec<String> = Vec::new();
    for person in people {
        let email = person.email.trim();
        let key = email.to_lowercase();
        if !key.contains('@') || key == own_email.to_lowercase() || done.contains(&key) {
            continue;
        }
        let name = if person.name.trim().eq_ignore_ascii_case(email) {
            ""
        } else {
            person.name.trim()
        };
        // The most recent name wins; an empty one never replaces a real one.
        tx.prepare_cached(
            "INSERT INTO contacts (account_id, email, name, written, last, haystack) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT DO UPDATE SET
                 written = written + excluded.written,
                 last = max(last, excluded.last),
                 name = CASE WHEN excluded.name <> '' AND (name = '' OR excluded.last >= last)
                             THEN excluded.name ELSE name END,
                 haystack = CASE WHEN excluded.name <> '' AND (name = '' OR excluded.last >= last)
                                 THEN excluded.haystack ELSE haystack END",
        )?
        .execute(params![account_id, key, name, outgoing, message.date.min(super::now()), format!("{} {key}", name.to_lowercase())])?;
        done.push(key);
    }
    Ok(())
}

impl Store {
    /// The people the user writes to most come first, then the most recent.
    pub fn search_contacts(&self, query: &str, limit: u32) -> Result<Vec<Address>> {
        let words: Vec<String> = query
            .split_whitespace()
            .take(8)
            .map(str::to_lowercase)
            .collect();
        let filter: String = (1..=words.len())
            .map(|i| format!(" AND instr(haystack, ?{i}) > 0"))
            .collect();
        // One person can be known to several accounts.
        let sql = format!(
            "SELECT coalesce((SELECT name FROM contacts n
                              WHERE n.account_id IN (SELECT id FROM accounts) AND n.email = p.email AND n.name <> ''
                              ORDER BY n.last DESC LIMIT 1), ''), email
             FROM (SELECT email, sum(written) AS written, max(last) AS last FROM contacts WHERE 1{filter}
                   GROUP BY email ORDER BY written DESC, last DESC, email LIMIT {limit}) p
             ORDER BY written DESC, last DESC, email"
        );
        self.read(|c| {
            Ok(c.prepare(&sql)?
                .query_map(rusqlite::params_from_iter(&words), |r| {
                    Ok(Address {
                        name: r.get(0)?,
                        email: r.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
        })
    }
}
