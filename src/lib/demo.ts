// A stateful stand-in for the Rust core, for a dev browser and the UI tests.
// Loaded only by api.ts in development.
//
//   ?demo=empty   no accounts          ?demo=plain   no categories, gists or summaries
//   ?demo=mcp     the MCP server is on, with two connected apps
//   (combine with commas)
//
// Tests can reach window.__missovoDemo:
//   calls            every command so far, as { name, args }
//   opened           URLs handed to the system browser
//   failNext(name, message)   the next call to that command rejects
//   delay(name, ms)           slows a command down
//   deliver({...})            a new message arrives
//   emit(event, payload)      fires a core event
//   files, savePath           what the pickers return
//   askToConnect({...})       an app asks to connect, returns the id of its request
//   dropRequest(id)           the app gives up
//   takenPorts                ports the MCP server cannot use
import type { Events, Host } from "./api";
import { DEFAULT_APP_SETTINGS, LOGO_CID, LOGO_SVG, P, SEEDS, demoAccounts, demoFolders, type Seed } from "./demo-data";
import type {
  Account, Address, AppSettings, Commands, ConnectedApp, ConnectRequest, Draft, Folder, McpServerInfo, Message, OauthClient, OutboxItem,
  ServerSettings, ThreadAction, ThreadQuery, ThreadSummary, ThreadSummaryAi,
} from "./types";

const flags = new Set((new URLSearchParams(location.search).get("demo") ?? "").split(","));
const now = () => Math.floor(Date.now() / 1000);

interface Thread {
  id: number; accountId: number; folderId: number; movedFrom?: number; subject: string; messages: Message[];
  category: ThreadSummary["category"]; gist: string | null; snoozedUntil: number | null; summary: ThreadSummaryAi | null;
}

let nextId = 1;
let accounts: Account[] = flags.has("empty") ? [] : demoAccounts(now());
let folders: Folder[] = flags.has("empty") ? [] : demoFolders();
let threads: Thread[] = [];
let drafts: Draft[] = [];
let outbox: OutboxItem[] = [];
let oauth: OauthClient[] = flags.has("empty") ? [] : [{ provider: "gmail", clientId: "demo-client.apps.example", hasSecret: true }];
let mcp: { enabled: boolean; port: number; publicUrl: string | null } = { enabled: flags.has("mcp"), port: 47615, publicUrl: null };
let mcpApps: ConnectedApp[] = flags.has("mcp")
  ? [
      { id: "app-1", name: "Claude Code", returnsTo: "this computer", createdAt: now() - 86_400 * 9, lastUsed: now() - 240, allowChanges: true, allowSend: false, allowManage: false },
      { id: "app-2", name: "Grok Build", returnsTo: "www.cursor.com", createdAt: now() - 3600, lastUsed: null, allowChanges: false, allowSend: false, allowManage: false },
    ]
  : [];
let mcpRequests: ConnectRequest[] = [];
const takenPorts = new Set<number>();
const sendTimers = new Map<number, number>();

const folderFor = (accountId: number, name: string) => {
  const list = folders.filter((f) => f.accountId === accountId);
  return list.find((f) => f.name === name || f.role === name) ?? list[0];
};
const roleOf = (t: Thread) => folders.find((f) => f.id === t.folderId)?.role ?? "other";
const ownEmails = () => accounts.map((a) => a.email.toLowerCase());

