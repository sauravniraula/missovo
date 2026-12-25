import { create } from "zustand";
import { call, errorText, on, openUrlUnchecked } from "./api";
import type { AppState, Composer } from "./app-types";
import { futureTime, nowSeconds } from "./format";
import { mailtoDraft, mismatchedDomain, safeUrl } from "./links";
import { pushToast, useShell } from "./shell";
import { leavesList, queryKey, undoOf, useThreads, visibleThreads, type PendingAction } from "./threads";
import type { AppSettings, Draft, ThreadAction, ThreadQuery, ThreadSummary, UiOpen } from "./types";

const DEFAULT_SETTINGS: AppSettings = {
  theme: "system", undoSendSeconds: 10, loadRemoteImages: false, notifications: true, launchAtLogin: false, startHidden: false,
};
const THEME_KEY = "missovo.theme";

export const useApp = create<AppState>()((set, get) => ({
  ready: false,
  accounts: [],
  folders: [],
  appSettings: DEFAULT_SETTINGS,
  outboxCount: 0,
  screen: "mail",
  query: { view: "inbox" },
  threadId: null,
  mailVersion: 0,
  paletteOpen: false,
  settingsTab: null,
  addAccountOpen: false,
  addAccountPrefill: null,
  passwordFor: null,
  oauthClientFor: null,
  composers: [],

  go: (screen) => set({ screen }),

  show(query) {
    // Narrowing the same list keeps the open thread. Moving elsewhere closes it.
    const place = (q: ThreadQuery) => [q.folderId ?? q.view ?? "inbox", q.accountId ?? 0].join();
    const now = get().query;
    const stays = place(now) === place(query) || !!query.search || (!!now.search && !query.search);
    set({ screen: "mail", query, threadId: stays ? get().threadId : null });
  },

  openThread: (id) => set({ screen: "mail", threadId: id }),

  act: (ids, action) => act(ids, action),

  compose(init = {}) {
    const { accounts, composers, query } = get();
    const open = init.id ? composers.find((c) => c.draft.id === init.id) : undefined;
    if (open) {
      window.dispatchEvent(new CustomEvent("missovo:composer", { detail: open.key }));
      return;
    }
    if (!accounts.length) {
      set({ addAccountOpen: true });
      return;
    }
    const known = accounts.some((a) => a.id === query.accountId) ? query.accountId! : accounts[0].id;
    const draft: Draft = {
      id: 0, accountId: known, to: [], cc: [], bcc: [], subject: "", body: "",
      inReplyTo: null, attachments: [], updatedAt: nowSeconds(), formatted: false, threadId: null, ...init,
    };
    const composer: Composer = { key: crypto.randomUUID(), draft };
    set({ composers: [...composers, composer] });
  },

  closeComposer: (key) => set((s) => ({ composers: s.composers.filter((c) => c.key !== key) })),

  toast: pushToast,
  fail: (error) => pushToast({ text: errorText(error), tone: "error" }),

  openLink(raw, visibleText = "") {
    const url = safeUrl(raw);
    if (!url) {
      pushToast({ text: "This link can't be opened. Only web and email links are allowed.", tone: "error" });
      return;
    }
    if (url.protocol === "mailto:") {
      const draft = mailtoDraft(url.href);
      if (draft) get().compose(draft);
      else pushToast({ text: "The email address in this link is not valid.", tone: "error" });
      return;
    }
    const shown = mismatchedDomain(url, visibleText);
    if (shown) useShell.setState({ linkPrompt: { url: url.href, shown } });
    else openUrlUnchecked(url.href).catch(get().fail);
  },

  setPaletteOpen: (paletteOpen) => set({ paletteOpen }),
  openSettings: (settingsTab) => set({ settingsTab }),
  setAddAccountOpen: (addAccountOpen) => set({ addAccountOpen }),
  clearUiRequest: () => set({ addAccountPrefill: null, passwordFor: null, oauthClientFor: null }),

  async saveAppSettings(settings) {
    const before = get().appSettings;
    set({ appSettings: settings });
    applyTheme(settings.theme);
    try {
      await call("set_app_settings", { settings });
    } catch (error) {
      set({ appSettings: before });
      applyTheme(before.theme);
      get().fail(error);
    }
  },

  async refreshAccounts() {
    try {
      const [accounts, folders] = await Promise.all([call("list_accounts", {}), call("list_folders", {})]);
      set({ accounts, folders });
      const { query } = get();
      if (query.accountId != null && !accounts.some((a) => a.id === query.accountId)) {
        set({ query: { view: "inbox" }, threadId: null });
      }
      mailChanged();
    } catch (error) {
      get().fail(error);
    }
  },
}));

