# MCP

Opentelex's MCP server speaks streamable HTTP and uses OAuth. There is no stdio server and no
separate program: `crates/opentelex-mcp` is a library that the app runs while it is open.

## Address

`http://127.0.0.1:47615/mcp`. The port is a setting. When it is taken, say so rather than
picking another one, since clients store the address. Off until the user turns it on in
Settings, MCP. It binds to 127.0.0.1 only.

Apps that run in a cloud (claude.ai, ChatGPT) cannot reach this computer. For those the user
can run a tunnel of their own and enter its https address as `publicUrl`. Metadata, issuer
and audience then use that address for requests that arrive through it.

## Sign-in

OAuth 2.1 as in the MCP authorization spec (check the current revision):

- `401` with `WWW-Authenticate: Bearer resource_metadata="..."` for a missing, unknown or
  expired token; `403` with `insufficient_scope` where a permission is missing for the whole request.
- `/.well-known/oauth-protected-resource` and its `/mcp` variant, and
  `/.well-known/oauth-authorization-server`.
- `/register`: dynamic client registration for public clients. Redirect addresses are https,
  or http on a loopback host (any port, RFC 8252). No other schemes except the known ones of
  desktop clients that need them (Cursor uses `cursor://`; check).
- `/authorize`: PKCE S256 required, exact redirect match, `state` returned, `resource` checked,
  `iss` added to the answer. The page is static, cannot approve anything, and shows a
  four-digit code: "Allow this app in Opentelex". **The decision is made in Opentelex's own window**,
  so no web page can click it. The browser page then goes on to the app by itself.
- `/token`: codes are single use and live one minute. Access tokens live one hour, refresh
  tokens 60 days and rotate; reuse of an old one ends that app's access. `/revoke` too.
- Scopes: `mail.read`, `mail.change`, `mail.send`, `mail.manage`. What counts is what the user
  allows, not what the app asked for, and it is read on every call, so changes apply at once.
- Only hashes of tokens are stored, under the setting `mcp_apps`. Registrations that were never
  allowed are dropped after an hour. Limits on registrations, open requests and failed tokens.

Every request: check `Host` (loopback names with the right port, or the public host) and
`Origin` (absent, or an allowed one) against DNS rebinding. CORS only where MCP clients in a
browser need it, never with credentials. Body size limits and timeouts. Sessions belong to
the token that opened them.

## Parity

Everything the app can do is available over MCP. This table is the contract: each command in
`src/lib/types.ts` maps to a tool. A test in `crates/opentelex-mcp` reads `types.ts` and fails when
a command is missing here.

