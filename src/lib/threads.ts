import { create } from "zustand";
import { call, errorText } from "./api";
import type { Folder, ThreadAction, ThreadPage, ThreadQuery, ThreadSummary } from "./types";

// The loaded thread list plus the actions the core has not confirmed yet.
// What the user sees is always items + pending, so a rollback is just
// dropping the pending action.

const PAGE = 50;
const MAX_PAGE = 200;

export interface PendingAction {
  id: number;
  ids: number[];
  action: ThreadAction;
  /** The rows leave the list they were in. */
  gone: boolean;
  /** Rows an undo puts back before the list is fetched again. */
  restore: ThreadSummary[];
  /** The core has accepted it. The next fetch replaces it. */
  settled: boolean;
  key: string;
}

interface ThreadsState {
  key: string;
  items: ThreadSummary[];
  nextCursor: string | null;
  status: "loading" | "ready" | "error";
  error: string;
  loadingMore: boolean;
  /** Why the last attempt to load older mail failed. */
  moreError: string | null;
  pending: PendingAction[];
  checked: ReadonlySet<number>;
  /** The keyboard position. Follows the open thread. */
  cursorId: number | null;
}

export const useThreads = create<ThreadsState>()(() => ({
  key: "", items: [], nextCursor: null, status: "loading", error: "", loadingMore: false, moreError: null,
  pending: [], checked: new Set<number>(), cursorId: null,
}));

function normalise(q: ThreadQuery): ThreadQuery {
  return {
    view: q.view ?? "inbox", accountId: q.accountId ?? null, folderId: q.folderId ?? null,
    category: q.category ?? null, unreadOnly: !!q.unreadOnly, search: q.search?.trim() || null,
  };
}
export const queryKey = (q: ThreadQuery) => JSON.stringify(normalise(q));

export function patched(thread: ThreadSummary, action: ThreadAction): ThreadSummary {
  switch (action.kind) {
    case "read": return { ...thread, unread: false };
    case "unread": return { ...thread, unread: true };
    case "star": return { ...thread, starred: true };
    case "unstar": return { ...thread, starred: false };
    case "snooze": return { ...thread, snoozedUntil: action.until };
    case "unsnooze": return { ...thread, snoozedUntil: null };
    default: return thread;
  }
}

let memo: { items: ThreadSummary[]; pending: PendingAction[]; key: string; out: ThreadSummary[] } | null = null;

/** The rows on screen: fetched rows with unconfirmed actions applied. */
export function visibleThreads(s: ThreadsState): ThreadSummary[] {
  if (memo && memo.items === s.items && memo.pending === s.pending && memo.key === s.key) return memo.out;
  let out = s.items;
  for (const p of s.pending) {
    if (p.restore.length && p.key === s.key) {
      const have = new Set(out.map((t) => t.id));
      out = [...out, ...p.restore.filter((t) => !have.has(t.id))].sort((a, b) => b.date - a.date);
    } else if (p.gone && p.key === s.key) {
      out = out.filter((t) => !p.ids.includes(t.id));
    } else {
      out = out.map((t) => (p.ids.includes(t.id) ? patched(t, p.action) : t));
    }
  }
  memo = { items: s.items, pending: s.pending, key: s.key, out };
  return out;
}

let request = 0;

