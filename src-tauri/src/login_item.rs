//! Opening the app when the user logs in. The system is the truth: the user
//! can also turn this off in System Settings.

use std::ffi::OsStr;
use std::path::Path;

use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_autostart::AutoLaunchManager;

use crate::APP_NAME;
use crate::state::Reply;

/// Passed by the system at login, so the app knows nobody asked for a window.
pub const ARGUMENT: &str = "--at-login";

/// `identifier` names the entry, so it survives a new visible name.
pub fn plugin<R: Runtime>(identifier: &str) -> TauriPlugin<R> {
    tauri_plugin_autostart::Builder::new()
        .app_name(identifier)
        .arg(ARGUMENT)
        .build()
}

pub fn is_login_launch(arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> bool {
    arguments
        .into_iter()
        .any(|argument| argument.as_ref() == ARGUMENT)
}

/// Blocks. Builds in development neither see nor touch the entry of an
/// installed copy.
pub fn is_on<R: Runtime>(app: &AppHandle<R>) -> Reply<bool> {
    if refusal_here().is_some() {
        return Ok(false);
    }
    let Some(manager) = app.try_state::<AutoLaunchManager>() else {
        return Ok(false);
    };
    let registered = manager.is_enabled().map_err(|e| explain(&e))?;
    Ok(registered && is_effective(app))
}

/// Blocks.
pub fn set<R: Runtime>(app: &AppHandle<R>, on: bool) -> Reply<()> {
    if let Some(reason) = refusal_here() {
        return Err(reason);
    }
    let manager = app
        .try_state::<AutoLaunchManager>()
        .ok_or("Opening at login is not available here.")?;
    if !on {
        return manager.disable().map_err(|e| explain(&e));
    }
    manager.enable().map_err(|e| explain(&e))?;
    if is_effective(app) {
        Ok(())
    } else {
        Err(format!(
            "macOS does not let {APP_NAME} open at login. Allow it in System Settings, General, Login Items."
        ))
    }
}

fn explain(e: &tauri_plugin_autostart::Error) -> String {
    format!("The system did not change what opens at login: {e}")
}

fn refusal_here() -> Option<String> {
    match tauri::utils::platform::current_exe() {
        Ok(exe) => refusal(&exe, cfg!(debug_assertions)),
        Err(_) => Some("Could not find where the app is installed.".into()),
    }
}

/// Why an entry for this program would be broken sooner or later.
fn refusal(exe: &Path, development: bool) -> Option<String> {
    if development {
        return Some("This only works in the installed app, not in a development build.".into());
    }
    if cfg!(target_os = "macos") {
        let path = exe.to_string_lossy();
        if !path.contains(".app/Contents/MacOS/") {
            return Some("This only works in the installed app.".into());
        }
        // Mounted disk images, and the random place macOS runs a freshly
        // downloaded app from.
        if path.starts_with("/Volumes/") || path.contains("/AppTranslocation/") {
            return Some(format!(
                "Move {APP_NAME} to your Applications folder and open it from there first."
            ));
        }
    }
    None
}

/// Whether the entry starts this copy of the app and the user has not turned
/// it off in System Settings.
#[cfg(target_os = "macos")]
fn is_effective<R: Runtime>(app: &AppHandle<R>) -> bool {
    use objc2_foundation::{NSString, NSURL};
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    let (Ok(home), Ok(exe)) = (
        app.path().home_dir(),
        tauri::utils::platform::current_exe().and_then(|exe| exe.canonicalize()),
    ) else {
        return false;
    };
    let name = format!("{}.plist", app.config().identifier);
    let entry = home.join("Library/LaunchAgents").join(name);
    let exe = exe.to_string_lossy();
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    if !std::fs::read_to_string(&entry).is_ok_and(|text| text.contains(&format!(">{exe}<"))) {
        return false;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&entry.to_string_lossy()));
    // SAFETY: a plain query. A new entry may not be known yet, so only a
    // clear no counts.
    let status = unsafe { SMAppService::statusForLegacyURL(&url) };
    status != SMAppServiceStatus::RequiresApproval
}

#[cfg(not(target_os = "macos"))]
fn is_effective<R: Runtime>(_app: &AppHandle<R>) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_argument_counts() {
        assert!(is_login_launch(["/x/opentelex", "--at-login"]));
        assert!(!is_login_launch(["/x/opentelex"]));
        assert!(!is_login_launch([
            "/x/opentelex",
            "--at-login=1",
            "at-login"
        ]));
    }

    #[test]
    fn a_login_item_that_would_break_is_refused() {
        let installed = Path::new("/Applications/Some App.app/Contents/MacOS/opentelex");
        assert_eq!(refusal(installed, false), None);
        assert!(refusal(installed, true).is_some());
        #[cfg(target_os = "macos")]
        for path in [
            "/Volumes/Some App/Some App.app/Contents/MacOS/opentelex",
            "/private/var/folders/x/AppTranslocation/1/d/Some App.app/Contents/MacOS/opentelex",
            "/Users/me/target/release/opentelex",
        ] {
            assert!(refusal(Path::new(path), false).is_some(), "{path}");
        }
    }
}