function seedThread(seed: Seed): Thread {
  const id = nextId++;
  const folder = folderFor(seed.account, seed.folder ?? "inbox");
  const plain = flags.has("plain");
  const messages = seed.messages.map((m, i): Message => ({
    id: nextId++, threadId: id, accountId: seed.account, folderId: folder.id, messageId: `<${id}.${i}@demo>`,
    from: m.from, to: m.to ?? [], cc: m.cc ?? [], replyTo: m.replyTo ?? [],
    subject: i ? `Re: ${seed.subject}` : seed.subject, date: Math.round(now() - m.ago * 3600), text: m.text,
    html: m.html ?? null, remoteImages: m.remoteImages ?? 0,
    unread: !!seed.unread && i === seed.messages.length - 1, starred: !!seed.starred && i === seed.messages.length - 1,
    outgoing: [P.me1, P.me2, P.me3].some((me) => me.email === m.from.email), unsubscribe: m.unsubscribe ?? null,
    attachments: (m.files ?? []).map(([filename, mimeType, size, inline]) => ({ id: nextId++, filename, mimeType, size, inline: !!inline })),
  }));
  return {
    id, accountId: seed.account, folderId: folder.id, subject: seed.subject, messages,
    category: plain ? null : (seed.category ?? null), gist: plain ? null : (seed.gist ?? null),
    snoozedUntil: seed.snoozeHours ? now() + seed.snoozeHours * 3600 : null,
    summary: seed.summary && !plain
      ? { gist: seed.gist ?? "", points: seed.summary.points, actions: seed.summary.actions ?? [], createdAt: now() - 1500, stale: !!seed.summary.stale }
      : null,
  };
}

if (!flags.has("empty")) {
  threads = SEEDS.map(seedThread);
  drafts = [
    { id: nextId++, accountId: 1, to: [P.sam], cc: [], bcc: [], subject: "Paper choice", body: "Hi Sam,\n\nLet's go with the Munken in 120 g. For the captions", inReplyTo: null, attachments: [], formatted: false, threadId: null, updatedAt: now() - 5400 },
    { id: nextId++, accountId: 3, to: [], cc: [], bcc: [], subject: "Workshop numbers", body: "", inReplyTo: null, attachments: [], formatted: false, threadId: null, updatedAt: now() - 90_000 },
  ];
}

const last = (t: Thread) => t.messages[t.messages.length - 1];

function summarise(t: Thread): ThreadSummary {
  const people: Address[] = [];
  for (const m of t.messages) {
    const a = m.outgoing && roleOf(t) === "sent" ? (m.to[0] ?? m.from) : m.from;
    if (!people.some((p) => p.email === a.email)) people.push(a);
  }
  return {
    id: t.id, accountId: t.accountId, subject: t.subject, participants: people,
    snippet: last(t).text.replace(/\s+/g, " ").slice(0, 200), date: last(t).date, messageCount: t.messages.length,
    unread: t.messages.some((m) => m.unread), starred: t.messages.some((m) => m.starred),
    hasAttachments: t.messages.some((m) => m.attachments.some((a) => !a.inline)),
    category: t.category, gist: t.gist, snoozedUntil: t.snoozedUntil,
  };
}

function inView(t: Thread, view: NonNullable<ThreadQuery["view"]>): boolean {
  const role = roleOf(t);
  const hidden = role === "spam" || role === "trash";
  switch (view) {
    case "inbox": return role === "inbox" && !t.snoozedUntil;
    case "starred": return !hidden && t.messages.some((m) => m.starred);
    case "snoozed": return !!t.snoozedUntil;
    case "sent": return !hidden && t.messages.some((m) => m.outgoing);
    case "all": return !hidden;
    default: return role === view;
  }
}

function matches(t: Thread, search: string): boolean {
  const s = summarise(t);
  const names = (list: Address[]) => list.map((a) => `${a.name} ${a.email}`).join(" ").toLowerCase();
  const all = [t.subject, s.gist, ...t.messages.map((m) => `${m.text} ${names([m.from, ...m.to, ...m.cc])}`)].join(" ").toLowerCase();
  const day = (v: string) => new Date(`${v}T00:00:00`).getTime() / 1000;
  return [...search.matchAll(/(?:(\w+):)?(?:"([^"]*)"|(\S+))/g)].every(([raw, op, quoted, word]) => {
    const value = (quoted ?? word ?? "").toLowerCase();
    if (!value) return true;
    switch (op?.toLowerCase()) {
      case "from": return t.messages.some((m) => names([m.from]).includes(value));
      case "to": return t.messages.some((m) => names([...m.to, ...m.cc]).includes(value));
      case "subject": return t.subject.toLowerCase().includes(value);
      case "has": return value !== "attachment" || s.hasAttachments;
      case "is": return value === "unread" ? s.unread : value === "starred" ? s.starred : true;
      case "before": return Number.isNaN(day(value)) || s.date < day(value);
      case "after": return Number.isNaN(day(value)) || s.date >= day(value);
      default: return all.includes(op ? raw.toLowerCase() : value);
    }
  });
}

