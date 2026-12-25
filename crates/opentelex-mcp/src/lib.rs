//! Opentelex's MCP server: lets other AI apps search, read and, when the user
//! allows it, act on the mailbox. It speaks streamable HTTP on this computer and
//! has its own OAuth sign-in, answered in Opentelex's window. It has no access to
//! mail passwords or tokens, and hands work that needs those to the app.
//! docs/MCP.md is the contract.

mod handler;
mod http;
mod mailbox;
mod oauth;
mod prompts;
mod redirect;
mod render;
mod server;
mod tools;
mod types;

pub use mailbox::Mailbox;
pub use server::McpServer;
pub use types::*;
