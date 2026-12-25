//! Quitting waits a moment for open editors to store what was typed last.
//!
//! The menu, the window or the system asks, the interface saves and answers with
//! `finish_quit`. A page that does not answer cannot keep the app open.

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
    if !ask(app) {
        exit(app);
    }
}

/// False if there is nothing to wait for.
fn ask<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Next::Ask(asked) = app.state::<Quit>().request(Instant::now()) else {
        return false;
    };
    if let Err(e) = app.emit("app:quit", ()) {
        tracing::warn!("could not ask the page to save: {e}");
        return false;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(ANSWER_WITHIN).await;
        if app.state::<Quit>().unanswered(asked) {
            tracing::warn!("the page did not say that it saved; quitting anyway");
            exit(&app);
        }
    });
    true
}

fn exit<R: Runtime>(app: &AppHandle<R>) {
    if !system::reply(app, true) {
        app.exit(0);
    }
}

pub fn answer<R: Runtime>(app: &AppHandle<R>, saved: bool) {
    tracing::debug!("the page answered, everything saved: {saved}");
    match app.state::<Quit>().answer(saved, Instant::now()) {
        Next::Exit => exit(app),
        _ if !saved => {
            system::reply(app, false);
            // The page says what is wrong, which needs the window.
            window::show(app);
        }
        _ => {}
    }
}

pub use system::install;

/// Quitting from the Dock, and logging out, do not go through the menu. macOS
/// asks the application delegate, and lets it answer later.
#[cfg(target_os = "macos")]
mod system {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use objc2::ffi::class_addMethod;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
    use tauri::{AppHandle, Runtime};

    static ASK: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();
    /// macOS waits for an answer.
    static WAITING: AtomicBool = AtomicBool::new(false);

    /// Tao's delegate has no such method, and Tauri no event for it.
    pub fn install<R: Runtime>(app: &AppHandle<R>) {
        let app = app.clone();
        if ASK.set(Box::new(move || super::ask(&app))).is_err() {
            return;
        }
        let added = AnyClass::get(c"TaoAppDelegateParent").is_some_and(|class| {
            let class = std::ptr::from_ref(class).cast_mut();
            let method: extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> Reply = should_quit;
            // SAFETY: the class is registered. The type string says what the
            // function takes and returns: an NSUInteger, self, _cmd, an object.
            unsafe {
                let method = std::mem::transmute::<
                    extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> Reply,
                    Imp,
                >(method);
                let name = sel!(applicationShouldTerminate:);
                class_addMethod(class, name, method, c"Q@:@".as_ptr()).as_bool()
            }
        });
        if !added {
            tracing::warn!("quitting from the Dock will not wait for drafts");
        }
    }

    extern "C-unwind" fn should_quit(_: &AnyObject, _: Sel, _: &AnyObject) -> Reply {
        // Before asking: the answer comes on another thread.
        WAITING.store(true, Ordering::SeqCst);
        tracing::debug!("macOS asks to quit");
        if ASK.get().is_some_and(|ask| ask()) {
            return Reply::TerminateLater;
        }
        WAITING.store(false, Ordering::SeqCst);
        Reply::TerminateNow
    }

    /// False if macOS did not ask.
    pub fn reply<R: Runtime>(app: &AppHandle<R>, quit: bool) -> bool {
        if !WAITING.swap(false, Ordering::SeqCst) {
            return false;
        }
        app.run_on_main_thread(move || {
            if let Some(main) = MainThreadMarker::new() {
                NSApplication::sharedApplication(main).replyToApplicationShouldTerminate(quit);
            }
        })
        .is_ok()
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use tauri::{AppHandle, Runtime};

    pub fn install<R: Runtime>(_: &AppHandle<R>) {}

    pub fn reply<R: Runtime>(_: &AppHandle<R>, _: bool) -> bool {
        false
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
