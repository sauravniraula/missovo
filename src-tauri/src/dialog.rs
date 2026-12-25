//! Yes-or-no questions the user answers outside the web page, so nothing in
//! the page can answer for them.

use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::{OwnedMutexGuard, oneshot};

use crate::window;

pub struct Question {
    pub title: String,
    pub text: String,
    /// The button that agrees. The other one is Cancel, and the default.
    pub action: String,
}

/// Anything but a click on the action counts as no, and so does no answer
/// within `limit`. `turn` is given back when the dialog is really gone.
pub async fn confirm<R: Runtime>(
    app: &AppHandle<R>,
    question: Question,
    turn: OwnedMutexGuard<()>,
    limit: Option<Duration>,
) -> bool {
    let (answer, answered) = oneshot::channel();
    window::show(app);
    let Some(window) = app.get_webview_window(window::MAIN) else {
        return false;
    };
    native::ask(&window, question, move |agreed| {
        drop(turn);
        let _ = answer.send(agreed);
    });
    let Some(limit) = limit else {
        return answered.await.unwrap_or(false);
    };
    match tokio::time::timeout(limit, answered).await {
        Ok(answer) => answer.unwrap_or(false),
        Err(_) => {
            native::close(app);
            false
        }
    }
}

/// A sheet on the window. The dialog plugin cannot make Cancel the default
/// button or close a dialog again.
#[cfg(target_os = "macos")]
mod native {
    use std::cell::{Cell, RefCell};

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSModalResponse, NSModalResponseAbort,
        NSWindow,
    };
    use objc2_foundation::NSString;
    use tauri::{AppHandle, Runtime, WebviewWindow};

    use super::Question;

    thread_local! {
        /// The question on screen. Only the main thread touches it.
        static OPEN: RefCell<Option<(Retained<NSWindow>, Retained<NSAlert>)>> =
            const { RefCell::new(None) };
    }

    pub fn ask<R: Runtime>(
        window: &WebviewWindow<R>,
        question: Question,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        let parent = window.clone();
        let shown = window.run_on_main_thread(move || {
            let (Some(main_thread), Ok(parent)) = (MainThreadMarker::new(), parent.ns_window())
            else {
                return;
            };
            // SAFETY: Tauri hands out its live NSWindow, and this is the main thread.
            let Some(parent) = (unsafe { Retained::retain(parent.cast::<NSWindow>()) }) else {
                return;
            };
            let alert = NSAlert::new(main_thread);
            alert.setAlertStyle(NSAlertStyle::Warning);
            alert.setMessageText(&NSString::from_str(&question.title));
            alert.setInformativeText(&NSString::from_str(&question.text));
            let cancel = alert.addButtonWithTitle(&NSString::from_str("Cancel"));
            cancel.setKeyEquivalent(&NSString::from_str("\r"));
            let agree = alert.addButtonWithTitle(&NSString::from_str(&question.action));
            agree.setKeyEquivalent(&NSString::new());

            let done = Cell::new(Some(done));
            let handler = RcBlock::new(move |response: NSModalResponse| {
                OPEN.take();
                if let Some(done) = done.take() {
                    done(response == NSAlertSecondButtonReturn);
                }
            });
            OPEN.set(Some((parent.clone(), alert.clone())));
            alert.beginSheetModalForWindow_completionHandler(&parent, Some(&handler));
        });
        if let Err(e) = shown {
            tracing::warn!("could not ask the user: {e}");
        }
    }

    pub fn close<R: Runtime>(app: &AppHandle<R>) {
        let _ = app.run_on_main_thread(|| {
            if let Some((parent, alert)) = OPEN.take() {
                // Runs the handler above, which answers no.
                parent.endSheet_returnCode(&alert.window(), NSModalResponseAbort);
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use tauri::{AppHandle, Runtime, WebviewWindow};
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    use super::Question;

    pub fn ask<R: Runtime>(
        window: &WebviewWindow<R>,
        question: Question,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        window
            .dialog()
            .message(question.text)
            .title(question.title)
            .kind(MessageDialogKind::Warning)
            .parent(window)
            .buttons(MessageDialogButtons::OkCancelCustom(
                question.action,
                "Cancel".into(),
            ))
            .show(done);
    }

    /// Not possible here. The late answer is ignored, and no new question
    /// appears until the user has closed this one.
    pub fn close<R: Runtime>(_app: &AppHandle<R>) {}
}
