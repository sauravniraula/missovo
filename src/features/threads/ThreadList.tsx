import { useVirtualizer } from "@tanstack/react-virtual";
import { Archive, Clock, FolderInput, Inbox, ListFilter, Mail, MailOpen, OctagonAlert, SquareCheck, Star, StarOff, Trash2 } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { Button, EmptyState, Envelope, IconButton, Menu, Spinner, type MenuItem } from "../../components";
import { useApp } from "../../lib/app";
import { daysAgo, folderName } from "../../lib/format";
import { loadMoreThreads, loadThreads, queryKey, setChecked, useThreads, visibleThreads } from "../../lib/threads";
import type { Account, ThreadQuery, ThreadSummary, View } from "../../lib/types";
import { AccountNotice } from "./AccountNotice";
import { BulkBar, moveItems } from "./BulkBar";
import { CategoryTabs, useHasCategories } from "./CategoryTabs";
import { SearchBox } from "./SearchBox";
import { SNOOZE_LIST } from "./shortcuts";
import { SignInAgain } from "./SignInAgain";
import { SnoozeMenu } from "./SnoozeMenu";
import { openNow, placeOf, toggleRead, toggleStar } from "./targets";
import { ThreadRow } from "./ThreadRow";
import "./ThreadList.css";

const ROW = 76;
const HEAD = 32;

type Line = { head: string } | { thread: ThreadSummary };

const month = new Intl.DateTimeFormat(undefined, { month: "long" });
const monthYear = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" });

function dayGroup(ts: number): string {
  const days = daysAgo(ts);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days < 7) return "Past week";
  const date = new Date(ts * 1000);
  const now = new Date();
  if (date.getFullYear() !== now.getFullYear()) return monthYear.format(date);
  return date.getMonth() === now.getMonth() ? "Earlier this month" : month.format(date);
}

const VIEW_TITLE: Record<View, string> = {
  inbox: "Inbox", starred: "Starred", snoozed: "Snoozed", sent: "Sent", archive: "Archive", spam: "Spam", trash: "Trash", all: "All mail",
};