function counted(): Folder[] {
  return folders.map((f) => {
    const mine = threads.filter((t) => t.folderId === f.id && !t.snoozedUntil);
    return { ...f, total: mine.length, unread: mine.filter((t) => t.messages.some((m) => m.unread)).length };
  });
}

// ---- events ----
const handlers = new Map<string, Set<(payload: never) => void>>();
function emit<E extends keyof Events>(event: E, payload?: Events[E]) {
  for (const handler of handlers.get(event) ?? []) handler(payload as never);
}

// ---- small stored settings, kept for the browser tab ----
const SETTINGS_KEY = "missovo.demo.settings";
let appSettings: AppSettings = { ...DEFAULT_APP_SETTINGS, ...JSON.parse(sessionStorage.getItem(SETTINGS_KEY) ?? "{}") };

function detect(email: string): ServerSettings {
  const domain = email.split("@")[1]?.toLowerCase() ?? "";
  if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(email)) throw "Enter a full email address, like name@example.com.";
  const make = (provider: string, imap: string, smtp: string, auth: ServerSettings["auth"], hint: string | null, helpUrl: string | null): ServerSettings => ({
    provider, username: email, auth, hint, helpUrl,
    imap: { host: imap, port: 993, security: "tls" }, smtp: { host: smtp, port: 465, security: "tls" },
  });
  if (["gmail.com", "googlemail.com"].includes(domain)) return make("gmail", "imap.gmail.com", "smtp.gmail.com", ["oauth", "password"], "Google needs an app password here, not your usual one. Turn on 2-Step Verification first.", "https://myaccount.google.com/apppasswords");
  if (["outlook.com", "hotmail.com", "live.com"].includes(domain)) return make("outlook", "outlook.office365.com", "smtp.office365.com", ["oauth"], null, null);
  if (["icloud.com", "me.com"].includes(domain)) return make("icloud", "imap.mail.me.com", "smtp.mail.me.com", ["password"], "Create an app-specific password for Missovo in your Apple account.", "https://account.apple.com");
  if (domain.startsWith("yahoo.")) return make("yahoo", "imap.mail.yahoo.com", "smtp.mail.yahoo.com", ["password"], "Yahoo needs an app password.", "https://login.yahoo.com/account/security");
  if (domain === "fastmail.com") return make("fastmail", "imap.fastmail.com", "smtp.fastmail.com", ["password"], "Fastmail needs an app password.", "https://app.fastmail.com/settings/security");
  return make("imap", `imap.${domain}`, `smtp.${domain}`, ["password"], null, null);
}

function addAccount(email: string, displayName: string, settings: ServerSettings, auth: Account["auth"]): Account {
  const existing = accounts.find((a) => a.email.toLowerCase() === email.toLowerCase());
  if (existing) {
    if (existing.status !== "auth") throw "This account is already added.";
    existing.status = "idle";
    existing.lastError = null;
    emit("accounts:changed");
    return existing;
  }
  const id = Math.max(0, ...accounts.map((a) => a.id)) + 1;
  const account: Account = {
    id, email, displayName, color: ["#2a8f86", "#c0713a", "#6673c4", "#a8577e", "#7a8a35"][(id - 1) % 5], signature: "",
    auth, server: settings, status: "syncing", lastError: null, lastSync: null,
  };
  accounts = [...accounts, account];
  const roles = [["inbox", "Inbox"], ["sent", "Sent"], ["drafts", "Drafts"], ["archive", "Archive"], ["spam", "Spam"], ["trash", "Trash"]] as const;
  folders = [...folders, ...roles.map(([role, name], i): Folder => ({ id: id * 100 + i + 1, accountId: id, name, path: name, role, unread: 0, total: 0 }))];
  window.setTimeout(() => {
    accounts = accounts.map((a) => (a.id === id ? { ...a, status: "idle", lastSync: now() } : a));
    deliver({ accountId: id, from: { name: "Missovo", email: "hello@missovo.example" }, subject: "This account is ready", text: "Your mail is in sync." });
    emit("accounts:changed");
  }, 700);
  emit("accounts:changed");
  return account;
}

