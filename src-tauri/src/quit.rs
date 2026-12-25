//! Quitting waits a moment for open editors to store what was typed last.
//!
//! The menu asks, the interface saves and answers with `finish_quit`. A page
//! that does not answer cannot keep the app open.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::window;

/// The interface has this long to save.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
/// After a draft could not be saved, quitting again within this time gives it up.
const INSIST_WITHIN: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct Quit(Mutex<Stage>);

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Stage {
    #[default]
    Idle,
    /// Asked at this time. With `true`, any answer will do.
    Asked(Instant, bool),
    /// Something was not saved, and the user was told so.
    Unsaved(Instant),
}

#[derive(PartialEq, Debug)]
enum Next {
    Ask(Instant),
    Exit,
    Stay,
}

impl Quit {
    fn request(&self, now: Instant) -> Next {
        let mut stage = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let insists = match *stage {
            // Pressed again while saving: the user does not want to wait.
            Stage::Asked(..) => return Next::Exit,
            Stage::Unsaved(since) => now.duration_since(since) < INSIST_WITHIN,
            Stage::Idle => false,
        };
        *stage = Stage::Asked(now, insists);
        Next::Ask(now)
    }

    fn answer(&self, saved: bool, now: Instant) -> Next {
        let mut stage = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match *stage {
            Stage::Asked(_, insists) if saved || insists => Next::Exit,
            Stage::Asked(..) => {
                *stage = Stage::Unsaved(now);
                Next::Stay
            }
            // Nobody asked to quit.
            _ => Next::Stay,
        }
    }

    /// True if the question of that time still has no answer.
    fn unanswered(&self, asked: Instant) -> bool {
        let stage = self.0.lock().unwrap_or_else(|e| e.into_inner());
        matches!(*stage, Stage::Asked(at, _) if at == asked)
    }
}

pub fn request<R: Runtime>(app: &AppHandle<R>) {
    let asked = match app.state::<Quit>().request(Instant::now()) {
        Next::Ask(asked) => asked,
        _ => return app.exit(0),
    };
    if let Err(e) = app.emit("app:quit", ()) {
        tracing::warn!("could not ask the page to save: {e}");
        return app.exit(0);
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(ANSWER_WITHIN).await;
        if app.state::<Quit>().unanswered(asked) {
            tracing::warn!("the page did not say that it saved; quitting anyway");
            app.exit(0);
        }
    });
}

pub fn answer<R: Runtime>(app: &AppHandle<R>, saved: bool) {
    match app.state::<Quit>().answer(saved, Instant::now()) {
        Next::Exit => app.exit(0),
        // The page says what is wrong, which needs the window.
        _ if !saved => window::show(app),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quits_once_everything_is_saved() {
        let quit = Quit::default();
        let now = Instant::now();
        assert_eq!(quit.answer(true, now), Next::Stay, "nobody asked");
        assert_eq!(quit.request(now), Next::Ask(now));
        assert!(quit.unanswered(now));
        assert_eq!(quit.answer(true, now), Next::Exit);
    }

    #[test]
    fn asking_twice_does_not_wait() {
        let quit = Quit::default();
        let now = Instant::now();
        quit.request(now);
        assert_eq!(quit.request(now), Next::Exit);
    }

    #[test]
    fn an_unsaved_draft_keeps_the_app_open_until_the_user_insists() {
        let quit = Quit::default();
        let now = Instant::now();
        quit.request(now);
        assert_eq!(quit.answer(false, now), Next::Stay);
        assert!(!quit.unanswered(now), "the time limit no longer applies");

        let soon = now + Duration::from_secs(5);
        assert_eq!(quit.request(soon), Next::Ask(soon), "still tries to save");
        assert_eq!(quit.answer(false, soon), Next::Exit);
    }

    #[test]
    fn insisting_does_not_last() {
        let quit = Quit::default();
        let now = Instant::now();
        quit.request(now);
        quit.answer(false, now);
        let later = now + INSIST_WITHIN;
        assert_eq!(quit.request(later), Next::Ask(later));
        assert_eq!(quit.answer(false, later), Next::Stay);
    }
}