/** Writes an editor's latest draft (and its id after the first save) back to `composers`. */
export function updateComposer(key: string, draft: Draft) {
  useApp.setState((s) => ({ composers: s.composers.map((c) => (c.key === key ? { ...c, draft } : c)) }));
}

// ---- thread actions ----

const TOAST: Partial<Record<ThreadAction["kind"], [one: string, many: string]>> = {
  archive: ["Archived", "archived"],
  trash: ["Moved to trash", "moved to trash"],
  spam: ["Marked as spam", "marked as spam"],
  inbox: ["Moved to inbox", "moved to inbox"],
  unsnooze: ["Back in the inbox", "back in the inbox"],
};

function toastText(action: ThreadAction, count: number): string | null {
  const many = `${count} conversations`;
  if (action.kind === "snooze") {
    const until = futureTime(action.until);
    return count === 1 ? `Snoozed until ${until}` : `${many} snoozed until ${until}`;
  }
  if (action.kind === "move") {
    const name = useApp.getState().folders.find((f) => f.id === action.folderId)?.name ?? "folder";
    return count === 1 ? `Moved to ${name}` : `${many} moved to ${name}`;
  }
  const text = TOAST[action.kind];
  return text ? (count === 1 ? text[0] : `${many} ${text[1]}`) : null;
}

let pendingId = 1;

/** Shows the result at once, then runs the command. False when it was rolled back. */
async function run(ids: number[], action: ThreadAction, extra: Partial<PendingAction>): Promise<boolean> {
  const id = pendingId++;
  const entry: PendingAction = {
    id, ids, action, gone: false, restore: [], settled: false, key: useThreads.getState().key, ...extra,
  };
  useThreads.setState((s) => ({ pending: [...s.pending, entry] }));
  try {
    await call("thread_action", { ids, action });
    useThreads.setState((s) => ({ pending: s.pending.map((p) => (p.id === id ? { ...p, settled: true } : p)) }));
    mailChanged();
    return true;
  } catch (error) {
    useThreads.setState((s) => ({ pending: s.pending.filter((p) => p.id !== id) }));
    useApp.getState().fail(error);
    return false;
  }
}

async function act(ids: number[], action: ThreadAction): Promise<void> {
  if (!ids.length) return;
  const { query, folders, threadId, screen } = useApp.getState();
  const list = useThreads.getState();
  const rows = visibleThreads(list);
  const gone = screen === "mail" && list.key === queryKey(query) && leavesList(query, action, folders);
  const taken: ThreadSummary[] = rows.filter((t) => ids.includes(t.id));

  // Leaving the open thread behind moves on to the next one.
  let next = threadId;
  if (gone && threadId != null && ids.includes(threadId)) {
    const at = rows.findIndex((t) => t.id === threadId);
    const after = rows.slice(at + 1).find((t) => !ids.includes(t.id));
    const before = rows.slice(0, Math.max(at, 0)).findLast((t) => !ids.includes(t.id));
    next = at < 0 ? null : ((after ?? before)?.id ?? null);
    useApp.setState({ threadId: next });
  }
  if (gone) {
    useThreads.setState((s) => {
      const cursorGone = s.cursorId != null && ids.includes(s.cursorId);
      const at = rows.findIndex((t) => t.id === s.cursorId);
      const cursor = next ?? (rows.slice(at + 1).find((t) => !ids.includes(t.id)) ?? rows.slice(0, Math.max(at, 0)).findLast((t) => !ids.includes(t.id)))?.id;
      return {
        checked: new Set([...s.checked].filter((x) => !ids.includes(x))),
        cursorId: cursorGone ? (cursor ?? null) : s.cursorId,
      };
    });
  }

  const command = run(ids, action, { gone });

  const text = toastText(action, ids.length);
  const canUndo = ["archive", "trash", "spam", "move", "snooze"].includes(action.kind);
  let toastId = 0;
  if (text) {
    pushToast({
      text,
      action: canUndo
        ? {
            label: "Undo",
            run: async () => {
              if (!(await command)) return;
              if (next !== threadId && useApp.getState().threadId === next) useApp.setState({ threadId });
              await run(ids, undoOf(action), { key: queryKey(query), restore: gone ? taken : [] });
            },
          }
        : undefined,
    });
    toastId = useShell.getState().toasts.at(-1)!.id;
  }

  if (!(await command)) {
    useShell.setState((s) => ({ toasts: s.toasts.filter((t) => t.id !== toastId) }));
    if (next !== threadId && useApp.getState().threadId === next) useApp.setState({ threadId });
  }
}

