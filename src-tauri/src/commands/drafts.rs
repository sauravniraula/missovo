use std::time::{SystemTime, UNIX_EPOCH};

use opentelex_core::MailAccess;
use opentelex_core::models::{Draft, OutboxItem};
use opentelex_sync::Event;
use tauri::State;

use super::settings;
use crate::staged::GRACE;
use crate::state::{AppState, Reply};

#[tauri::command]
pub async fn list_drafts(state: State<'_, AppState>) -> Reply<Vec<Draft>> {
    state.store(|store| store.drafts()).await
}

#[tauri::command]
pub async fn save_draft(state: State<'_, AppState>, draft: Draft) -> Reply<Draft> {
    state.store(move |store| store.save_draft(&draft)).await
}

#[tauri::command]
pub async fn delete_draft(state: State<'_, AppState>, id: i64) -> Reply<()> {
    state.store(move |store| store.delete_draft(id)).await?;
    state.sweep_staged(GRACE, GRACE);
    Ok(())
}

/// Without a time, the mail waits for the undo delay from the settings.
#[tauri::command]
pub async fn send_draft(
    state: State<'_, AppState>,
    id: i64,
    send_at: Option<i64>,
) -> Reply<OutboxItem> {
    let item = state
        .store(move |store| {
            let send_at = match send_at {
                Some(at) => at,
                None => now() + i64::from(settings::load(store)?.undo_send_seconds),
            };
            store.queue_send(id, send_at)
        })
        .await?;
    state.engine.wake();
    state.changed(Event::OutboxChanged);
    Ok(item)
}

#[tauri::command]
pub async fn cancel_send(state: State<'_, AppState>, id: i64) -> Reply<Draft> {
    let draft = state.store(move |store| store.cancel_send(id)).await?;
    state.changed(Event::OutboxChanged);
    Ok(draft)
}

#[tauri::command]
pub async fn list_outbox(state: State<'_, AppState>) -> Reply<Vec<OutboxItem>> {
    state.store(|store| store.outbox()).await
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}