/** Loads a list. The same list again is refreshed in place, keeping its length. */
export async function loadThreads(raw: ThreadQuery, keepId: number | null): Promise<void> {
  const query = normalise(raw);
  const key = queryKey(raw);
  const before = useThreads.getState();
  const same = before.key === key && before.status !== "error";
  const id = ++request;
  const settled = new Set(before.pending.filter((p) => p.settled).map((p) => p.id));
  if (!same) {
    // While a search is being typed the last results stay up until new ones arrive.
    const typing = !!query.search && before.status === "ready" && !!before.key && !!JSON.parse(before.key).search;
    useThreads.setState({
      key, items: typing ? before.items : [], nextCursor: null, status: "loading", error: "", loadingMore: false, moreError: null, checked: new Set(), cursorId: keepId,
    });
  } else {
    useThreads.setState({ loadingMore: false, moreError: null });
  }
  const want = same ? Math.max(PAGE, before.items.length) : PAGE;
  try {
    let items: ThreadSummary[] = [];
    let cursor: string | null = null;
    do {
      const page: ThreadPage = await call("list_threads", {
        query: { ...query, cursor, limit: Math.min(MAX_PAGE, Math.max(PAGE, want - items.length)) },
      });
      if (id !== request) return;
      items = items.concat(page.items);
      cursor = page.nextCursor;
      if (!page.items.length) break;
    } while (cursor && items.length < want);

    useThreads.setState((s) => {
      // Reading a thread in an unread-only list must not pull it from under the reader.
      const unreadOnly = query.unreadOnly || /\bis:unread\b/i.test(query.search ?? "");
      const index = s.items.findIndex((t) => t.id === keepId);
      if (same && unreadOnly && index >= 0 && !items.some((t) => t.id === keepId)) {
        const open = s.items[index];
        const at = items.findIndex((t) => t.date < open.date);
        items = items.toSpliced(at < 0 ? items.length : at, 0, { ...open, unread: false });
      }
      const ids = new Set(items.map((t) => t.id));
      return {
        items, nextCursor: cursor, status: "ready", error: "",
        pending: s.pending.filter((p) => !settled.has(p.id)),
        checked: new Set([...s.checked].filter((x) => ids.has(x))),
      };
    });
  } catch (error) {
    if (id !== request) return;
    // A failed refresh keeps what is already on screen.
    if (same && useThreads.getState().items.length) throw error;
    useThreads.setState({ items: [], status: "error", error: errorText(error) });
  }
}

export async function loadMoreThreads(raw: ThreadQuery): Promise<void> {
  const s = useThreads.getState();
  if (!s.nextCursor || s.loadingMore || s.status !== "ready" || s.key !== queryKey(raw)) return;
  const id = request;
  useThreads.setState({ loadingMore: true, moreError: null });
  try {
    const page = await call("list_threads", { query: { ...normalise(raw), cursor: s.nextCursor, limit: PAGE } });
    if (id !== request) return;
    useThreads.setState((now) => {
      const have = new Set(now.items.map((t) => t.id));
      return { items: [...now.items, ...page.items.filter((t) => !have.has(t.id))], nextCursor: page.nextCursor, loadingMore: false };
    });
  } catch (error) {
    if (id === request) useThreads.setState({ loadingMore: false, moreError: errorText(error) });
  }
}

/** Whether an action takes threads out of the list being shown. */
export function leavesList(raw: ThreadQuery, action: ThreadAction, folders: Folder[]): boolean {
  const q = normalise(raw);
  const role = q.folderId != null ? folders.find((f) => f.id === q.folderId)?.role : undefined;
  const at = role && role !== "other" ? role : q.folderId != null ? "folder" : q.view!;
  switch (action.kind) {
    case "archive": return !["archive", "all", "starred", "sent"].includes(at);
    case "trash": return at !== "trash";
    case "spam": return at !== "spam";
    case "inbox": return !["inbox", "all", "starred", "sent"].includes(at);
    case "move": return q.folderId !== action.folderId && !["all", "starred"].includes(at);
    case "snooze": return at === "inbox";
    case "unsnooze": return at === "snoozed";
    case "unstar": return at === "starred";
    default: return false;
  }
}

/** The core remembers where each message was, whatever list is showing. */
export const undoOf = (action: ThreadAction): ThreadAction => ({ kind: action.kind === "snooze" ? "unsnooze" : "restore" });

export function setChecked(ids: Iterable<number>) {
  useThreads.setState({ checked: new Set(ids) });
}