function deliver(input: { accountId?: number; from?: Address; subject: string; text: string; threadId?: number; unread?: boolean }) {
  const accountId = input.accountId ?? 1;
  const thread = threads.find((t) => t.id === input.threadId);
  const id = thread?.id ?? nextId++;
  const folderId = thread?.folderId ?? folderFor(accountId, "inbox").id;
  const message: Message = {
    id: nextId++, threadId: id, accountId, folderId, messageId: `<${id}.${nextId}@demo>`,
    from: input.from ?? P.freya, to: [P.me1], cc: [], replyTo: [], subject: input.subject, date: now(), text: input.text, html: null,
    remoteImages: 0, unread: input.unread ?? true, starred: false, outgoing: false, unsubscribe: null, attachments: [],
  };
  if (thread) {
    thread.messages = [...thread.messages, message];
    if (thread.summary) thread.summary = { ...thread.summary, stale: true };
  } else {
    threads.push({ id, accountId, folderId, subject: input.subject, messages: [message], category: null, gist: null, snoozedUntil: null, summary: null });
  }
  emit("mail:changed");
  return id;
}

function applyAction(t: Thread, action: ThreadAction) {
  const each = (patch: Partial<Message>) => (t.messages = t.messages.map((m) => ({ ...m, ...patch })));
  const move = (folderId: number) => {
    t.movedFrom = t.folderId;
    t.folderId = folderId;
    t.snoozedUntil = null;
    each({ folderId });
  };
  switch (action.kind) {
    case "read": return each({ unread: false });
    case "unread": t.messages = t.messages.map((m, i) => ({ ...m, unread: i === t.messages.length - 1 })); return;
    case "star": t.messages = t.messages.map((m, i) => (i === t.messages.length - 1 ? { ...m, starred: true } : m)); return;
    case "unstar": return each({ starred: false });
    case "snooze": t.snoozedUntil = action.until; return;
    case "unsnooze": t.snoozedUntil = null; return;
    case "move": return move(action.folderId);
    case "restore": return t.movedFrom === undefined ? undefined : move(t.movedFrom);
    default: return move(folderFor(t.accountId, action.kind).id);
  }
}

function deliverOutgoing(item: OutboxItem) {
  outbox = outbox.filter((o) => o.id !== item.id);
  sendTimers.delete(item.id);
  const { draft } = item;
  const account = accounts.find((a) => a.id === draft.accountId);
  if (!account) return;
  const thread = threads.find((t) => t.messages.some((m) => m.id === draft.inReplyTo));
  const id = thread?.id ?? nextId++;
  const sent = folderFor(account.id, "sent").id;
  const message: Message = {
    id: nextId++, threadId: id, accountId: account.id, folderId: sent, messageId: `<${id}.${nextId}@demo>`,
    from: { name: account.displayName, email: account.email }, to: draft.to, cc: draft.cc, replyTo: [], subject: draft.subject,
    date: now(), text: draft.body, html: null, remoteImages: 0, unread: false, starred: false, outgoing: true, unsubscribe: null,
    attachments: draft.attachments.map((path) => ({ id: nextId++, filename: path.split("/").pop()!, mimeType: "application/octet-stream", size: 48_000, inline: false })),
  };
  if (thread) thread.messages = [...thread.messages, message];
  else threads.push({ id, accountId: account.id, folderId: sent, subject: draft.subject || "(no subject)", messages: [message], category: null, gist: null, snoozedUntil: null, summary: null });
  emit("outbox:changed");
  emit("mail:changed");
}