export function ThreadList() {
  const query = useApp((s) => s.query);
  const version = useApp((s) => s.mailVersion);
  const accounts = useApp((s) => s.accounts);
  const folders = useApp((s) => s.folders);
  const threadId = useApp((s) => s.threadId);
  const rows = useThreads(visibleThreads);
  const listKey = useThreads((s) => s.key);
  const status = useThreads((s) => s.status);
  const error = useThreads((s) => s.error);
  const nextCursor = useThreads((s) => s.nextCursor);
  const loadingMore = useThreads((s) => s.loadingMore);
  const moreError = useThreads((s) => s.moreError);
  const checked = useThreads((s) => s.checked);
  const cursorId = useThreads((s) => s.cursorId);
  const [snooze, setSnooze] = useState<{ anchor: Element; ids: number[] } | null>(null);
  /** Kept here, so a sync in the background does not close the dialog while someone types. */
  const [signIn, setSignIn] = useState<Account | null>(null);
  const [menu, setMenu] = useState<{ at: { x: number; y: number }; ids: number[]; move?: boolean } | null>(null);

  const key = queryKey(query);
  const place = placeOf(query);
  const load = useCallback(
    () => loadThreads(useApp.getState().query, useApp.getState().threadId).catch(useApp.getState().fail),
    [],
  );
  useEffect(() => void load(), [load, key, version]);
  useEffect(() => {
    if (threadId != null) useThreads.setState({ cursorId: threadId });
  }, [threadId]);

  const current = listKey === key;
  const ready = current && status === "ready";
  const tabs = useHasCategories(query, rows, ready, !!nextCursor);

  const lines = useMemo(() => {
    const out: Line[] = [];
    let group = "";
    for (const thread of rows) {
      const next = place === "snoozed" ? "" : dayGroup(thread.date);
      if (next !== group) out.push({ head: (group = next) });
      out.push({ thread });
    }
    return out;
  }, [rows, place]);
  /** Top edge of every line, plus the total height. */
  const tops = useMemo(() => {
    const out = [0];
    for (const line of lines) out.push(out[out.length - 1] + ("head" in line ? HEAD : ROW));
    return out;
  }, [lines]);

  const scroller = useRef<HTMLDivElement>(null);
  const virtual = useVirtualizer({
    count: lines.length,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => ("head" in lines[i] ? HEAD : ROW),
    getItemKey: (i) => {
      const line = lines[i];
      return "head" in line ? line.head : line.thread.id;
    },
    overscan: 8,
  });

  // Keep the first visible row where it is when mail arrives or leaves above it.
  const seen = useRef({ key: "", lines, tops, scroll: 0 });
  useLayoutEffect(() => {
    const el = scroller.current;
    const before = seen.current;
    if (el && before.key !== listKey) el.scrollTop = 0;
    else if (el && before.lines !== lines && before.scroll > 0) {
      const first = before.tops.findIndex((top) => top > before.scroll) - 1;
      for (let i = Math.max(first, 0); i < before.lines.length; i++) {
        const line = before.lines[i];
        if ("head" in line) continue;
        const at = lines.findIndex((l) => "thread" in l && l.thread.id === line.thread.id);
        if (at < 0) continue;
        el.scrollTop = tops[at] + before.scroll - before.tops[i];
        break;
      }
    }
    seen.current = { key: listKey, lines, tops, scroll: el?.scrollTop ?? 0 };
  }, [listKey, lines, tops]);

  // The cursor stays in view when it moves by key or by auto-advance.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || cursorId == null) return;
    const { lines: now, tops: at } = seen.current;
    const index = now.findIndex((l) => "thread" in l && l.thread.id === cursorId);
    if (index < 0) return;
    // Show the day heading too when it is right above.
    const top = index === 1 ? 0 : at[index];
    const bottom = at[index] + ROW;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (bottom > el.scrollTop + el.clientHeight) el.scrollTop = bottom - el.clientHeight;
    seen.current.scroll = el.scrollTop;
  }, [cursorId]);

  const items = virtual.getVirtualItems();
  const lastShown = items[items.length - 1]?.index ?? 0;
  useEffect(() => {
    if (ready && nextCursor && !loadingMore && !moreError && lastShown >= lines.length - 12) void loadMoreThreads(query);
  }, [ready, nextCursor, loadingMore, moreError, lastShown, lines.length, query]);

  const onPress = useCallback((event: MouseEvent, id: number) => {
    const state = useThreads.getState();
    const list = visibleThreads(state);
    if (event.metaKey || event.ctrlKey) {
      const next = new Set(state.checked);
      if (!next.size && state.cursorId != null && state.cursorId !== id) next.add(state.cursorId);
      if (!next.delete(id)) next.add(id);
      useThreads.setState({ checked: next, cursorId: id });
    } else if (event.shiftKey) {
      const from = Math.max(0, list.findIndex((t) => t.id === state.cursorId));
      const to = list.findIndex((t) => t.id === id);
      setChecked([...state.checked, ...list.slice(Math.min(from, to), Math.max(from, to) + 1).map((t) => t.id)]);
    } else openNow(id);
  }, []);
  const onMenu = useCallback((event: MouseEvent, id: number) => {
    event.preventDefault();
    const { checked: ticked } = useThreads.getState();
    setMenu({ at: { x: event.clientX, y: event.clientY }, ids: ticked.has(id) ? [...ticked] : [id] });
  }, []);
  const onSnooze = useCallback((anchor: Element, id: number) => setSnooze({ anchor, ids: [id] }), []);

  // The h key with nothing open in the reader: anchor the menu to the row.
  useEffect(() => {
    const open = () => {
      const { cursorId: id, checked: ticked } = useThreads.getState();
      const anchor = id != null && !ticked.size && document.getElementById(`thread-${id}`);
      if (anchor) setSnooze({ anchor, ids: [id] });
    };
    window.addEventListener(SNOOZE_LIST, open);
    return () => window.removeEventListener(SNOOZE_LIST, open);
  }, []);

  const folder = folders.find((f) => f.id === query.folderId);
  const account = accounts.find((a) => a.id === query.accountId);
  const title = query.search ? "Search" : folder ? folderName(folder) : (query.view ?? "inbox") === "inbox" && !account ? "All inboxes" : VIEW_TITLE[query.view ?? "inbox"];
  const scope = query.search
    ? `in ${(folder ? folderName(folder) : VIEW_TITLE[query.view ?? "all"]).toLowerCase()}${account ? `, ${account.email}` : ""}`
    : account?.email;
  const selected = rows.filter((t) => checked.has(t.id));
  const mixed = query.accountId == null && accounts.length > 1;

  return (
    <section className="threads" aria-label={title}>
      <div className="threads-head" data-tauri-drag-region>
        {selected.length > 0 ? (
          <BulkBar rows={selected} place={place} />
        ) : (
          <>
            <h1 className="threads-title truncate" data-tauri-drag-region>
              {title}
              {scope && <span className="threads-scope" data-tauri-drag-region>{scope}</span>}
            </h1>
            <IconButton
              label={query.unreadOnly ? "Show all mail" : "Show unread only"}
              pressed={!!query.unreadOnly}
              onClick={() => useApp.getState().show({ ...query, unreadOnly: !query.unreadOnly })}
            >
              <ListFilter size={16} />
            </IconButton>
          </>
        )}
      </div>
      <SearchBox busy={status === "loading"} />
      {tabs && <CategoryTabs value={query.category ?? null} />}
      {account && (account.status === "auth" || account.status === "error") && (
        <AccountNotice key={account.id} account={account} onPassword={() => setSignIn(account)} />
      )}

      <div
        ref={scroller}
        className="threads-scroll"
        onScroll={(event) => {
          seen.current.scroll = event.currentTarget.scrollTop;
        }}
      >
        {rows.length > 0 ? (
          <div
            role="listbox"
            aria-label="Conversations"
            aria-multiselectable="true"
            aria-activedescendant={cursorId != null ? `thread-${cursorId}` : undefined}
            tabIndex={0}
            className="threads-body"
            style={{ height: tops[tops.length - 1] }}
          >
            {items.map((item) => {
              const line = lines[item.index];
              if (!line) return null;
              const style = { transform: `translateY(${tops[item.index]}px)` };
              if ("head" in line) return <div key={item.key} role="presentation" className="threads-group" style={style}>{line.head}</div>;
              const { thread } = line;
              return (
                <div key={item.key} role="presentation" className="threads-item" style={style}>
                  <ThreadRow
                    thread={thread}
                    accounts={accounts}
                    place={place}
                    mixed={mixed}
                    open={thread.id === threadId && !checked.size}
                    checked={checked.has(thread.id)}
                    cursor={thread.id === cursorId}
                    busy={!!snooze?.ids.includes(thread.id) || !!menu?.ids.includes(thread.id)}
                    onPress={onPress}
                    onMenu={onMenu}
                    onSnooze={onSnooze}
                  />
                </div>
              );
            })}
          </div>
        ) : current && status === "error" ? (
          <EmptyState tone="error" icon={<Envelope state="torn" />} title="Mail could not be loaded" text={error} action={<Button onClick={() => void load()}>Try again</Button>} />
        ) : ready ? (
          <NoThreads query={query} place={place} />
        ) : (
          <Skeleton />
        )}
        {rows.length > 0 && loadingMore && <div className="threads-more"><Spinner label="Loading older mail" /></div>}
        {rows.length > 0 && moreError && (
          <div className="threads-more" role="alert">
            <span className="truncate">{moreError}</span>
            <Button size="s" onClick={() => void loadMoreThreads(query)}>Try again</Button>
          </div>
        )}
      </div>

      {signIn && <SignInAgain account={signIn} onClose={() => setSignIn(null)} />}
      <SnoozeMenu anchor={snooze?.anchor ?? null} ids={snooze?.ids ?? []} onClose={() => setSnooze(null)} />
      <Menu
        anchor={menu?.at ?? null}
        onClose={() => setMenu(null)}
        label={menu?.move ? "Move to folder" : "Conversation actions"}
        items={
          !menu ? []
          : menu.move ? moveItems(rows.filter((t) => menu.ids.includes(t.id)), folders, query.folderId)
          : contextItems(rows.filter((t) => menu.ids.includes(t.id)), place, () => setMenu({ ...menu, move: true }))
        }
      />
    </section>
  );
}

