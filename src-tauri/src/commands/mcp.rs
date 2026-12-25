//! The MCP server and the apps connected to it. Only the user gets here: no
//! tool can reach these commands.

use opentelex_core::MailAccess;
use opentelex_core::store::Store;
use opentelex_mcp::{ConnectRequest, ConnectedApp, McpPermissions, McpServer, McpServerInfo};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::state::{AppState, Reply, blocking};

const KEY: &str = "mcp_server";
/// Connected apps store the address, so this must not change between versions.
const DEFAULT_PORT: u16 = 47615;

/// Off until the user turns it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ServerSetting {
    enabled: bool,
    port: u16,
    public_url: Option<String>,
}

impl Default for ServerSetting {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            public_url: None,
        }
    }
}

fn load(store: &Store) -> opentelex_core::Result<ServerSetting> {
    let stored = store.setting(KEY)?;
    Ok(stored
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default())
}

/// Starts the server at launch if the user has it turned on.
pub async fn start(state: &AppState) -> Reply<McpServerInfo> {
    let setting = state.store(load).await?;
    apply(&state.mcp, setting).await
}

async fn apply(server: &McpServer, setting: ServerSetting) -> Reply<McpServerInfo> {
    server
        .apply(setting.enabled, setting.port, setting.public_url)
        .await
        .map_err(|e| e.to_string())
}

/// Runs a call that reads or writes the store.
async fn call<T, F>(state: &AppState, work: F) -> Reply<T>
where
    T: Send + 'static,
    F: FnOnce(&McpServer) -> opentelex_core::Result<T> + Send + 'static,
{
    let server = state.mcp.clone();
    blocking(move || work(&server)).await
}

#[tauri::command]
pub async fn mcp_server(state: State<'_, AppState>) -> Reply<McpServerInfo> {
    call(&state, |server| server.info()).await
}

/// Saved only once the server has accepted it. A port that is taken is not a
/// refusal: it is in the answer, and the next start tries again.
#[tauri::command]
pub async fn set_mcp_server(
    state: State<'_, AppState>,
    enabled: bool,
    port: u16,
    public_url: Option<String>,
) -> Reply<McpServerInfo> {
    let public_url = public_url
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty());
    let setting = ServerSetting {
        enabled,
        port,
        public_url,
    };
    let info = apply(&state.mcp, setting.clone()).await?;
    state
        .store(move |store| store.set_setting(KEY, &serde_json::to_value(setting)?))
        .await?;
    Ok(info)
}

#[tauri::command]
pub async fn mcp_apps(state: State<'_, AppState>) -> Reply<Vec<ConnectedApp>> {
    call(&state, |server| server.apps()).await
}

#[tauri::command]
pub async fn update_mcp_app(
    state: State<'_, AppState>,
    id: String,
    permissions: McpPermissions,
) -> Reply<ConnectedApp> {
    call(&state, move |server| server.update_app(&id, permissions)).await
}

#[tauri::command]
pub async fn disconnect_mcp_app(state: State<'_, AppState>, id: String) -> Reply<()> {
    call(&state, move |server| server.disconnect(&id)).await
}

#[tauri::command]
pub async fn mcp_requests(state: State<'_, AppState>) -> Reply<Vec<ConnectRequest>> {
    call(&state, |server| Ok(server.requests())).await
}

#[tauri::command]
pub async fn answer_mcp_request(
    state: State<'_, AppState>,
    id: String,
    permissions: Option<McpPermissions>,
) -> Reply<()> {
    call(&state, move |server| server.answer(&id, permissions)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_off_until_turned_on() {
        let setting = ServerSetting::default();
        assert!(!setting.enabled);
        let partial: ServerSetting = serde_json::from_str(r#"{ "port": 5000 }"#).unwrap();
        assert_eq!((partial.enabled, partial.port), (false, 5000));
    }
}
