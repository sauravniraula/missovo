import { useApp } from "../../lib/app";
import { setChecked, useThreads, visibleThreads } from "../../lib/threads";
import type { ThreadAction, ThreadQuery, ThreadSummary } from "../../lib/types";

/** What an action applies to: the ticked threads, else the one under the keyboard cursor. */
export function targets(): ThreadSummary[] {
  const state = useThreads.getState();
  const rows = visibleThreads(state);
  if (state.checked.size) return rows.filter((t) => state.checked.has(t.id));
  const row = rows.find((t) => t.id === (state.cursorId ?? useApp.getState().threadId));
  return row ? [row] : [];
}

let openTimer = 0;

export function openNow(id: number) {
  window.clearTimeout(openTimer);
  useThreads.setState({ cursorId: id, checked: new Set() });
  useApp.getState().openThread(id);
}

/** Moves the cursor. The thread opens once the cursor rests, so holding the key
 *  down does not open and mark read everything on the way. */
export function moveCursor(step: 1 | -1, extend: boolean) {
  const state = useThreads.getState();
  const rows = visibleThreads(state);
  if (!rows.length) return;
  const at = rows.findIndex((t) => t.id === state.cursorId);
  const next = at < 0 ? rows[0] : rows[Math.max(0, Math.min(rows.length - 1, at + step))];
  if (extend) {
    setChecked([...state.checked, ...(at < 0 ? [] : [rows[at].id]), next.id]);
    useThreads.setState({ cursorId: next.id });
    return;
  }
  useThreads.setState({ cursorId: next.id, checked: new Set() });
  window.clearTimeout(openTimer);
  openTimer = window.setTimeout(() => useApp.getState().openThread(next.id), 120);
}

/** Opens the row under the cursor now if it was still waiting to. */
export function settleCursor() {
  window.clearTimeout(openTimer);
  const { cursorId, checked } = useThreads.getState();
  if (cursorId != null && !checked.size && cursorId !== useApp.getState().threadId) useApp.getState().openThread(cursorId);
}

export function runOnTargets(action: ThreadAction | ((rows: ThreadSummary[]) => ThreadAction)) {
  const rows = targets();
  if (!rows.length) return;
  void useApp.getState().act(rows.map((t) => t.id), typeof action === "function" ? action(rows) : action);
}

export const toggleStar = (rows: ThreadSummary[]): ThreadAction => ({ kind: rows.every((t) => t.starred) ? "unstar" : "star" });
export const toggleRead = (rows: ThreadSummary[]): ThreadAction => ({ kind: rows.some((t) => t.unread) ? "read" : "unread" });

/** The mailbox kind a list shows, looking through folder ids. */
export function placeOf(query: ThreadQuery): string {
  if (query.folderId == null) return query.view ?? "inbox";
  return useApp.getState().folders.find((f) => f.id === query.folderId)?.role ?? "other";
}
