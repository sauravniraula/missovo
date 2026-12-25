//! Accounts, settings and folders.

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{FolderState, Store, copies, json, role_from, role_name, threads, to_json};
use crate::models::*;
use crate::{Error, Result};

const COLORS: [&str; 8] = [
    "#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#ec4899", "#14b8a6", "#f97316",
];

/// Rows deleted per transaction when a lot goes, so other writers get a turn.
const CHUNK: i64 = 2000;

fn account_row(row: &Row) -> rusqlite::Result<Account> {
    Ok(Account {
        id: row.get("id")?,
        email: row.get("email")?,
        display_name: row.get("display_name")?,
        color: row.get("color")?,
        signature: row.get("signature")?,
        auth: json(row, "auth")?,
        server: json(row, "server")?,
        status: row.get("status")?,
        last_error: row.get("last_error")?,
        last_sync: row.get("last_sync")?,
    })
}

pub(super) fn account(c: &Connection, id: i64) -> Result<Account> {
    c.prepare_cached("SELECT * FROM accounts WHERE id = ?1")?
        .query_row([id], account_row)
        .optional()?
        .ok_or(Error::NotFound("Account"))
}

/// The inbox leaves out snoozed mail, as its thread list does.
const FOLDER_SQL: &str = "
    SELECT f.id, f.account_id, f.name, f.path, f.role,
           (SELECT count(*) FROM messages m WHERE m.folder_id = f.id AND m.hidden = 0) AS total,
           (SELECT count(*) FROM messages m WHERE m.folder_id = f.id AND m.hidden = 0 AND m.seen = 0) AS unread,
           s.total AS snoozed, s.unread AS snoozed_unread
    FROM folders f
    LEFT JOIN (
        SELECT m.folder_id, count(*) AS total, sum(m.seen = 0) AS unread
        FROM threads t
        CROSS JOIN contents c ON c.thread_id = t.id
        CROSS JOIN messages m ON m.content_id = c.id
        WHERE t.snoozed_until IS NOT NULL AND m.hidden = 0
        GROUP BY m.folder_id
    ) s ON s.folder_id = f.id AND f.role = 'inbox'";

fn folder_row(row: &Row) -> rusqlite::Result<Folder> {
    let snoozed: Option<i64> = row.get("snoozed")?;
    let snoozed_unread: Option<i64> = row.get("snoozed_unread")?;
    Ok(Folder {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        name: row.get("name")?,
        path: row.get("path")?,
        role: role_from(row.get_ref("role")?.as_str()?),
        unread: row.get::<_, i64>("unread")? - snoozed_unread.unwrap_or(0),
        total: row.get::<_, i64>("total")? - snoozed.unwrap_or(0),
    })
}

impl Store {
    pub fn add_account(
        &self,
        email: &str,
        display_name: &str,
        auth: AuthKind,
        server: &ServerSettings,
    ) -> Result<Account> {
        let email = email.trim();
        if !email.contains('@') {
            return Err(Error::Invalid("Enter a full email address".into()));
        }
        self.write(|tx| {
            let taken: bool =
                tx.query_row("SELECT EXISTS (SELECT 1 FROM accounts WHERE email = ?1)", [email], |r| r.get(0))?;
            if taken {
                return Err(Error::Invalid(format!("{email} has already been added")));
            }
            let used: Vec<String> =
                tx.prepare("SELECT color FROM accounts")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let color = COLORS.iter().find(|c| !used.iter().any(|u| u == *c)).unwrap_or(&COLORS[used.len() % COLORS.len()]);
            tx.execute(
                "INSERT INTO accounts (email, display_name, color, auth, server) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![email, display_name.trim(), color, to_json(&auth)?, to_json(server)?],
            )?;
            account(tx, tx.last_insert_rowid())
        })
    }

    pub fn account(&self, id: i64) -> Result<Account> {
        self.read(|c| account(c, id))
    }

    pub(super) fn list_accounts(&self) -> Result<Vec<Account>> {
        self.read(|c| {
            let mut stmt = c.prepare_cached("SELECT * FROM accounts ORDER BY id")?;
            Ok(stmt
                .query_map([], account_row)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn update_account(
        &self,
        id: i64,
        display_name: &str,
        color: &str,
        signature: &str,
    ) -> Result<Account> {
        self.write(|tx| {
            tx.execute(
                "UPDATE accounts SET display_name = ?2, color = ?3, signature = ?4 WHERE id = ?1",
                params![id, display_name.trim(), color, signature],
            )?;
            account(tx, id)
        })
    }

    /// Deletes the account and everything stored for it, including files.
    pub fn remove_account(&self, id: i64) -> Result<()> {
        self.account(id)?;
        // Mail goes in chunks; the account row is last, so an interrupted
        // removal can simply be repeated.
        while self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM contents WHERE id IN (SELECT id FROM contents WHERE account_id = ?1 LIMIT ?2)",
                params![id, CHUNK],
            )?)
        })? > 0
        {}
        self.write(|tx| Ok(tx.execute("DELETE FROM accounts WHERE id = ?1", [id])?))?;
        self.purge()
    }

    /// `status` as in `Account::status`. A successful sync passes `synced_at`.
    pub fn set_status(
        &self,
        id: i64,
        status: &str,
        error: Option<&str>,
        synced_at: Option<i64>,
    ) -> Result<()> {
        if !matches!(status, "idle" | "syncing" | "error" | "auth") {
            return Err(Error::Invalid(format!("Unknown account status {status}")));
        }
        self.write(|tx| {
            // Writing nothing when nothing changed keeps change_counter quiet.
            tx.execute(
                "UPDATE accounts SET status = ?2, last_error = ?3, last_sync = coalesce(?4, last_sync)
                 WHERE id = ?1 AND (status, last_error, last_sync) IS NOT (?2, ?3, coalesce(?4, last_sync))",
                params![id, status, error, synced_at],
            )?;
            account(tx, id).map(drop)
        })
    }