function contextItems(rows: ThreadSummary[], place: string, move: () => void): MenuItem[] {
  if (!rows.length) return [];
  const ids = rows.map((t) => t.id);
  const act = (action: ReturnType<typeof toggleRead>) => () => void useApp.getState().act(ids, action);
  const away = ["archive", "spam", "trash"].includes(place);
  const read = toggleRead(rows).kind === "read";
  const star = toggleStar(rows).kind === "star";
  const items: MenuItem[] = [
    { label: read ? "Mark as read" : "Mark as unread", hint: "U", icon: read ? <MailOpen size={15} /> : <Mail size={15} />, run: act(toggleRead(rows)) },
    { label: star ? "Star" : "Remove star", hint: "S", icon: star ? <Star size={15} /> : <StarOff size={15} />, run: act(toggleStar(rows)) },
    { label: "Select", hint: "X", icon: <SquareCheck size={15} />, run: () => setChecked([...useThreads.getState().checked, ...ids]) },
    "separator",
  ];
  if (place === "snoozed") items.push({ label: "Unsnooze", icon: <Clock size={15} />, run: act({ kind: "unsnooze" }) });
  if (away) items.push({ label: "Move to inbox", icon: <Inbox size={15} />, run: act({ kind: "inbox" }) });
  else items.push({ label: "Archive", hint: "E", icon: <Archive size={15} />, run: act({ kind: "archive" }) });
  items.push({ label: "Move to folder", icon: <FolderInput size={15} />, stay: true, run: move });
  if (place !== "spam") items.push({ label: "Mark as spam", icon: <OctagonAlert size={15} />, run: act({ kind: "spam" }) });
  if (place !== "trash") items.push({ label: "Move to trash", hint: "#", danger: true, icon: <Trash2 size={15} />, run: act({ kind: "trash" }) });
  return items;
}