function mcpInfo(): McpServerInfo {
  const taken = mcp.enabled && takenPorts.has(mcp.port);
  return {
    ...mcp, running: mcp.enabled && !taken, url: `http://127.0.0.1:${mcp.port}/mcp`,
    error: taken ? `Port ${mcp.port} is in use by another app.` : null,
  };
}

function askToConnect(ask: Partial<Omit<ConnectRequest, "id" | "expiresAt">> & { seconds?: number } = {}): string {
  const { seconds = 300, ...rest } = ask;
  const id = `request-${nextId++}`;
  mcpRequests = [...mcpRequests, {
    name: "Claude Code", returnsTo: "this computer", code: "4827", allowChanges: false, allowSend: false, allowManage: false,
    ...rest, id, expiresAt: now() + seconds,
  }];
  window.setTimeout(() => dropRequest(id), seconds * 1000);
  emit("mcp:changed");
  return id;
}

function dropRequest(id: string) {
  if (!mcpRequests.some((r) => r.id === id)) return;
  mcpRequests = mcpRequests.filter((r) => r.id !== id);
  emit("mcp:changed");
}

const find = (id: number) => threads.find((t) => t.id === id) ?? fail("This conversation is no longer here.");
function fail(message: string): never {
  throw message;
}

type Handlers = { [K in keyof Commands]: (args: Commands[K][0]) => Commands[K][1] | Promise<Commands[K][1]> };

