//! What the app shows about the server. Mirrors the MCP part of
//! `src/lib/types.ts`; change both together. All timestamps are Unix seconds.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInfo {
    pub enabled: bool,
    /// Listening right now.
    pub running: bool,
    /// What a client on this computer needs, for example `http://127.0.0.1:47615/mcp`.
    pub url: String,
    pub port: u16,
    /// An https address the user's own tunnel or proxy forwards to this server.
    pub public_url: Option<String>,
    /// Why it is not running, for example a port that is taken.
    pub error: Option<String>,
}

/// Reading comes with the connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPermissions {
    pub allow_changes: bool,
    pub allow_send: bool,
    pub allow_manage: bool,
}

/// An app the user has let in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedApp {
    pub id: String,
    /// Chosen by the app itself. Show it as a claim, not a fact.
    pub name: String,
    /// Where sign-in sends its code: "this computer", a host name, or the scheme
    /// of an app, such as "cursor://".
    pub returns_to: String,
    pub created_at: i64,
    pub last_used: Option<i64>,
    #[serde(flatten)]
    pub permissions: McpPermissions,
}

/// An app waiting for the user to allow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    pub id: String,
    /// Chosen by the app itself. Show it as a claim, not a fact.
    pub name: String,
    pub returns_to: String,
    /// Four digits, also shown on the browser page, so the user can match the two.
    pub code: String,
    pub expires_at: i64,
    /// What the app asked for. The user decides.
    #[serde(flatten)]
    pub permissions: McpPermissions,
}

/// What the tools marked "app" in docs/MCP.md call.
#[async_trait]
pub trait AppHost: Send + Sync {
    /// `kind` is the tool name, `args` its arguments (camelCase). `app` is who
    /// asks, for the question shown.
    async fn run(
        &self,
        app: &ConnectedApp,
        kind: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String>;
    /// A connection request appeared, was answered or expired, or an app changed.
    fn changed(&self);
    /// Bring the window forward to show a new request.
    fn ask(&self, request: &ConnectRequest);
}
