import { call, errorText } from "../../lib/api";
import { startOfDay } from "../../lib/format";
import type { ActionItem, OutboxItem, ThreadSummary } from "../../lib/types";

const UNREAD_SHOWN = 10;
const STARRED_SHOWN = 6;
/** Reading a summary means loading the whole thread, so only a few are looked at. */
const SUMMARIES_READ = 8;

export interface TodayData {
  important: ThreadSummary[];
  unread: ThreadSummary[];
  /** There is more unread mail than is listed. */
  moreUnread: boolean;
  starred: ThreadSummary[];
  moreStarred: boolean;
  /** Every snoozed thread that comes back before midnight, soonest first. */
  returning: ThreadSummary[];
  outbox: OutboxItem[];
  /** Set when some of the lists could not be loaded. */
  error: string | null;
}

export interface ThreadActions { thread: ThreadSummary; actions: ActionItem[] }

const byDate = (a: ThreadSummary, b: ThreadSummary) => b.date - a.date;

/** Midnight at the end of today. Built from the calendar, so days with a clock change work. */
export function endOfToday(now = new Date()): number {
  return startOfDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1));
}

/** The snoozed list is not sorted by return time, so all of it is read. */
async function returningToday(): Promise<ThreadSummary[]> {
  const end = endOfToday();
  const due: ThreadSummary[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < 10; page++) {
    const result: Awaited<ReturnType<typeof threads>> = await threads({ view: "snoozed", limit: 200, cursor });
    due.push(...result.items.filter((t) => t.snoozedUntil != null && t.snoozedUntil < end));
    cursor = result.nextCursor;
    if (!cursor || !result.items.length) break;
  }
  return due.sort((a, b) => a.snoozedUntil! - b.snoozedUntil!);
}

const threads = (query: Parameters<typeof call<"list_threads">>[1]["query"]) => call("list_threads", { query });

/** Rejects only when nothing at all could be loaded. */
export async function loadToday(): Promise<TodayData> {
  const [important, newest, starred, returning, outbox] = await Promise.allSettled([
    threads({ view: "inbox", unreadOnly: true, category: "important", limit: UNREAD_SHOWN }),
    threads({ view: "inbox", unreadOnly: true, limit: UNREAD_SHOWN * 2 }),
    threads({ view: "starred", limit: STARRED_SHOWN }),
    returningToday(),
    call("list_outbox", {}),
  ]);
  const failed = [important, newest, starred, returning, outbox].filter((r) => r.status === "rejected");
  if (failed.length === 5) throw errorText(failed[0].reason);

  const first = important.status === "fulfilled" ? important.value.items.toSorted(byDate).slice(0, UNREAD_SHOWN) : [];
  const listed = new Set(first.map((t) => t.id));
  const others = newest.status === "fulfilled" ? newest.value.items.filter((t) => !listed.has(t.id)).sort(byDate) : [];
  const unread = others.slice(0, UNREAD_SHOWN - first.length);
  return {
    important: first,
    unread,
    moreUnread:
      others.length > unread.length ||
      (newest.status === "fulfilled" && !!newest.value.nextCursor) ||
      (important.status === "fulfilled" && !!important.value.nextCursor),
    starred: starred.status === "fulfilled" ? starred.value.items : [],
    moreStarred: starred.status === "fulfilled" && !!starred.value.nextCursor,
    returning: returning.status === "fulfilled" ? returning.value : [],
    outbox: outbox.status === "fulfilled" ? outbox.value.toSorted((a, b) => a.sendAt - b.sendAt) : [],
    error: failed.length ? errorText(failed[0].reason) : null,
  };
}

let summaries = new Map<string, Promise<ActionItem[]>>();

/** Action items written by a connected app, for the threads already on the page.
 *  A gist is the sign that an app has worked on a thread; the rest are skipped.
 *  Items of an outdated summary are left out, they may be done by now. */
export async function loadActions(data: TodayData): Promise<ThreadActions[]> {
  const shown = new Map([...data.important, ...data.unread, ...data.returning, ...data.starred].map((t) => [t.id, t]));
  const candidates = [...shown.values()].filter((t) => t.gist).slice(0, SUMMARIES_READ);
  const next = new Map<string, Promise<ActionItem[]>>();
  const found = await Promise.all(
    candidates.map(async (thread) => {
      const key = [thread.id, thread.date, thread.messageCount, thread.gist].join("|");
      const pending =
        summaries.get(key) ??
        call("get_thread", { id: thread.id }).then(({ summary }) => (summary && !summary.stale ? summary.actions : []));
      next.set(key, pending);
      // One unreadable thread must not hide the items of the others.
      const actions = await pending.catch(() => {
        next.delete(key);
        return [];
      });
      return { thread, actions };
    }),
  );
  summaries = next;
  return found.filter((t) => t.actions.length);
}