const commands: Handlers = {
  list_accounts: () => accounts,
  detect_settings: ({ email }) => detect(email.trim()),
  add_account: ({ input }) => {
    if (input.password === "wrong") throw "The server rejected this password.";
    return addAccount(input.email, input.displayName, input.server, "password");
  },
  add_account_oauth: async ({ provider, email, displayName }) => {
    if (!oauth.some((c) => c.provider === provider)) throw "Register a client id first.";
    await new Promise((done) => setTimeout(done, 400));
    return addAccount(email, displayName, detect(email), "oauth");
  },
  update_account: ({ id, displayName, color, signature }) => {
    accounts = accounts.map((a) => (a.id === id ? { ...a, displayName, color, signature } : a));
    emit("accounts:changed");
    return accounts.find((a) => a.id === id) ?? fail("This account no longer exists.");
  },
  set_account_password: ({ id, password }) => {
    if (password === "wrong") throw "The server rejected this password.";
    accounts = accounts.map((a) => (a.id === id ? { ...a, status: "idle", lastError: null, lastSync: now() } : a));
    emit("accounts:changed");
  },
  remove_account: ({ id }) => {
    accounts = accounts.filter((a) => a.id !== id);
    folders = folders.filter((f) => f.accountId !== id);
    threads = threads.filter((t) => t.accountId !== id);
    drafts = drafts.filter((d) => d.accountId !== id);
    outbox = outbox.filter((o) => o.draft.accountId !== id);
    emit("accounts:changed");
    emit("mail:changed");
    emit("outbox:changed");
  },
  sync_now: async ({ accountId }) => {
    const mine = (a: Account) => (accountId == null || a.id === accountId) && a.status !== "auth";
    accounts = accounts.map((a) => (mine(a) ? { ...a, status: "syncing" } : a));
    emit("accounts:changed");
    await new Promise((done) => setTimeout(done, 600));
    accounts = accounts.map((a) => (mine(a) ? { ...a, status: "idle", lastError: null, lastSync: now() } : a));
    emit("accounts:changed");
  },
  oauth_clients: () => oauth,
  set_oauth_client: ({ provider, clientId, clientSecret }) => {
    const before = oauth.find((c) => c.provider === provider);
    oauth = [...oauth.filter((c) => c.provider !== provider), { provider, clientId, hasSecret: clientSecret === null ? !!before?.hasSecret : !!clientSecret }];
  },

  list_folders: () => counted(),
  list_threads: ({ query }) => {
    const limit = Math.min(query.limit || 50, 200);
    const list = threads
      .filter((t) => query.accountId == null || t.accountId === query.accountId)
      .filter((t) => (query.folderId != null ? t.folderId === query.folderId && !t.snoozedUntil : inView(t, query.view ?? "inbox")))
      .filter((t) => !query.category || t.category === query.category)
      .filter((t) => !query.unreadOnly || t.messages.some((m) => m.unread))
      .filter((t) => !query.search || matches(t, query.search))
      .map(summarise)
      .sort((a, b) => b.date - a.date || b.id - a.id);
    const [date, id] = (query.cursor ?? "").split(":").map(Number);
    const rest = query.cursor ? list.filter((t) => t.date < date || (t.date === date && t.id < id)) : list;
    const items = rest.slice(0, limit);
    const end = items[items.length - 1];
    return { items, nextCursor: rest.length > limit ? `${end.date}:${end.id}` : null };
  },
  get_thread: ({ id }) => {
    const t = find(id);
    return { thread: summarise(t), messages: t.messages, summary: t.summary };
  },
  thread_action: ({ ids, action }) => {
    for (const id of ids) applyAction(find(id), action);
    emit("mail:changed");
  },
  search_contacts: ({ query }) => {
    const q = query.trim().toLowerCase();
    const seen = new Map<string, Address>();
    for (const t of threads) for (const m of t.messages) for (const a of [m.from, ...m.to, ...m.cc]) {
      if (!ownEmails().includes(a.email) && !/no-?reply/.test(a.email)) seen.set(a.email, a);
    }
    return [...seen.values()].filter((a) => `${a.name} ${a.email}`.toLowerCase().includes(q)).slice(0, 8);
  },
  inline_images: ({ messageId }) => {
    const message = threads.flatMap((t) => t.messages).find((m) => m.id === messageId);
    const images: Record<string, string> = {};
    if (message?.html?.includes(`cid:${LOGO_CID}`)) images[LOGO_CID] = `data:image/svg+xml;base64,${btoa(LOGO_SVG)}`;
    return images;
  },
  open_attachment: () => undefined,
  save_attachment: () => undefined,
  stage_attachment: ({ id }) => {
    const file = threads.flatMap((t) => t.messages).flatMap((m) => m.attachments).find((a) => a.id === id) ?? fail("This attachment no longer exists.");
    return `/demo/staged/${id}/${file.filename}`;
  },

  list_drafts: () =>
    drafts
      .map((d) => ({ ...d, threadId: threads.find((t) => t.messages.some((m) => m.id === d.inReplyTo))?.id ?? null }))
      .sort((a, b) => b.updatedAt - a.updatedAt),
  save_draft: ({ draft }) => {
    const before = drafts.find((d) => d.id === draft.id);
    // As the store does: 0 saves over whatever is there.
    if (before && draft.updatedAt && draft.updatedAt !== before.updatedAt) throw "This draft was changed somewhere else in the meantime.";
    const formatted = before ? before.formatted && before.body === draft.body : !!draft.formatted;
    const saved = { ...draft, id: draft.id || nextId++, updatedAt: Math.max(now(), (before?.updatedAt ?? 0) + 1), formatted };
    drafts = [...drafts.filter((d) => d.id !== saved.id), saved];
    return saved;
  },
  delete_draft: ({ id }) => {
    drafts = drafts.filter((d) => d.id !== id);
  },
  send_draft: ({ id, sendAt }) => {
    const draft = drafts.find((d) => d.id === id) ?? fail("This draft no longer exists.");
    if (!draft.to.length && !draft.cc.length && !draft.bcc.length) throw "Add at least one recipient.";
    const item: OutboxItem = { id: nextId++, draft, sendAt: sendAt ?? now() + appSettings.undoSendSeconds, attempts: 0, lastError: null };
    drafts = drafts.filter((d) => d.id !== id);
    outbox = [...outbox, item];
    // setTimeout overflows after 24 days. Nothing in the demo lives that long.
    sendTimers.set(item.id, window.setTimeout(() => deliverOutgoing(item), Math.min((item.sendAt - now()) * 1000, 2 ** 31 - 1)));
    emit("outbox:changed");
    return item;
  },
  cancel_send: ({ id }) => {
    const item = outbox.find((o) => o.id === id) ?? fail("This message has already been sent.");
    window.clearTimeout(sendTimers.get(id));
    outbox = outbox.filter((o) => o.id !== id);
    drafts = [...drafts, item.draft];
    emit("outbox:changed");
    return item.draft;
  },
  list_outbox: () => [...outbox].sort((a, b) => a.sendAt - b.sendAt),

  mcp_server: () => mcpInfo(),
  set_mcp_server: ({ enabled, port, publicUrl }) => {
    if (publicUrl && !publicUrl.startsWith("https://")) throw "The public address must start with https://.";
    mcp = { enabled, port, publicUrl };
    if (!enabled) mcpRequests = [];
    emit("mcp:changed");
    return mcpInfo();
  },
  mcp_apps: () => mcpApps,
  update_mcp_app: ({ id, permissions }) => {
    mcpApps = mcpApps.map((a) => (a.id === id ? { ...a, ...permissions } : a));
    emit("mcp:changed");
    return mcpApps.find((a) => a.id === id) ?? fail("This app is no longer connected.");
  },
  disconnect_mcp_app: ({ id }) => {
    mcpApps = mcpApps.filter((a) => a.id !== id);
    emit("mcp:changed");
  },
  mcp_requests: () => mcpRequests,
  answer_mcp_request: ({ id, permissions }) => {
    const request = mcpRequests.find((r) => r.id === id) ?? fail("This request has ended. Connect again from the app.");
    if (permissions) mcpApps = [...mcpApps, { id: `app-${nextId++}`, name: request.name, returnsTo: request.returnsTo, createdAt: now(), lastUsed: null, ...permissions }];
    dropRequest(id);
  },

  finish_quit: () => undefined,
  app_settings: () => appSettings,
  set_app_settings: ({ settings }) => {
    appSettings = settings;
    sessionStorage.setItem(SETTINGS_KEY, JSON.stringify(settings));
  },
};

