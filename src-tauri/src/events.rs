//! Turns engine events into window events, notifications and the Dock badge.

use std::time::{Duration, Instant};

use opentelex_core::MailAccess;
use opentelex_core::models::{Address, FolderRole, Message};
use opentelex_core::store::Store;
use opentelex_sync::Event;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::commands::settings;
use crate::staged::GRACE;
use crate::state::AppState;

/// A sync reports many changes in a row; one window event covers a burst.
const SETTLE: Duration = Duration::from_millis(150);
/// Senders named in a summary before "and others".
const NAMED_SENDERS: usize = 3;
/// What the system calls its sound for new mail. Without a name, macOS and
/// Windows show a notification in silence.
const SOUND: &str = if cfg!(target_os = "macos") {
    "NSUserNotificationDefaultSoundName"
} else if cfg!(windows) {
    "Mail"
} else {
    "message-new-email"
};

#[derive(Default)]
struct Batch {
    mail: bool,
    accounts: bool,
    outbox: bool,
    new_messages: Vec<i64>,
}

impl Batch {
    fn add(&mut self, event: Event) {
        match event {
            Event::MailChanged => self.mail = true,
            Event::AccountsChanged => self.accounts = true,
            Event::OutboxChanged => self.outbox = true,
            Event::NewMail { message_ids, .. } => {
                self.mail = true;
                self.new_messages.extend(message_ids);
            }
        }
    }
}

pub async fn forward<R: Runtime>(app: AppHandle<R>, mut events: UnboundedReceiver<Event>) {
    update_badge(&app).await;
    let mut known = account_details(&app).await;
    let mut swept: Option<Instant> = None;
    while let Some(first) = events.recv().await {
        let mut batch = Batch::default();
        batch.add(first);
        tokio::time::sleep(SETTLE).await;
        while let Ok(event) = events.try_recv() {
            batch.add(event);
        }
        // A connected app may have changed an account; the engine only sees that
        // something in the database is different.
        let details = account_details(&app).await;
        batch.accounts |= details != known;
        known = details;
        for (changed, name) in [
            (batch.mail, "mail:changed"),
            (batch.accounts, "accounts:changed"),
            (batch.outbox, "outbox:changed"),
        ] {
            if changed && let Err(e) = app.emit(name, ()) {
                tracing::warn!("could not send {name}: {e}");
            }
        }
        // A message may have gone out, and its draft with it. Sync also removes
        // drafts, but reports so much else that looking now and then will do.
        if batch.outbox || batch.mail && swept.is_none_or(|at| at.elapsed() > GRACE) {
            swept = Some(Instant::now());
            app.state::<AppState>().sweep_staged(GRACE, GRACE);
        }
        if batch.mail || batch.accounts {
            update_badge(&app).await;
        }
        if !batch.new_messages.is_empty() {
            notify(&app, batch.new_messages).await;
        }
    }
}

/// What the user can edit about each account.
async fn account_details<R: Runtime>(app: &AppHandle<R>) -> Vec<(i64, [String; 3])> {
    app.state::<AppState>()
        .store(|store| {
            let accounts = store.accounts()?;
            Ok(accounts
                .into_iter()
                .map(|a| (a.id, [a.display_name, a.color, a.signature]))
                .collect())
        })
        .await
        .unwrap_or_default()
}

async fn notify<R: Runtime>(app: &AppHandle<R>, ids: Vec<i64>) {
    let text = app
        .state::<AppState>()
        .store(move |store| describe(store, &ids))
        .await;
    let (title, body, sound) = match text {
        Ok(Some(shown)) => shown,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("could not prepare a notification: {e}");
            return;
        }
    };
    let mut notification = app.notification().builder().title(title).body(plain(body));
    if sound {
        notification = notification.sound(SOUND);
    }
    if let Err(e) = notification.show() {
        tracing::warn!("could not show a notification: {e}");
    }
}

/// Linux notification servers read the body as markup.
fn plain(body: String) -> String {
    if cfg!(target_os = "linux") {
        body.replace('&', "&amp;").replace('<', "&lt;")
    } else {
        body
    }
}

