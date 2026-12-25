//! The commands of `src/lib/types.ts`, one module per area. Rejections are the
//! `Display` text of the error, written for the user.

pub mod accounts;
pub mod drafts;
pub mod mail;
pub mod mcp;
pub mod settings;

macro_rules! commands {
    ($($module:ident::{$($name:ident),* $(,)?}),* $(,)?) => {
        #[cfg(test)]
        pub const NAMES: &[&str] = &[$($(stringify!($name)),*),*];

        pub fn handler<R: tauri::Runtime>()
        -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
            tauri::generate_handler![$($($module::$name),*),*]
        }
    };
}

commands! {
    accounts::{list_accounts, detect_settings, add_account, add_account_oauth, update_account, set_account_password, remove_account, sync_now, oauth_clients, set_oauth_client},
    mail::{list_folders, list_threads, get_thread, thread_action, search_contacts, inline_images, open_attachment, save_attachment, stage_attachment},
    drafts::{list_drafts, save_draft, delete_draft, send_draft, cancel_send, list_outbox},
    mcp::{mcp_server, set_mcp_server, mcp_apps, update_mcp_app, disconnect_mcp_app, mcp_requests, answer_mcp_request},
    settings::{app_settings, set_app_settings, finish_quit},
}