// ---- test hooks ----
const failures = new Map<string, string>();
const delays = new Map<string, number>();
const demo = {
  calls: [] as { name: string; args: unknown }[],
  opened: [] as string[],
  files: ["/Users/mara/Documents/cover-final.pdf"],
  savePath: "/Users/mara/Downloads/file" as string | null,
  failNext: (name: keyof Commands, message: string) => void failures.set(name, message),
  delay: (name: keyof Commands, ms: number) => void delays.set(name, ms),
  deliver,
  /** Fires a core event, for example ui:open. */
  emit: <E extends keyof Events>(event: E, payload: Events[E]) => emit(event, payload),
  askToConnect,
  dropRequest,
  takenPorts,
};
export type DemoHooks = typeof demo;
declare global {
  interface Window { __missovoDemo: DemoHooks }
}
window.__missovoDemo = demo;

export const demoHost: Host = {
  async call(name, args) {
    demo.calls.push(structuredClone({ name, args }));
    await new Promise((done) => setTimeout(done, delays.get(name) ?? 25));
    const failure = failures.get(name);
    if (failure !== undefined) {
      failures.delete(name);
      throw failure;
    }
    const command = commands[name as keyof Commands] as ((args: unknown) => unknown) | undefined;
    if (!command) throw `Unknown command: ${name}`;
    // Cloned both ways, so the page cannot share objects with the "core".
    return structuredClone(await command(structuredClone(args)));
  },
  async on(event, handler) {
    const set = handlers.get(event) ?? new Set();
    // Wrapped, so subscribing the same function twice counts twice, as in Tauri.
    const own = (payload: never) => handler(payload);
    handlers.set(event, set.add(own));
    return () => void set.delete(own);
  },
  async openUrl(url) {
    demo.opened.push(url);
    console.info("Demo: would open", url);
  },
  pickFiles: async () => demo.files,
  pickSavePath: async () => demo.savePath,
};
