//! The Opentelex desktop shell: the window, the commands behind it and what the
//! system sees (menus, notifications, Dock badge). The mail work is in `crates/`.

mod commands;
mod dialog;
mod events;
#[cfg(debug_assertions)]
mod file_secrets;
mod files;
mod host;
mod login_item;
mod menu;
mod quit;
mod staged;
mod state;
#[cfg(test)]
mod tests;
#[cfg(target_os = "macos")]
mod tray;
mod window;

use std::path::Path;
use std::time::Duration;

use opentelex_core::store;
use tauri::{App, AppHandle, Builder, Context, Manager, RunEvent, Runtime, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_window_state::StateFlags;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

use commands::settings;
use state::AppState;

/// The name people see. The only other place is `productName` in
/// tauri.conf.json, and a test keeps the two the same.
pub const APP_NAME: &str = "Opentelex";

/// How long quitting waits for the servers to hang up.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub fn run() {
    start_logging();
    // Before the window plugin looks for its file in there.
    let moved = store::adopt_missovo();
    let database = store::default_path();
    let mut builder = Builder::default();
    // A second copy on the same mailbox only brings the first one forward.
    // With its own data folder it is a separate mailbox and may run beside it.
    if std::env::var_os("OPENTELEX_DATA_DIR").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, arguments, _| {
            if !login_item::is_login_launch(arguments) {
                window::show(app);
            }
        }));
    }
    let window_state = tauri_plugin_window_state::Builder::new()
        .with_filename(database.with_file_name("window.json").to_string_lossy())
        .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
        .build();

    let context = context();
    let app = with_commands(builder)
        .plugin(login_item::plugin(&context.config().identifier))
        .plugin(tauri_plugin_notification::init())
        .plugin(window_state)
        .menu(menu::build)
        .on_menu_event(menu::on_event)
        .on_window_event(|window, event| {
            if let WindowEvent::ThemeChanged(theme) = event {
                window::set_background(window.app_handle(), *theme);
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // On macOS the app keeps running, and syncing, without its
                // window. Elsewhere this quits it, once drafts are saved.
                #[cfg(not(target_os = "macos"))]
                quit::request(window.app_handle());
                #[cfg(target_os = "macos")]
                if window.is_fullscreen().unwrap_or(false) {
                    // Hiding a full screen window leaves a black screen behind.
                    let _ = window.set_fullscreen(false);
                } else {
                    window::hide(window.app_handle());
                }
            }
        })
        .setup(move |app| {
            let started = match moved {
                Ok(moved) => {
                    if moved {
                        tracing::info!("took over the mailbox of Missovo");
                    }
                    start(app, &database)
                }
                Err(e) => Err(e.into()),
            };
            if let Err(e) = started {
                tracing::error!("could not start: {e}");
                explain_and_quit(app.handle(), &e.to_string());
            }
            Ok(())
        })
        .build(context);

    match app {
        Ok(app) => app.run(on_run_event),
        Err(e) => {
            tracing::error!("could not start: {e}");
            std::process::exit(1);
        }
    }
}

/// The commands and the plugins they use, shared with the tests.
fn with_commands<R: Runtime>(builder: Builder<R>) -> Builder<R> {
    builder
        .manage(quit::Quit::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        // Links go through the interface, which checks them; no click handler here.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .invoke_handler(commands::handler())
}

fn context<R: Runtime>() -> Context<R> {
    tauri::generate_context!()
}

fn start(app: &mut App, database: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let secrets = state::secrets();
    // The engine spawns its tasks on the runtime it is started in.
    let (state, events) =
        tauri::async_runtime::block_on(async { AppState::start(app.handle(), database, secrets) })?;
    let settings = tauri::async_runtime::block_on(state.store(|store| settings::load(store)))?;
    let stay_hidden = starts_hidden(login_item::is_login_launch(std::env::args_os()), &settings);
    // Nothing can be undone any more; a minute covers a draft begun right now.
    state.sweep_staged(Duration::ZERO, Duration::from_secs(60));
    app.manage(state);
    window::create(app, settings.theme, stay_hidden)?;
    quit::install(app.handle());
    #[cfg(target_os = "macos")]
    if let Err(e) = tray::create(app.handle()) {
        // The app then stays in the Dock, which still opens the window.
        tracing::warn!("could not add the menu bar icon: {e}");
    }
    #[cfg(target_os = "macos")]
    if stay_hidden {
        // Launching took the focus and a place in the Dock.
        window::hide(app.handle());
    }

    let handle = app.handle().clone();
    app.notification()
        .on_action(move |_| window::show(&handle))?;
    tauri::async_runtime::spawn(events::forward(app.handle().clone(), events));
    let mcp = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        let state = mcp.state::<AppState>();
        if let Err(e) = commands::mcp::start(&state).await {
            tracing::warn!("the MCP server did not start: {e}");
        }
        state.mcp_changed(&mcp);
    });
    tauri::async_runtime::spawn_blocking(files::remove_old_copies);
    tracing::info!("started");
    Ok(())
}

/// A launch by the user always shows the window.
fn starts_hidden(at_login: bool, settings: &settings::AppSettings) -> bool {
    at_login && settings.start_hidden
}

/// Without a mailbox there is no window to show the problem in.
fn explain_and_quit(app: &AppHandle, reason: &str) {
    let handle = app.clone();
    app.dialog()
        .message(reason)
        .title(format!("{APP_NAME} could not open your mailbox"))
        .kind(MessageDialogKind::Error)
        .show(move |_| handle.exit(1));
}

fn on_run_event(app: &AppHandle, event: RunEvent) {
    match event {
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => window::show(app),
        RunEvent::Exit => {
            if let Some(state) = app.try_state::<AppState>() {
                let stopped = tauri::async_runtime::block_on(async {
                    tokio::time::timeout(STOP_TIMEOUT, async {
                        state.mcp.stop().await;
                        state.engine.stop().await;
                    })
                    .await
                });
                if stopped.is_err() {
                    tracing::warn!("sync or the MCP server did not stop in time");
                }
            }
            tracing::info!("stopped");
        }
        _ => {}
    }
}

/// Goes to stderr. Never log addresses, subjects, mail text or secrets.
/// `OPENTELEX_LOG` takes targets, for example `opentelex_sync=debug`.
fn start_logging() {
    let default = || Targets::new().with_target("opentelex", tracing::Level::INFO);
    let filter = std::env::var("OPENTELEX_LOG")
        .ok()
        .and_then(|raw| raw.parse::<Targets>().ok())
        .unwrap_or_else(default);
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(filter)
        .try_init();
}
