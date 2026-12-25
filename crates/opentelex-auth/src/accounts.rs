//! Each account's tokens: what is in memory, what is on disk, and the one
//! refresh that may be running.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use opentelex_core::Error;
use tokio::sync::watch;

use crate::oauth::now;

/// Refresh this long before the token runs out.
const EARLY: i64 = 5 * 60;

#[derive(Clone)]
pub struct Access {
    pub token: String,
    refresh_at: i64,
    expires_at: i64,
}

impl Access {
    pub fn new(token: String, expires_at: i64) -> Access {
        let lifetime = (expires_at - now()).max(0);
        Access {
            token,
            refresh_at: expires_at - EARLY.min(lifetime / 2),
            expires_at,
        }
    }
    pub fn is_fresh(&self) -> bool {
        now() < self.refresh_at
    }
    #[cfg(test)]
    pub fn expire_early(&mut self) {
        self.refresh_at = now();
    }
    /// Past the point where we would like a new one, but it still works.
    pub fn is_usable(&self) -> bool {
        now() < self.expires_at - 30
    }
}

/// What everyone waiting on a refresh is told.
#[derive(Clone)]
pub enum Outcome {
    Token(String),
    /// The account signed in again or was removed meanwhile. Look again.
    Superseded,
    Failed(Arc<Error>),
}

pub type Flight = watch::Receiver<Option<Outcome>>;

#[derive(Default)]
pub struct Slot {
    /// Held while the keychain entry changes, always taken before `state`.
    disk: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
pub struct State {
    /// Goes up when the sign-in is replaced, so that a refresh which started
    /// before cannot write its result over the new one.
    pub epoch: u64,
    pub access: Option<Access>,
    pub flight: Option<Flight>,
    /// A rotated refresh token the keychain would not take. The old one may no
    /// longer work, so this one has to be used until it can be saved.
    pub unsaved: Option<String>,
}

impl Slot {
    pub fn disk(&self) -> MutexGuard<'_, ()> {
        lock(&self.disk)
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Forgets everything in memory. Call with `disk` held.
    pub fn reset(&self, access: Option<Access>) {
        let mut state = self.state();
        *state = State {
            epoch: state.epoch + 1,
            access,
            ..State::default()
        };
    }
}

#[derive(Default)]
pub struct Slots(Mutex<HashMap<i64, Arc<Slot>>>);

impl Slots {
    pub fn get(&self, account_id: i64) -> Arc<Slot> {
        lock(&self.0).entry(account_id).or_default().clone()
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `Error` is not `Clone`, but every waiting caller needs its own.
pub fn copy(e: &Error) -> Error {
    match e {
        Error::NotFound(m) => Error::NotFound(m),
        Error::Auth(m) => Error::Auth(m.clone()),
        Error::Network(m) => Error::Network(m.clone()),
        Error::Invalid(m) => Error::Invalid(m.clone()),
        Error::Server(m) => Error::Server(m.clone()),
        Error::Storage(m) => Error::Storage(m.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_replaced_five_minutes_early() {
        let access = |lifetime| Access::new("t".into(), now() + lifetime);
        let hour = access(3600);
        assert_eq!(hour.refresh_at, hour.expires_at - 300);
        assert!(access(310).is_fresh());
        // Short-lived tokens are still used for half their life.
        assert!(access(60).is_fresh());
        assert!(!access(0).is_fresh() && !access(-5).is_fresh());
        assert!(!access(20).is_usable());
    }
}
