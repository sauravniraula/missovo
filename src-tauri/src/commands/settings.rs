use opentelex_core::MailAccess;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Runtime, State};

use crate::state::{AppState, Reply, blocking};
use crate::{login_item, quit, window};

const KEY: &str = "app_settings";
const MAX_UNDO_SECONDS: u32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub theme: Theme,
    pub undo_send_seconds: u32,
    pub load_remote_images: bool,
    pub notifications: bool,
    /// Only counts while notifications are on.
    pub notification_sound: bool,
    /// A copy. The system decides, see `login_item`.
    pub launch_at_login: bool,
    /// Only counts when the system opened the app at login.
    pub start_hidden: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            undo_send_seconds: 10,
            load_remote_images: false,
            notifications: true,
            notification_sound: true,
            launch_at_login: false,
            start_hidden: false,
        }
    }
}

/// Unreadable settings count as unset, so a bad value cannot lock the user out.
pub fn load(store: &dyn MailAccess) -> opentelex_core::Result<AppSettings> {
    let stored = store.setting(KEY)?;
    Ok(stored
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default())
}

fn save(store: &dyn MailAccess, settings: &AppSettings) -> opentelex_core::Result<()> {
    store.set_setting(KEY, &serde_json::to_value(settings)?)
}

/// The settings with what the system really does at login.
#[tauri::command]
pub async fn app_settings<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Reply<AppSettings> {
    let on = blocking(move || login_item::is_on(&app)).await?;
    state
        .store(move |store| {
            let mut settings = load(store)?;
            if settings.launch_at_login != on {
                // Connected apps read the stored copy.
                settings.launch_at_login = on;
                save(store, &settings)?;
            }
            Ok(settings)
        })
        .await
}

#[tauri::command]
pub async fn set_app_settings<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Reply<()> {
    if settings.undo_send_seconds > MAX_UNDO_SECONDS {
        return Err(format!(
            "The undo delay can be at most {MAX_UNDO_SECONDS} seconds."
        ));
    }
    // First, because only this can be refused. Then nothing is stored.
    let (login, wanted) = (app.clone(), settings.launch_at_login);
    blocking(move || {
        if login_item::is_on(&login)? == wanted {
            Ok(())
        } else {
            login_item::set(&login, wanted)
        }
    })
    .await?;
    let theme = settings.theme;
    state.store(move |store| save(store, &settings)).await?;
    window::set_theme(&app, theme);
    Ok(())
}

/// The interface's answer to "app:quit".
#[tauri::command]
pub fn finish_quit<R: Runtime>(app: AppHandle<R>, saved: bool) {
    quit::answer(&app, saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_follows_the_system_unless_chosen() {
        assert_eq!(AppSettings::default().theme, Theme::System);
        let older: AppSettings = serde_json::from_str(r#"{ "undoSendSeconds": 5 }"#).unwrap();
        assert_eq!(older.theme, Theme::System);
        assert!(!older.launch_at_login && !older.start_hidden && older.notifications);
        assert!(older.notification_sound);
        let chosen: AppSettings = serde_json::from_str(r#"{ "theme": "dark" }"#).unwrap();
        assert_eq!(chosen.theme, Theme::Dark);
    }
}