const EMPTY: Record<string, [title: string, text?: string]> = {
  inbox: ["The inbox is empty", "New mail shows up here."],
  starred: ["Nothing starred", "Press S on a conversation to keep it here."],
  snoozed: ["Nothing snoozed", "Snoozed mail waits here and returns to the inbox on time."],
  sent: ["Nothing sent yet"],
  archive: ["The archive is empty"],
  spam: ["No spam"],
  trash: ["The trash is empty"],
};

function NoThreads({ query, place }: { query: ThreadQuery; place: string }) {
  const firstSync = useApp((s) => s.accounts.some((a) => a.status === "syncing" && a.lastSync === null && (query.accountId == null || a.id === query.accountId)));
  const { show } = useApp.getState();
  if (query.search) return <EmptyState icon={<Envelope state="search" />} title="No results" text={`Nothing matches ${query.search}`} />;
  if (query.unreadOnly) {
    return <EmptyState icon={<Envelope state="empty" />} title="No unread mail" action={<Button onClick={() => show({ ...query, unreadOnly: false })}>Show all mail</Button>} />;
  }
  if (firstSync) return <EmptyState icon={<Spinner size={18} />} title="Fetching mail" text="The first sync can take a few minutes." />;
  if (query.category) return <EmptyState title="Nothing in this category" />;
  const [title, text] = EMPTY[place] ?? ["This folder is empty"];
  return <EmptyState icon={<Envelope state="empty" />} title={title} text={text} />;
}

function Skeleton() {
  return (
    <div className="threads-skeleton" role="status" aria-label="Loading mail">
      {Array.from({ length: 9 }, (_, i) => (
        <div key={i} className="skeleton-row">
          <span style={{ width: `${34 + ((i * 17) % 22)}%` }} />
          <span style={{ width: `${58 + ((i * 23) % 30)}%` }} />
          <span style={{ width: `${70 + ((i * 11) % 24)}%` }} />
        </div>
      ))}
    </div>
  );
}