// ---- core events ----

let mailTimer = 0;
/** Coalesces bursts: a sync can report many changes in a row. */
function mailChanged() {
  window.clearTimeout(mailTimer);
  mailTimer = window.setTimeout(() => {
    useApp.setState((s) => ({ mailVersion: s.mailVersion + 1 }));
    call("list_folders", {}).then((folders) => useApp.setState({ folders }), console.error);
  }, 60);
}

async function refreshOutbox() {
  try {
    const items = await call("list_outbox", {});
    useApp.setState({ outboxCount: items.length });
    if (!items.length && useApp.getState().screen === "outbox") useApp.setState({ screen: "mail" });
  } catch (error) {
    console.error(error);
  }
}

/** A connected app asked for something to be shown. It never closes an editor or a form in use. */
async function openFor(request: UiOpen) {
  const app = useApp.getState();
  switch (request.what) {
    case "thread":
      app.openSettings(null);
      if (useApp.getState().threadId !== request.threadId) useShell.setState({ askedThreadId: request.threadId });
      useApp.setState({ screen: "mail", threadId: request.threadId });
      break;
    case "view":
      app.openSettings(null);
      app.show(request.query);
      break;
    case "draft": {
      const draft = (await call("list_drafts", {})).find((d) => d.id === request.draftId);
      if (!draft) return app.fail("That draft no longer exists.");
      app.openSettings(null);
      app.compose(draft);
      break;
    }
    case "addAccount":
      useApp.setState({ addAccountPrefill: { email: request.email, displayName: request.displayName }, addAccountOpen: true });
      break;
    case "password":
      useApp.setState({ passwordFor: request.accountId, settingsTab: "accounts" });
      break;
    case "oauthClient":
      useApp.setState({ oauthClientFor: request.provider, settingsTab: "accounts" });
      break;
    case "settings":
      app.openSettings(request.tab);
      break;
  }
}

async function refreshSettings() {
  try {
    const appSettings = await call("app_settings", {});
    applyTheme(appSettings.theme);
    useApp.setState({ appSettings });
  } catch (error) {
    console.error(error);
  }
}

let listening = false;

export async function boot(): Promise<void> {
  useShell.setState({ bootError: null });
  if (!listening) {
    listening = true;
    on("mail:changed", mailChanged);
    on("accounts:changed", () => void useApp.getState().refreshAccounts());
    on("outbox:changed", () => void refreshOutbox());
    on("settings:changed", () => void refreshSettings());
    on("ui:open", (request) => void openFor(request).catch(useApp.getState().fail));
  }
  try {
    const [accounts, folders, appSettings] = await Promise.all([
      call("list_accounts", {}),
      call("list_folders", {}),
      call("app_settings", {}).catch((error) => {
        console.error(error);
        return DEFAULT_SETTINGS;
      }),
    ]);
    applyTheme(appSettings.theme);
    useApp.setState({ accounts, folders, appSettings, ready: true });
    void refreshOutbox();
  } catch (error) {
    useShell.setState({ bootError: errorText(error) });
  }
}

// ---- theme ----

const prefersDark = window.matchMedia("(prefers-color-scheme: dark)");
let chosenTheme: AppSettings["theme"] = "system";

/** Sets data-theme on <html> to the resolved theme, always "light" or "dark". */
export function applyTheme(theme: AppSettings["theme"]) {
  chosenTheme = theme;
  document.documentElement.dataset.theme = theme === "system" ? (prefersDark.matches ? "dark" : "light") : theme;
  localStorage.setItem(THEME_KEY, theme);
}
prefersDark.addEventListener("change", () => applyTheme(chosenTheme));

/** Before the first paint, so the window does not flash the other theme. */
export function applyStoredTheme() {
  const stored = localStorage.getItem(THEME_KEY);
  applyTheme(stored === "light" || stored === "dark" ? stored : "system");
}
