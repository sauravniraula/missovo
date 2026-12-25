//! Version 0.1.0 was called Missovo. Its mailbox moves over on the first start,
//! so nothing has to be downloaded again.

use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use super::{default_path, storage};
use crate::{Error, Result};

/// How long to wait for the old app to let go of its mailbox.
const PATIENCE: Duration = Duration::from_secs(3);

/// Call before anything uses the data folder. True if a mailbox was moved. On
/// an error the old one is still there and complete.
pub fn adopt_missovo() -> Result<bool> {
    // A folder chosen for this run has nothing to do with an installed copy.
    if std::env::var_os("OPENTELEX_DATA_DIR").is_some_and(|dir| !dir.is_empty()) {
        return Ok(false);
    }
    let path = default_path();
    let Some(folder) = path.parent() else {
        return Ok(false);
    };
    adopt(&folder.with_file_name("Missovo"), folder)
}

/// Every step can be repeated. Moving the folder is the last one, so a crash
/// before it leaves the rest for the next start.
fn adopt(old: &Path, new: &Path) -> Result<bool> {
    let before = old.join("missovo.db");
    let after = old.join("opentelex.db");
    if new.join("opentelex.db").exists() || !(before.exists() || after.exists()) {
        return Ok(false);
    }
    if before.exists() {
        close(&before)?;
        for name in ["attachments", "senders"] {
            let from = old.join(format!("missovo-{name}"));
            if from.exists() {
                fs::rename(from, old.join(format!("opentelex-{name}"))).map_err(storage)?;
            }
        }
        fs::rename(before, after).map_err(storage)?;
    }
    fs::rename(old, new).map_err(storage)?;
    Ok(true)
}

/// Writes everything into the database file itself, whose side files are tied
/// to its name. SQLite refuses while another program has it open.
fn close(database: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(database, flags)?;
    conn.busy_timeout(PATIENCE)?;
    match conn.query_row("PRAGMA journal_mode = DELETE", [], |r| {
        r.get::<_, String>(0)
    }) {
        Ok(mode) if mode == "delete" => Ok(()),
        _ => Err(Error::Invalid(
            "Missovo is now called Opentelex and still has your mailbox open. Quit Missovo, then open Opentelex again."
                .into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MailAccess;
    use crate::store::Store;

    fn old_mailbox(folder: &Path) {
        let store = Store::open(&folder.join("missovo.db")).unwrap();
        store.set_setting("moved", &true.into()).unwrap();
        fs::write(folder.join("missovo-attachments/file"), "x").unwrap();
        fs::write(folder.join("window.json"), "{}").unwrap();
    }

    fn check(new: &Path) {
        assert!(new.join("opentelex-attachments/file").exists());
        assert!(new.join("window.json").exists());
        let store = Store::open(&new.join("opentelex.db")).unwrap();
        assert_eq!(store.setting("moved").unwrap(), Some(true.into()));
    }

    #[test]
    fn the_old_mailbox_moves_once() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("Missovo"), dir.path().join("Opentelex"));
        assert!(!adopt(&old, &new).unwrap(), "nothing to move");
        old_mailbox(&old);
        assert!(adopt(&old, &new).unwrap());
        assert!(!old.exists());
        check(&new);

        old_mailbox(&old);
        assert!(!adopt(&old, &new).unwrap(), "never replaces a mailbox");
        assert!(old.join("missovo.db").exists());
    }

    #[test]
    fn an_open_mailbox_stays_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("Missovo"), dir.path().join("Opentelex"));
        old_mailbox(&old);
        let running = Store::open(&old.join("missovo.db")).unwrap();
        let refused = adopt(&old, &new).unwrap_err().to_string();
        assert!(refused.contains("Quit Missovo"), "{refused}");
        assert!(old.join("missovo-attachments/file").exists() && !new.exists());
        drop(running);
        assert!(adopt(&old, &new).unwrap());
        check(&new);
    }

    #[test]
    fn an_interrupted_move_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("Missovo"), dir.path().join("Opentelex"));
        old_mailbox(&old);
        close(&old.join("missovo.db")).unwrap();
        fs::rename(
            old.join("missovo-attachments"),
            old.join("opentelex-attachments"),
        )
        .unwrap();
        fs::rename(old.join("missovo.db"), old.join("opentelex.db")).unwrap();
        assert!(adopt(&old, &new).unwrap());
        check(&new);
    }
}