| Command | Tool | Needs | Runs in |
|---|---|---|---|
| list_accounts | list_accounts | - | store |
| list_folders | list_folders | - | store |
| list_threads | search_mail | - | store |
| get_thread | read_thread | - | store |
| inline_images, open_attachment | read_attachment (text, or image content, size capped) | - | store |
| save_attachment | save_attachment (Downloads folder only, never overwrites) | changes | app |
| search_contacts | search_contacts | - | store |
| thread_action | update_threads (every action, with move and snooze) | changes | store |
| list_drafts | list_drafts, read_draft | - | store |
| save_draft | create_draft, update_draft | changes | store |
| save_draft with files | attach_files | changes, asks in the app | app |
| stage_attachment | attach_files (also takes attachment ids of received mail) | changes, asks in the app | app |
| delete_draft | delete_draft | changes | store |
| send_draft | send_draft (now + 30 s, or a later time) | send | store |
| cancel_send | cancel_send | changes | store |
| list_outbox | list_outbox | - | store |
| sync_now | sync_now | - | app |
| detect_settings | detect_settings (built-in providers only, no lookup) | manage | app |
| add_account | add_account (opens the filled-in form; the user types the password) | manage | app |
| add_account_oauth, oauth_providers | add_account (starts sign-in if this build can; the user finishes it in the browser) | manage | app |
| set_account_password | reauthenticate_account (opens the form or the browser) | manage | app |
| update_account | update_account | manage | store |
| remove_account | remove_account | manage, asks in the app | app |
| app_settings | get_settings | - | store |
| set_app_settings | update_settings | manage | app |
| mcp_server, mcp_apps | get_settings (address and this app's own permissions only) | - | server |
| set_mcp_server, update_mcp_app, disconnect_mcp_app, mcp_requests, answer_mcp_request | open_in_opentelex (settings, mcp): only the user can change these | - | app |

Beyond the app: save_summary, set_categories (changes), list_uncategorised,
open_in_opentelex to show a thread, draft, search or settings page, and the tools for cleaning
up below: summarize_mail, preview_bulk_update, check_bulk_update (no switch), apply_bulk_update,
undo_bulk_update (changes).

Never sent to a connected app: passwords, tokens, client secrets, API keys. No tool
takes one as an argument, since it would pass through an AI provider.

## Cleaning up a large mailbox

Ids of conversations never have to pass through the model. The way is always the same:

1. `summarize_mail` counts what matches by sender or domain, with the totals.
   `{ "group_by": "domain" }`
2. `preview_bulk_update` shows what an action (`trash`, `archive` or `read`) would do: the exact
   count, the senders, a sample and what is skipped. It changes nothing and returns a `preview_id`.
   `{ "action": "trash", "query": "is:bulk latest_before:2026-07-01 -from:github.com -subject:invoice" }`
3. `apply_bulk_update` carries out that preview, all or nothing, and returns a `batch_id`.
   `{ "preview_id": "..." }`
4. `check_bulk_update` tells how far the mail server has got. It is all done there only when this
   says "Finished: the mail server has confirmed all". `{ "batch_id": "..." }`
5. `undo_bulk_update` takes the whole batch back. `{ "batch_id": "..." }`

`search_mail` with `compact` lists up to 500 conversations in short lines, for a closer look.

**Filters.** `summarize_mail`, `search_mail` and `preview_bulk_update` take the same ones: `query`,
`senders`, `view`, `account`, `folder_id`, `category` and `unread_only`. Without a view,
`search_mail` with a query looks at all mail, the other two at the inbox. In `query`:

- Words, `from:`, `to:`, `subject:`, `has:attachment`, `before:` and `after:` have to match in one
  message of the conversation, all together. So `before:2026-07-01` also finds a conversation
  that went on in December.
- `latest_before:` and `latest_after:` go by the date of the latest message. Use these to clean up.
- `is:unread`, `is:read`, `is:starred` and `is:bulk` are about the conversation. Bulk means that
  every message received in it has a `List-Unsubscribe` or `List-Id` header, or `Precedence` bulk,
  list or junk.
- A minus excludes conversations in which any message matches: `-from:github.com`,
  `-subject:invoice`, `-has:attachment`, `-word`. It covers longer words too (invoices).
- Several senders: `from:a.example,b.example`, or `from:ann OR from:bob`.

`from:` matches the start of words in names and addresses. `senders` takes the addresses and
domains of a summary and finds exactly the conversations counted there. Summaries and previews
refuse a query with an unknown or unfinished filter; a search takes it as text and says so.

**What a preview fixes.** The conversations, and the messages in them. One that has got new mail or
a star since, was moved or is gone is left alone when it is applied, and counted. A preview lasts
30 minutes and works once. Conversations that are starred, have attachments or in which the user
has written are skipped unless `include_starred`, `include_attachments` or `include_replied` is set.

**The mail server** gets the changes from the same queue as any other change, 250 messages to a
command, each retried on its own with growing pauses. What it refuses for good is taken back in
Opentelex too and reported as refused with the reason. A batch keeps what it did to each message,
so nothing counts as confirmed before the server has said so and where a moved message is now.

**Undo** works for 30 days and while the server is still busy. Messages return to their folders,
or to unread, and snoozes that ended come back. What the user has changed again since stays. On
Gmail a message in the inbox that also had other labels returns to the inbox only, once the
server has moved it. There is no tool that deletes for good or empties the trash.

**Mail stored by version 0.1.2 or earlier** came without the headers `is:bulk` needs, except where
there is an address to unsubscribe. After an update the app asks the server for them, 500
messages at a time, once everything else is in sync. Until then `summarize_mail` says how many are
missing, and they do not count as bulk.

## Permissions

Reading comes with the connection. `allowChanges`, `allowSend` and `allowManage` are stored per
connected app and all off unless the user turns them on while connecting or later. No tool can
change them. Summaries, searches and previews only read; applying and undoing need changes.
Attaching a local file, sending a draft with attachments, removing an account, turning on remote
images, turning off notifications and changing a signature always ask in Opentelex.

## Work that needs the app

```rust
/// What the tools marked "app" call. Implemented by src-tauri, faked in tests.
#[async_trait]
pub trait AppHost: Send + Sync {
    /// `kind` is the tool name, `args` its arguments (camelCase). `app` is who asks, for the question shown.
    async fn run(&self, app: &ConnectedApp, kind: &str, args: serde_json::Value) -> Result<serde_json::Value, String>;
    /// A connection request appeared, was answered or expired, or an app changed.
    fn changed(&self);
    /// Bring the window forward to show a new request.
    fn ask(&self, request: &ConnectRequest);
}

pub struct McpServer; // cheap to clone
impl McpServer {
    pub fn new(mail: Arc<dyn MailAccess>, host: Arc<dyn AppHost>) -> Self;
    /// Starts, restarts or stops to match the settings. Port trouble ends up in `info().error`.
    pub async fn apply(&self, enabled: bool, port: u16, public_url: Option<String>) -> Result<McpServerInfo>;
    pub fn info(&self) -> Result<McpServerInfo>;
    pub fn apps(&self) -> Result<Vec<ConnectedApp>>;
    pub fn update_app(&self, id: &str, permissions: McpPermissions) -> Result<ConnectedApp>;
    pub fn disconnect(&self, id: &str) -> Result<()>;
    pub fn requests(&self) -> Vec<ConnectRequest>;
    pub fn answer(&self, id: &str, permissions: Option<McpPermissions>) -> Result<()>;
    pub async fn stop(&self);
}
```

The setting `mcp_server` holds `{ enabled, port, publicUrl }`. The types serialise as in `src/lib/types.ts`.
