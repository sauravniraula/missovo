//! A plain JSON file instead of the keychain. Compiled into debug builds only.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use opentelex_core::{Error, Result, Secrets};

pub struct FileSecrets {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileSecrets {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self) -> Result<BTreeMap<String, String>> {
        match std::fs::read(&self.path) {
            Ok(raw) => Ok(serde_json::from_slice(&raw)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(Error::Storage(e.to_string())),
        }
    }

    fn write(&self, all: &BTreeMap<String, String>) -> Result<()> {
        let folder = self.path.parent().filter(|p| !p.as_os_str().is_empty());
        let save = || -> std::io::Result<()> {
            // Created readable by this user only, then moved into place.
            let mut file = tempfile::NamedTempFile::new_in(folder.unwrap_or(".".as_ref()))?;
            file.write_all(&serde_json::to_vec_pretty(all)?)?;
            file.persist(&self.path)?;
            Ok(())
        };
        save().map_err(|e| Error::Storage(e.to_string()))
    }
}

impl Secrets for FileSecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        let _guard = self.lock();
        Ok(self.read()?.remove(key))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        let _guard = self.lock();
        let mut all = self.read()?;
        all.insert(key.into(), value.into());
        self.write(&all)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let _guard = self.lock();
        let mut all = self.read()?;
        if all.remove(key).is_some() {
            self.write(&all)?;
        }
        Ok(())
    }
}