/// Title, body and whether to play a sound.
fn describe(store: &Store, ids: &[i64]) -> opentelex_core::Result<Option<(String, String, bool)>> {
    let settings = settings::load(store)?;
    if !settings.notifications {
        return Ok(None);
    }
    // Some may be gone already, read or moved on another device.
    let messages: Vec<Message> = ids
        .iter()
        .filter_map(|id| store.message(*id).ok())
        .filter(|message| message.unread)
        .collect();
    Ok(summary(&messages).map(|(title, body)| (title, body, settings.notification_sound)))
}

fn summary(messages: &[Message]) -> Option<(String, String)> {
    if let [message] = messages {
        let subject = message.subject.trim();
        let subject = if subject.is_empty() {
            "(no subject)"
        } else {
            subject
        };
        return Some((name(&message.from).to_owned(), subject.to_owned()));
    }
    let mut senders: Vec<&str> = Vec::new();
    for message in messages {
        let sender = name(&message.from);
        if !senders.contains(&sender) {
            senders.push(sender);
        }
    }
    let others = senders.len().saturating_sub(NAMED_SENDERS);
    senders.truncate(NAMED_SENDERS);
    let mut from = format!("From {}", senders.join(", "));
    match others {
        0 => {}
        1 => from.push_str(" and 1 other"),
        n => from.push_str(&format!(" and {n} others")),
    }
    (!messages.is_empty()).then(|| (format!("{} new messages", messages.len()), from))
}

fn name(address: &Address) -> &str {
    let name = address.name.trim();
    if !name.is_empty() {
        name
    } else if !address.email.is_empty() {
        &address.email
    } else {
        "Unknown sender"
    }
}

async fn update_badge<R: Runtime>(app: &AppHandle<R>) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let unread = app
        .state::<AppState>()
        .store(|store| {
            let folders = store.folders()?;
            Ok(folders
                .iter()
                .filter(|folder| folder.role == FolderRole::Inbox)
                .map(|folder| folder.unread)
                .sum::<i64>())
        })
        .await;
    if let (Ok(unread), Some(window)) = (unread, app.get_webview_window(crate::window::MAIN))
        && let Err(e) = window.set_badge_count((unread > 0).then_some(unread))
    {
        tracing::warn!("could not update the Dock badge: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(name: &str, email: &str, subject: &str) -> Message {
        let json = serde_json::json!({
            "id": 1, "threadId": 1, "accountId": 1, "folderId": 1, "messageId": "m",
            "from": { "name": name, "email": email }, "to": [], "cc": [], "replyTo": [],
            "subject": subject, "date": 0, "text": "", "html": null, "remoteImages": 0,
            "unread": true, "starred": false, "outgoing": false, "unsubscribe": null,
            "attachments": [],
        });
        serde_json::from_value(json).unwrap()
    }

    fn text(messages: &[Message]) -> (String, String) {
        summary(messages).unwrap()
    }

    #[test]
    fn one_message_shows_sender_and_subject() {
        let shown = text(&[message("Ada", "ada@example.com", "Engine notes")]);
        assert_eq!(shown, ("Ada".into(), "Engine notes".into()));
        let shown = text(&[message(" ", "ada@example.com", "")]);
        assert_eq!(shown, ("ada@example.com".into(), "(no subject)".into()));
    }

    #[test]
    fn many_messages_become_one_summary() {
        let many: Vec<_> = ["Ada", "Ada", "Bo", "Cy", "Di", "Ed"]
            .map(|name| message(name, "x@example.com", "s"))
            .into();
        assert_eq!(
            text(&many),
            (
                "6 new messages".into(),
                "From Ada, Bo, Cy and 2 others".into()
            )
        );
        assert_eq!(text(&many[..2]).1, "From Ada");
        assert!(summary(&[]).is_none());
    }

    #[test]
    fn the_sound_follows_its_setting() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("opentelex.db")).unwrap();
        let (_, id) = crate::tests::fill(&store);
        let shown = || describe(&store, &[id]).unwrap().map(|(.., sound)| sound);
        assert_eq!(shown(), Some(true), "on unless turned off");
        for (notifications, sound, expected) in [
            (true, false, Some(false)),
            (true, true, Some(true)),
            (false, true, None),
        ] {
            let value =
                serde_json::json!({ "notifications": notifications, "notificationSound": sound });
            store.set_setting("app_settings", &value).unwrap();
            assert_eq!(shown(), expected);
        }
    }
}
