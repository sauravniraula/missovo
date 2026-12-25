// Mirrors crates/opentelex-core/src/models.rs.
// Change both sides together. All timestamps are Unix seconds.

export type AuthKind = "password" | "oauth";
export type Security = "tls" | "starttls" | "none";
export interface Endpoint { host: string; port: number; security: Security }

export interface ServerSettings {
  provider: string; // gmail | outlook | icloud | yahoo | fastmail | proton | imap
  username: string;
  imap: Endpoint;
  smtp: Endpoint;
  auth: AuthKind[];
  hint: string | null;
  helpUrl: string | null;
}

export interface Account {
  id: number;
  email: string;
  displayName: string;
  color: string;
  signature: string;
  auth: AuthKind;
  server: ServerSettings;
  status: "idle" | "syncing" | "error" | "auth";
  lastError: string | null;
  lastSync: number | null;
}

export type FolderRole = "inbox" | "sent" | "drafts" | "archive" | "spam" | "trash" | "other";
export interface Folder {
  id: number; accountId: number; name: string; path: string;
  role: FolderRole; unread: number; total: number;
}

export interface Address { name: string; email: string }
export interface Attachment { id: number; filename: string; mimeType: string; size: number; inline: boolean }

export type Category = "important" | "personal" | "updates" | "newsletters" | "promotions";

export interface ThreadSummary {
  id: number; accountId: number; subject: string; participants: Address[];
  snippet: string; date: number; messageCount: number; unread: boolean;
  starred: boolean; hasAttachments: boolean; category: Category | null;
  gist: string | null; snoozedUntil: number | null;
}

export interface Message {
  id: number; threadId: number; accountId: number; folderId: number; messageId: string;
  from: Address; to: Address[]; cc: Address[]; replyTo: Address[];
  subject: string; date: number; text: string;
  /** Sanitised. Remote images are held in data-remote-src until allowed. */
  html: string | null;
  remoteImages: number;
  unread: boolean; starred: boolean; outgoing: boolean;
  unsubscribe: string | null; attachments: Attachment[];
}

export interface ActionItem { text: string; owner: string | null; due: string | null }
/** Written by an app connected over MCP. */
export interface ThreadSummaryAi {
  gist: string; points: string[]; actions: ActionItem[]; createdAt: number; stale: boolean;
}
export interface ThreadDetail { thread: ThreadSummary; messages: Message[]; summary: ThreadSummaryAi | null }

export type View = "inbox" | "starred" | "snoozed" | "sent" | "archive" | "spam" | "trash" | "all";
export interface ThreadQuery {
  view?: View; accountId?: number | null; folderId?: number | null;
  category?: Category | null; unreadOnly?: boolean; search?: string | null;
  /** Addresses or whole domains the latest received message has to be from. */
  senders?: string[];
  cursor?: string | null; limit?: number;
}
export interface ThreadPage { items: ThreadSummary[]; nextCursor: string | null }

export type ThreadAction =
  | { kind: "archive" | "trash" | "spam" | "inbox" | "read" | "unread" | "star" | "unstar" | "unsnooze" }
  /** Puts every message back where it was before the last move. Used by undo. */
  | { kind: "restore" }
  | { kind: "move"; folderId: number }
  | { kind: "snooze"; until: number };

export interface Draft {
  id: number; accountId: number; to: Address[]; cc: Address[]; bcc: Address[];
  subject: string; body: string; inReplyTo: number | null;
  attachments: string[]; updatedAt: number;
  /** Written elsewhere with formatting, which the first edit of the text removes. Set by the core. */
  formatted: boolean;
  /** The conversation of `inReplyTo`, if it is here. Set by the core. */
  threadId: number | null;
}
export interface OutboxItem { id: number; draft: Draft; sendAt: number; attempts: number; lastError: string | null }

// ---- MCP ----
// Opentelex has no AI of its own. Other apps connect to its MCP server over HTTP
// and sign in with OAuth. It runs inside Opentelex, so only while Opentelex is open.
export interface McpServerInfo {
  enabled: boolean;
  /** Listening right now. */
  running: boolean;
  /** What a client on this computer needs, for example http://127.0.0.1:47615/mcp */
  url: string;
  port: number;
  /** An https address the user's own tunnel or proxy forwards to this server, or null. */
  publicUrl: string | null;
  /** Why it is not running, for example a port that is taken. */
  error: string | null;
}
export interface McpPermissions { allowChanges: boolean; allowSend: boolean; allowManage: boolean }
/** An app the user has let in. Reading is always included. */
export interface ConnectedApp extends McpPermissions {
  id: string;
  /** Chosen by the app itself. Show it as a claim, not a fact. */
  name: string;
  /** Where sign-in sends its code: "this computer" or a host name. */
  returnsTo: string;
  createdAt: number;
  lastUsed: number | null;
}
/** An app waiting for the user to allow it. */
export interface ConnectRequest extends McpPermissions {
  /** The allow fields hold what the app asked for. The user decides. */
  id: string;
  name: string;
  returnsTo: string;
  /** Four digits, also shown on the browser page, so the user can match the two. */
  code: string;
  expiresAt: number;
}

