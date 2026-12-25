//! Copies of files that drafts attach: forwarded attachments, files a
//! connected app attached with the user's consent, and those of drafts written
//! in other mail programs. They live in the data
//! folder for as long as a draft or an unsent message refers to them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use opentelex_core::store::Store;
use opentelex_core::{Error, Result};

use crate::files;

/// Leaves time to undo deleting a draft, and to save one that was just begun.
pub const GRACE: Duration = Duration::from_secs(10 * 60);

/// Returns the path to put into `Draft::attachments`.
pub fn copy(folder: &Path, source: &Path, name: &str) -> Result<String> {
    let copied = || {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;
        files::copy_to_own_folder(source, name, folder, "")
    };
    let path = copied().map_err(|e| Error::Storage(e.to_string()))?;
    path.into_os_string()
        .into_string()
        .map_err(|_| Error::Storage("the data folder has an unusual name".into()))
}

/// Deletes copies older than `age` that nothing refers to.
pub fn sweep(store: &Store, folder: &Path, age: Duration) -> Result<()> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Ok(());
    };
    let entries: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            let modified = entry.metadata().and_then(|meta| meta.modified());
            modified.is_ok_and(|at| at.elapsed().is_ok_and(|passed| passed >= age))
        })
        .map(|entry| entry.path())
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    // Read after the folder: a copy made since is not in the list above.
    let unsent = store.outbox()?.into_iter().map(|item| item.draft);
    let used: Vec<String> = store
        .drafts()?
        .into_iter()
        .chain(unsent)
        .flat_map(|draft| draft.attachments)
        .collect();
    for entry in entries {
        if !used.iter().any(|path| Path::new(path).starts_with(&entry))
            && let Err(e) = fs::remove_dir_all(&entry)
        {
            tracing::warn!("could not delete a staged file: {e}");
        }
    }
    Ok(())
}
