//! The one window, and what it may navigate to.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::window::Color;
use tauri::{App, AppHandle, Manager, Runtime, Url, WebviewWindowBuilder};

use crate::APP_NAME;
use crate::commands::settings::Theme;
#[cfg(target_os = "macos")]
use crate::tray;

pub const MAIN: &str = "main";
/// The window appears by then even if the page never finishes loading.
const SHOW_ANYWAY: Duration = Duration::from_secs(3);

/// Created hidden and shown once the page is there, so it never flashes white.
/// With `stay_hidden` it waits until the user or a connected app needs it.
pub fn create<R: Runtime>(app: &App<R>, theme: Theme, stay_hidden: bool) -> tauri::Result<()> {
    let config = app.config();
    let settings = config
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN)
        .ok_or(tauri::Error::WindowNotFound)?;
    // Only `cargo tauri dev` loads the page from the dev server.
    let dev_server = config.build.dev_url.clone().filter(|_| tauri::is_dev());
    let shown = Arc::new(AtomicBool::new(stay_hidden));
    let show_once = {
        let app = app.handle().clone();
        move || {
            if !shown.swap(true, Ordering::Relaxed) {
                show(&app);
            }
        }
    };
    let window = WebviewWindowBuilder::from_config(app, settings)?
        .title(APP_NAME)
        .visible(false)
        .theme(forced(theme))
        .background_color(background(forced(theme).unwrap_or(tauri::Theme::Light)))
        .on_page_load({
            let show_once = show_once.clone();
            move |_, page| {
                if page.event() == PageLoadEvent::Finished {
                    show_once();
                }
            }
        })
        .on_navigation(move |url| {
            let allowed = may_load(url, dev_server.as_ref());
            if !allowed {
                tracing::warn!(scheme = url.scheme(), "refused to leave the app's page");
            }
            allowed
        })
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    // Only an existing window knows which theme the system is using.
    set_background(app.handle(), window.theme()?);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SHOW_ANYWAY).await;
        show_once();
    });
    Ok(())
}

/// None keeps following the system while the app runs.
fn forced(theme: Theme) -> Option<tauri::Theme> {
    match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    }
}

/// The page's own background, `--bg` in src/styles.
fn background(theme: tauri::Theme) -> Color {
    match theme {
        tauri::Theme::Dark => Color(0x0c, 0x0c, 0x0c, 0xff),
        _ => Color(0xff, 0xff, 0xff, 0xff),
    }
}

/// Also called when the system switches between light and dark.
pub fn set_background<R: Runtime>(app: &AppHandle<R>, theme: tauri::Theme) {
    if let Some(window) = app.get_webview_window(MAIN)
        && let Err(e) = window.set_background_color(Some(background(theme)))
    {
        tracing::warn!("could not set the window background: {e}");
    }
}

pub fn set_theme<R: Runtime>(app: &AppHandle<R>, theme: Theme) {
    let Some(window) = app.get_webview_window(MAIN) else {
        return;
    };
    if let Err(e) = window.set_theme(forced(theme)) {
        tracing::warn!("could not set the theme: {e}");
    }
    match forced(theme).map_or_else(|| window.theme(), Ok) {
        Ok(theme) => set_background(app, theme),
        Err(e) => tracing::warn!("could not read the theme: {e}"),
    }
}

/// Called for the page and for the frames in it. Message frames use srcdoc,
/// so a link clicked inside one has nowhere to go.
fn may_load(url: &Url, dev_server: Option<&Url>) -> bool {
    match url.scheme() {
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => {
            (cfg!(windows) && url.host_str() == Some("tauri.localhost") && url.port().is_none())
                || dev_server.is_some_and(|dev| dev.origin() == url.origin())
        }
        _ => false,
    }
}

/// Closes the window while the app keeps running. It leaves the Dock too, as
/// long as the icon in the menu bar is there to open it again.
#[cfg(target_os = "macos")]
pub fn hide<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.hide();
    }
    // Gives the focus back to the previous app.
    let _ = app.hide();
    if app.tray_by_id(tray::ID).is_some()
        && let Err(e) = app.set_activation_policy(tauri::ActivationPolicy::Accessory)
    {
        tracing::warn!("could not leave the Dock: {e}");
    }
}

pub fn show<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(target_os = "macos")]
    {
        // Back in the Dock first: only then can the app have the menu bar.
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
        let _ = app.show();
    }
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_forces_no_theme() {
        assert_eq!(forced(Theme::System), None);
        assert_eq!(forced(Theme::Light), Some(tauri::Theme::Light));
        assert_eq!(forced(Theme::Dark), Some(tauri::Theme::Dark));
    }

    #[test]
    fn only_the_app_itself_loads() {
        let url = |raw: &str| Url::parse(raw).unwrap();
        let dev = url("http://localhost:1420");
        for ok in [
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "about:srcdoc",
            "about:blank",
        ] {
            assert!(may_load(&url(ok), None), "{ok}");
        }
        for bad in [
            "https://example.com/",
            "http://localhost:1420/",
            "http://tauri.localhost.example.com/",
            "tauri://evil/",
            "file:///etc/passwd",
            "data:text/html,x",
            "javascript:alert(1)",
            "ipc://localhost/list_accounts",
        ] {
            assert!(!may_load(&url(bad), None), "{bad}");
        }
        assert!(may_load(&url("http://localhost:1420/x"), Some(&dev)));
        assert!(!may_load(&url("http://localhost:1421/"), Some(&dev)));
    }
}
