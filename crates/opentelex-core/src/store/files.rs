//! Files on disk: permissions and attachment contents.
//!
//! Attachments are named by the SHA-256 of their content, so nothing a sender
//! controls ends up in a path. They are written and deleted only while holding
//! the database write lock, which keeps two processes from racing on a file.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Transaction, params};

use super::{Store, storage};
use crate::{Error, Result};

/// Creates the directory (0700) and an empty database file (0600).
pub(super) fn prepare(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        create_dir(dir).map_err(storage)?;
        if path == super::default_path() && std::env::var_os("OPENTELEX_DATA_DIR").is_none() {
            restrict(dir, 0o700)?;
        }
    }
    private(OpenOptions::new().write(true).create(true).truncate(false))
        .open(path)
        .map_err(storage)?;
    restrict_database(path)
}

/// SQLite gives the side files the mode of the database; this covers a
/// database that was created with a looser one.
pub(super) fn restrict_database(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        restrict(Path::new(&name), 0o600)?;
    }
    Ok(())
}

pub(super) fn create_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub(super) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(meta) if meta.permissions().mode() & 0o777 != mode => {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(storage)
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(storage(e)),
    }
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

impl Store {
    pub(super) fn blob_path(&self, hash: &str) -> PathBuf {
        self.files.join(&hash[..2]).join(hash)
    }

    /// Call inside a write transaction.
    pub(super) fn write_blob(&self, _tx: &Transaction, hash: &str, data: &[u8]) -> Result<()> {
        let path = self.blob_path(hash);
        // The length check repairs a file cut short by a power failure.
        if fs::metadata(&path).is_ok_and(|m| m.len() == data.len() as u64) {
            return Ok(());
        }
        let dir = path.parent().unwrap_or(&self.files);
        let partial = path.with_extension("part");
        let write = || {
            create_dir(dir)?;
            let mut file: File =
                private(OpenOptions::new().write(true).create(true).truncate(true))
                    .open(&partial)?;
            file.write_all(data)?;
            fs::rename(&partial, &path)
        };
        write().map_err(storage)
    }

    /// Deletes the files queued in `dead_files` that nothing refers to. The
    /// queue is part of the database, so a crash only postpones this.
    pub(super) fn purge(&self) -> Result<()> {
        let any: bool = self.read(|c| {
            Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM dead_files)", [], |r| r.get(0))?)
        })?;
        if !any {
            return Ok(());
        }
        self.write(|tx| {
            let dead: Vec<String> = tx
                .prepare_cached(
                    "SELECT hash FROM dead_files d
                     WHERE NOT EXISTS (SELECT 1 FROM attachments a WHERE a.hash = d.hash)
                       AND NOT EXISTS (SELECT 1 FROM drafts o WHERE o.original = d.hash)",
                )?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for hash in &dead {
                match fs::remove_file(self.blob_path(hash)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(storage(e)),
                    _ => {}
                }
            }
            tx.execute("DELETE FROM dead_files", params![])?;
            Ok(())
        })
    }

    /// The file of a stored attachment, checked to be complete.
    pub(super) fn checked_blob(&self, hash: &str, size: i64) -> Result<PathBuf> {
        let path = self.blob_path(hash);
        match fs::metadata(&path) {
            Ok(meta) if meta.len() == size as u64 => Ok(path),
            _ => Err(Error::Storage(
                "the attachment file is missing or damaged".into(),
            )),
        }
    }
}