    pub(super) fn load_setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        self.read(|c| {
            let text: Option<String> = c
                .prepare_cached("SELECT value FROM settings WHERE key = ?1")?
                .query_row([key], |r| r.get(0))
                .optional()?;
            Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
        })
    }

    pub(super) fn store_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        let value = to_json(value)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value WHERE value <> excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }

    pub(super) fn list_folders(&self) -> Result<Vec<Folder>> {
        self.read(|c| {
            let sql = format!(
                "{FOLDER_SQL} ORDER BY f.account_id,
                 instr('inbox   drafts  sent    archive spam    trash   other', f.role), f.name COLLATE NOCASE, f.id"
            );
            Ok(c.prepare_cached(&sql)?.query_map([], folder_row)?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn upsert_folder(
        &self,
        account_id: i64,
        path: &str,
        name: &str,
        role: FolderRole,
    ) -> Result<Folder> {
        let find = |c: &Connection| {
            c.prepare_cached(
                "SELECT id, name, role FROM folders WHERE account_id = ?1 AND path = ?2",
            )?
            .query_row(params![account_id, path], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    role_from(r.get_ref(2)?.as_str()?),
                ))
            })
            .optional()
        };
        let old = self.read(|c| Ok(find(c)?))?;
        if let Some((id, _, old_role)) = old
            && old_role != role
            && [old_role, role].contains(&FolderRole::Drafts)
        {
            // Drafts are not kept as mail, nor mail as drafts: read it anew.
            self.write(|tx| super::ops::cancel_moves_to(tx, id))?;
            self.reset_folder(id)?;
        }
        self.write(|tx| {
            account(tx, account_id)?;
            let id = match find(tx)? {
                Some((id, old_name, old_role)) => {
                    if old_name != name || old_role != role {
                        tx.execute(
                            "UPDATE folders SET name = ?2, role = ?3 WHERE id = ?1",
                            params![id, name, role_name(role)],
                        )?;
                    }
                    if old_role != role {
                        threads::refresh(tx, threads::in_folder(tx, id)?)?;
                    }
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO folders (account_id, path, name, role) VALUES (?1, ?2, ?3, ?4)",
                        params![account_id, path, name, role_name(role)],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            Ok(tx.prepare_cached(&format!("{FOLDER_SQL} WHERE f.id = ?1"))?.query_row([id], folder_row)?)
        })
    }

    /// Drops folders whose path is not listed, with their messages.
    pub fn retain_folders(&self, account_id: i64, paths: &[String]) -> Result<()> {
        // Every mailbox has at least INBOX; an empty list is a failed LIST.
        if paths.is_empty() {
            return Err(Error::Invalid("The server listed no folders".into()));
        }
        let gone: Vec<i64> = self.read(|c| {
            let all: Vec<(i64, String)> = c
                .prepare_cached("SELECT id, path FROM folders WHERE account_id = ?1")?
                .query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(all
                .into_iter()
                .filter(|(_, path)| !paths.contains(path))
                .map(|(id, _)| id)
                .collect())
        })?;
        for id in gone {
            self.clear_folder(id)?;
            self.write(|tx| {
                super::ops::cancel_moves_to(tx, id)?;
                copies::forget_uids(tx, id)?;
                Ok(tx.execute("DELETE FROM folders WHERE id = ?1", [id])?)
            })?;
        }
        self.purge()
    }

    pub fn folder_state(&self, folder_id: i64) -> Result<FolderState> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT uid_validity, uid_next, highest_modseq, lowest_uid, backfill_done FROM folders WHERE id = ?1",
            )?
            .query_row([folder_id], |r| {
                Ok(FolderState {
                    uid_validity: r.get(0)?,
                    uid_next: r.get(1)?,
                    highest_modseq: r.get::<_, i64>(2)? as u64,
                    lowest_uid: r.get(3)?,
                    backfill_done: r.get(4)?,
                })
            })
            .optional()?
            .ok_or(Error::NotFound("Folder"))
        })
    }

    pub fn set_folder_state(&self, folder_id: i64, state: &FolderState) -> Result<()> {
        if self.folder_state(folder_id)? != *state {
            self.write(|tx| {
                tx.execute(
                    "UPDATE folders SET uid_validity = ?2, uid_next = ?3, highest_modseq = ?4,
                                        lowest_uid = ?5, backfill_done = ?6 WHERE id = ?1",
                    params![
                        folder_id,
                        state.uid_validity,
                        state.uid_next,
                        state.highest_modseq as i64,
                        state.lowest_uid,
                        state.backfill_done
                    ],
                )?;
                Ok(())
            })?;
        }
        self.drop_lost_moves(folder_id)
    }

    /// Deletes every message the server has in this folder, in chunks.
    pub(super) fn clear_folder(&self, folder_id: i64) -> Result<()> {
        loop {
            let ids: Vec<i64> = self.read(|c| {
                Ok(
                    c.prepare_cached("SELECT id FROM messages WHERE srv_folder_id = ?1 LIMIT ?2")?
                        .query_map([folder_id, CHUNK], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()?,
                )
            })?;
            if ids.is_empty() {
                return Ok(());
            }
            self.write(|tx| threads::delete_messages(tx, &ids))?;
        }
    }
}
