// Pinned contract between the app shell (src/lib/app.ts) and the features.
//
// Components, mounted once by App.tsx (all named exports):
//   features/sidebar/Sidebar.tsx          Sidebar()
//   features/threads/ThreadList.tsx       ThreadList()
//   features/reader/Reader.tsx            Reader({ threadId: number | null })
//   features/compose/ComposeDock.tsx      ComposeDock()   docked editors, driven by `composers`
//   features/compose/DraftsView.tsx       DraftsView()    screen "drafts"
//   features/compose/OutboxView.tsx       OutboxView()    screen "outbox"
//   features/briefing/Today.tsx           Today()         screen "today"
//   features/palette/CommandPalette.tsx   CommandPalette()
//   features/settings/SettingsDialog.tsx  SettingsDialog()
//   features/onboarding/AddAccount.tsx    AddAccount({ first: boolean, onDone: () => void })
//
// Each feature imports its own CSS file and uses only tokens from src/styles.

import type {
  Account, AppSettings, Draft, Folder, ThreadAction, ThreadQuery,
} from "./types";

export type Screen = "mail" | "today" | "drafts" | "outbox";
export type SettingsTab = "accounts" | "mcp" | "general";

export interface Toast {
  text: string;
  /** Shown as a button. The toast closes after it runs. */
  action?: { label: string; run: () => void | Promise<void> };
  /** Unix seconds; shows a live countdown and closes at that time. */
  until?: number;
  tone?: "normal" | "error";
}

export interface Composer {
  /** Stable for the life of the editor, even before the draft has an id. */
  key: string;
  draft: Draft;
}

export interface AppState {
  ready: boolean;
  accounts: Account[];
  folders: Folder[];
  appSettings: AppSettings;
  outboxCount: number;

  screen: Screen;
  query: ThreadQuery;
  /** The thread shown in the reader. */
  threadId: number | null;
  /** Bumped on every mail:changed; use as an effect dependency to refetch. */
  mailVersion: number;
  paletteOpen: boolean;
  settingsTab: SettingsTab | null;
  addAccountOpen: boolean;
  /** Set by a ui:open event; AddAccount starts with these filled in. */
  addAccountPrefill: { email: string; displayName: string } | null;
  /** Set by a ui:open event; the Accounts tab opens the password form for it. */
  passwordFor: number | null;
  /** Set by a ui:open event; opens the client id form for this provider. */
  oauthClientFor: "gmail" | "outlook" | null;
  composers: Composer[];

  go(screen: Screen): void;
  /** Switches to the mail screen and shows this list. */
  show(query: ThreadQuery): void;
  /** Opens a thread from anywhere, switching to the mail screen. */
  openThread(id: number | null): void;
  /** Optimistic, with an undo toast where it makes sense. */
  act(ids: number[], action: ThreadAction): Promise<void>;
  /** Opens an editor. An existing draft id is focused, not opened twice. */
  compose(init?: Partial<Draft>): void;
  closeComposer(key: string): void;
  toast(toast: Toast): void;
  /** Rejected command -> error toast. */
  fail(error: unknown): void;
  /** The only way to open a link. http, https and mailto only; asks first when
   *  the visible text names a different domain. */
  openLink(url: string, visibleText?: string): void;
  setPaletteOpen(open: boolean): void;
  openSettings(tab: SettingsTab | null): void;
  setAddAccountOpen(open: boolean): void;
  /** Clears addAccountPrefill, passwordFor and oauthClientFor. */
  clearUiRequest(): void;
  saveAppSettings(settings: AppSettings): Promise<void>;
  refreshAccounts(): Promise<void>;
}

// app.ts exports: `useApp` (zustand hook over AppState).
// api.ts exports: `call(name, args)`, `on(event, handler): () => void`.
//
// The reader handles the keys r, a and f. It listens for
// window CustomEvent("missovo:key", { detail: "reply" | "replyAll" | "forward" | "snooze" }),
// dispatched by the shell's keyboard map.