// ---- App ----
export interface AppSettings {
  theme: "system" | "light" | "dark";
  undoSendSeconds: number;
  loadRemoteImages: boolean;
  notifications: boolean;
  /** Only counts while notifications are on. */
  notificationSound: boolean;
  /** Whether the system really opens the app at login. The user can also change it there. */
  launchAtLogin: boolean;
  /** At login, start without showing the window. */
  startHidden: boolean;
}
/** Signs in on its own page in the browser. */
export type OauthProvider = "gmail" | "outlook";

/** The window comes forward before this arrives. Nothing here acts by itself:
 *  the user still finishes every form. */
export type UiOpen =
  | { what: "thread"; threadId: number }
  | { what: "draft"; draftId: number }
  | { what: "view"; query: ThreadQuery }
  | { what: "addAccount"; email: string; displayName: string }
  | { what: "password"; accountId: number }
  | { what: "settings"; tab: "accounts" | "mcp" | "general" };

export interface Commands {
  list_accounts: [{}, Account[]];
  detect_settings: [{ email: string }, ServerSettings];
  add_account: [{ input: { email: string; displayName: string; password: string; server: ServerSettings } }, Account];
  /** Opens the browser and resolves once sign-in finishes. */
  add_account_oauth: [{ provider: OauthProvider; email: string; displayName: string }, Account];
  update_account: [{ id: number; displayName: string; color: string; signature: string }, Account];
  /** Replace a rejected password. */
  set_account_password: [{ id: number; password: string }, void];
  remove_account: [{ id: number }, void];
  sync_now: [{ accountId: number | null }, void];
  /** The ones this build is registered with. */
  oauth_providers: [{}, OauthProvider[]];

  list_folders: [{}, Folder[]];
  list_threads: [{ query: ThreadQuery }, ThreadPage];
  get_thread: [{ id: number }, ThreadDetail];
  thread_action: [{ ids: number[]; action: ThreadAction }, void];
  search_contacts: [{ query: string }, Address[]];
  /** `inline` data: URLs for cid: images in a message, keyed by content id. */
  inline_images: [{ messageId: number }, Record<string, string>];
  open_attachment: [{ id: number }, void];
  save_attachment: [{ id: number; path: string }, void];
  /** Copies a received attachment into Opentelex's own storage, to forward it. Returns its path. */
  stage_attachment: [{ id: number }, string];

  list_drafts: [{}, Draft[]];
  save_draft: [{ draft: Draft }, Draft];
  delete_draft: [{ id: number }, void];
  /** sendAt null = now plus the undo delay. */
  send_draft: [{ id: number; sendAt: number | null }, OutboxItem];
  /** Returns the draft for editing. Fails if it has already gone out. */
  cancel_send: [{ id: number }, Draft];
  list_outbox: [{}, OutboxItem[]];

  mcp_server: [{}, McpServerInfo];
  /** Port and public address changes restart the server. */
  set_mcp_server: [{ enabled: boolean; port: number; publicUrl: string | null }, McpServerInfo];
  mcp_apps: [{}, ConnectedApp[]];
  update_mcp_app: [{ id: string; permissions: McpPermissions }, ConnectedApp];
  /** Its tokens stop working at once. */
  disconnect_mcp_app: [{ id: string }, void];
  mcp_requests: [{}, ConnectRequest[]];
  /** permissions null = refuse. */
  answer_mcp_request: [{ id: string; permissions: McpPermissions | null }, void];

  app_settings: [{}, AppSettings];
  set_app_settings: [{ settings: AppSettings }, void];
  /** The answer to "app:quit". With saved = false the app stays open, unless the user asks again. */
  finish_quit: [{ saved: boolean }, void];
}

// Rejections are plain strings meant for the user.
// Events: "mail:changed" (void) - refetch lists and counts;
//         "accounts:changed" (void) - refetch accounts;
//         "outbox:changed" (void);
//         "settings:changed" (void) - refetch app settings;
//         "mcp:changed" (void) - refetch server state, connected apps and open connect requests;
//         "ui:open" (UiOpen) - a connected app asked Opentelex to show something;
//         "app:quit" (void) - save what is open, then call finish_quit. Quitting waits 3 seconds at most.
