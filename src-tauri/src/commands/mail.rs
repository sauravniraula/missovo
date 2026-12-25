use std::collections::HashMap;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use opentelex_core::MailAccess;
use opentelex_core::models::{
    Address, Folder, ThreadAction, ThreadDetail, ThreadPage, ThreadQuery,
};
use opentelex_sync::Event;
use tauri::{AppHandle, Runtime, State};
use tauri_plugin_fs::FsExt;
use tauri_plugin_opener::OpenerExt;

use crate::dialog::{self, Question};
use crate::files;
use crate::staged;
use crate::state::{AppState, Reply, blocking};

const MAX_CONTACTS: u32 = 8;
/// Larger inline images stay ordinary attachments.
const MAX_INLINE_BYTES: u64 = 20 * 1024 * 1024;

#[tauri::command]
pub async fn list_folders(state: State<'_, AppState>) -> Reply<Vec<Folder>> {
    state.store(|store| store.folders()).await
}

#[tauri::command]
pub async fn list_threads(state: State<'_, AppState>, query: ThreadQuery) -> Reply<ThreadPage> {
    state.store(move |store| store.threads(&query)).await
}

#[tauri::command]
pub async fn get_thread(state: State<'_, AppState>, id: i64) -> Reply<ThreadDetail> {
    state.store(move |store| store.thread(id)).await
}

#[tauri::command]
pub async fn thread_action(
    state: State<'_, AppState>,
    ids: Vec<i64>,
    action: ThreadAction,
) -> Reply<()> {
    let (threads, wanted) = (ids.clone(), action.clone());
    let missing = state
        .store(move |store| store.missing_folders(&threads, &wanted))
        .await?;
    // Before anything is moved: if this fails, the mail stays where it is.
    for (account, role) in missing {
        let prepared = state.engine.prepare_folder(account, role).await;
        prepared.map_err(|e| e.to_string())?;
    }
    state.store(move |store| store.apply(&ids, &action)).await?;
    state.engine.wake();
    state.changed(Event::MailChanged);
    Ok(())
}

#[tauri::command]
pub async fn search_contacts(state: State<'_, AppState>, query: String) -> Reply<Vec<Address>> {
    state
        .store(move |store| store.search_contacts(&query, MAX_CONTACTS))
        .await
}

#[tauri::command]
pub async fn inline_images(
    state: State<'_, AppState>,
    message_id: i64,
) -> Reply<HashMap<String, String>> {
    state
        .store(move |store| {
            let mut urls = HashMap::new();
            for (content_id, mime_type, path) in store.inline_images(message_id)? {
                if !is_image(&mime_type)
                    || std::fs::metadata(&path).map_or(true, |m| m.len() > MAX_INLINE_BYTES)
                {
                    continue;
                }
                // One unreadable image must not hide the others.
                if let Ok(data) = std::fs::read(&path) {
                    let url = format!("data:{mime_type};base64,{}", STANDARD.encode(data));
                    urls.insert(content_id, url);
                }
            }
            Ok(urls)
        })
        .await
}

/// The type comes from the sender and ends up inside a data: URL.
fn is_image(mime_type: &str) -> bool {
    mime_type.strip_prefix("image/").is_some_and(|subtype| {
        !subtype.is_empty()
            && subtype
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    })
}

/// Opens a private copy with the system's app for it, asking first for
/// anything that is not a plain document, image, sound, video or archive.
#[tauri::command]
pub async fn open_attachment<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    id: i64,
) -> Reply<()> {
    let (attachment, source) = state.store(move |store| store.attachment(id)).await?;
    let name = files::safe_name(&attachment.filename);
    if !files::opens_directly(&name) && !confirm_open(&app, &state, &name).await {
        return Ok(());
    }
    let copy = blocking(move || files::private_copy(&source, &name)).await?;
    app.opener()
        .open_path(copy.to_string_lossy(), None::<&str>)
        .map_err(|_| "No app on this computer can open this file. Save it instead.".to_owned())
}

async fn confirm_open<R: Runtime>(app: &AppHandle<R>, state: &AppState, name: &str) -> bool {
    let question = Question {
        title: "Open this attachment?".into(),
        text: format!(
            "\u{201c}{name}\u{201d} may be able to run code on your computer. \
             Open it only if you trust the sender and expected this file."
        ),
        action: "Open Anyway".into(),
    };
    let turn = state.dialog.clone().lock_owned().await;
    dialog::confirm(app, question, turn, None).await
}

/// Writes only to a path the user picked in a dialog.
#[tauri::command]
pub async fn save_attachment<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    id: i64,
    path: PathBuf,
) -> Reply<()> {
    // The dialog plugin records every path the user picks in this scope.
    if !path.is_absolute() || !app.fs_scope().is_allowed(&path) {
        return Err("Choose where to save the file first.".into());
    }
    let (_, source) = state.store(move |store| store.attachment(id)).await?;
    blocking(move || files::save(&source, &path)).await
}

/// Keeps a copy of a received attachment for a draft that forwards it.
#[tauri::command]
pub async fn stage_attachment(state: State<'_, AppState>, id: i64) -> Reply<String> {
    let folder = state.staged.clone();
    state
        .store(move |store| {
            let (attachment, source) = store.attachment(id)?;
            staged::copy(&folder, &source, &files::safe_name(&attachment.filename))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_image_types_reach_a_data_url() {
        assert!(is_image("image/png"));
        assert!(is_image("image/svg+xml"));
        assert!(!is_image("text/html"));
        assert!(!is_image("image/"));
        assert!(!is_image("image/png;base64,AAAA\" onerror=x"));
    }
}
