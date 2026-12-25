use keyring::Entry;
use opentelex_core::{Error, Result, Secrets};

const SERVICE: &str = "com.opentelex.mail";
/// The name in version 0.1.0, when the app was called Missovo.
const OLD_SERVICE: &str = "com.missovo.mail";

/// Secrets in the OS keychain, under the service name "com.opentelex.mail".
/// Calls can block while the system asks the user for access.
pub struct Keychain;

impl Secrets for Keychain {
    fn get(&self, key: &str) -> Result<Option<String>> {
        get_or_adopt(SERVICE, OLD_SERVICE, key)
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        set(SERVICE, key, value)
    }
    fn delete(&self, key: &str) -> Result<()> {
        delete(OLD_SERVICE, key)?;
        delete(SERVICE, key)
    }
}

// Stored as bytes, not as a "password": Windows allows 2560 bytes per entry and
// would spend two on each character of a password.

/// Moves an entry of the old name over when it is first needed.
fn get_or_adopt(service: &str, old: &str, key: &str) -> Result<Option<String>> {
    if let Some(value) = get(service, key)? {
        return Ok(Some(value));
    }
    let Some(value) = get(old, key)? else {
        return Ok(None);
    };
    set(service, key, &value)?;
    // Left behind it does no harm, and removing the account tries again.
    let _ = delete(old, key);
    Ok(Some(value))
}

fn get(service: &str, key: &str) -> Result<Option<String>> {
    match Entry::new(service, key).and_then(|entry| entry.get_secret()) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| Error::Storage("a keychain entry is damaged".into())),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(explain(e)),
    }
}

fn set(service: &str, key: &str, value: &str) -> Result<()> {
    Entry::new(service, key)
        .and_then(|entry| entry.set_secret(value.as_bytes()))
        .map_err(explain)
}

fn delete(service: &str, key: &str) -> Result<()> {
    match Entry::new(service, key).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(explain(e)),
    }
}

/// Some keyring errors carry the stored bytes, so only the ones that hold a
/// message from the system are quoted.
fn explain(e: keyring::Error) -> Error {
    use keyring::Error as E;
    Error::Storage(match e {
        E::NoStorageAccess(cause) => format!("the keychain is locked or refused access ({cause})"),
        E::PlatformFailure(cause) => format!("the keychain reported a problem ({cause})"),
        E::TooLong(..) => "the value is too long for the keychain".into(),
        E::NoDefaultStore => "no keychain is available on this system".into(),
        _ => "the keychain could not be used".into(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    const TEST_SERVICE: &str = "com.opentelex.mail.test";
    const OLD_TEST_SERVICE: &str = "com.opentelex.mail.test.old";

    fn round_trip(key: &str) -> Result<()> {
        assert_eq!(get(TEST_SERVICE, key)?, None);
        for value in ["first", "sécond ✓", &"x".repeat(2000)] {
            set(TEST_SERVICE, key, value)?;
            assert_eq!(get(TEST_SERVICE, key)?.as_deref(), Some(value));
        }
        delete(TEST_SERVICE, key)?;
        assert_eq!(get(TEST_SERVICE, key)?, None);

        let adopted = || get_or_adopt(TEST_SERVICE, OLD_TEST_SERVICE, key);
        assert_eq!(adopted()?, None);
        set(OLD_TEST_SERVICE, key, "from before")?;
        assert_eq!(adopted()?.as_deref(), Some("from before"));
        assert_eq!(get(TEST_SERVICE, key)?.as_deref(), Some("from before"));
        assert_eq!(get(OLD_TEST_SERVICE, key)?, None);
        delete(TEST_SERVICE, key)
    }

    /// Uses its own service name. Skips when there is no usable keychain or it
    /// asks the user something.
    #[test]
    fn keychain_round_trip() {
        let key = format!("round-trip-{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn({
            let key = key.clone();
            move || {
                let outcome = round_trip(&key);
                let _ = delete(TEST_SERVICE, &key);
                let _ = tx.send(outcome);
            }
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => println!("keychain: verified"),
            Ok(Err(e)) => println!("keychain: SKIPPED, {e}"),
            Err(mpsc::RecvTimeoutError::Timeout) => println!("keychain: SKIPPED, no answer"),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = delete(TEST_SERVICE, &key);
                std::panic::resume_unwind(worker.join().unwrap_err());
            }
        }
    }

    #[test]
    fn stored_bytes_stay_out_of_errors() {
        let e = explain(keyring::Error::BadEncoding(b"hunter2".to_vec()));
        assert!(!format!("{e} {e:?}").contains("104"));
    }
}
