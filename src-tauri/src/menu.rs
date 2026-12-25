//! The native menus. macOS needs the Edit items for copy and paste to work.

use tauri::menu::{AboutMetadata, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::APP_NAME;
use crate::quit;
use crate::state::AppState;
use crate::window;

#[cfg(target_os = "macos")]
const OPEN: &str = "menu:open";
const COMPOSE: &str = "menu:compose";
const SETTINGS: &str = "menu:settings";
const CHECK_MAIL: &str = "menu:check-mail";
const QUIT: &str = "menu:quit";

pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let item =
        |id: &str, text: &str, keys: &str| MenuItem::with_id(app, id, text, true, Some(keys));
    let line = || PredefinedMenuItem::separator(app);
    let settings = item(SETTINGS, "Settings\u{2026}", "CmdOrCtrl+,")?;
    // Not the predefined item: that ends the app before open drafts are stored.
    let quit = item(QUIT, &format!("Quit {APP_NAME}"), "CmdOrCtrl+Q")?;
    let about = AboutMetadata {
        version: Some(app.package_info().version.to_string()),
        ..Default::default()
    };

    let menu = Menu::new(app)?;
    #[cfg(target_os = "macos")]
    menu.append(&Submenu::with_items(
        app,
        APP_NAME,
        true,
        &[
            &PredefinedMenuItem::about(app, None, Some(about))?,
            &line()?,
            &settings,
            &line()?,
            &PredefinedMenuItem::services(app, None)?,
            &line()?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &line()?,
            &quit,
        ],
    )?)?;

    let file = Submenu::with_items(
        app,
        "File",
        true,
        &[
            &item(COMPOSE, "New Message", "CmdOrCtrl+N")?,
            &item(CHECK_MAIL, "Check for New Mail", "CmdOrCtrl+Shift+R")?,
            &line()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    #[cfg(not(target_os = "macos"))]
    {
        file.append(&settings)?;
        file.append(&PredefinedMenuItem::about(app, None, Some(about))?)?;
        file.append(&quit)?;
    }
    menu.append(&file)?;

    menu.append(&Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &line()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?)?;
    menu.append(&Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &PredefinedMenuItem::fullscreen(app, None)?,
        ],
    )?)?;
    Ok(menu)
}

/// The menu of the icon in the menu bar.
#[cfg(target_os = "macos")]
pub fn for_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let line = || PredefinedMenuItem::separator(app);
    Menu::with_items(
        app,
        &[
            &item(OPEN, &format!("Open {APP_NAME}"))?,
            &line()?,
            &item(COMPOSE, "New Message")?,
            &item(CHECK_MAIL, "Check for New Mail")?,
            &line()?,
            &item(SETTINGS, "Settings\u{2026}")?,
            &item(QUIT, &format!("Quit {APP_NAME}"))?,
        ],
    )
}

pub fn on_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    match event.id().as_ref() {
        #[cfg(target_os = "macos")]
        OPEN => window::show(app),
        name @ (COMPOSE | SETTINGS) => {
            window::show(app);
            if let Err(e) = app.emit(name, ()) {
                tracing::warn!("could not send {name}: {e}");
            }
        }
        CHECK_MAIL => {
            if let Some(state) = app.try_state::<AppState>() {
                state.engine.sync_now(None);
            }
        }
        QUIT => quit::request(app),
        _ => {}
    }
}
