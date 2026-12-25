import { AlarmClock, Clock, Star, TriangleAlert } from "lucide-react";
import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Button, EmptyState } from "../../components";
import { errorText, on } from "../../lib/api";
import { useApp } from "../../lib/app";
import { addressName, fullTime, futureTime, nowSeconds, shortTime } from "../../lib/format";
import type { Account, OutboxItem, ThreadSummary } from "../../lib/types";
import { endOfToday, loadActions, loadToday, type ThreadActions, type TodayData } from "./load";
import "./today.css";

const longDate = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long" });

/** The last page, so coming back to Today does not flash a skeleton. */
let kept: { data: TodayData; actions: ThreadActions[] } | null = null;

export function Today() {
  const mailVersion = useApp((s) => s.mailVersion);
  const accounts = useApp((s) => s.accounts);
  const unreadCount = useApp((s) => s.folders.reduce((n, f) => (f.role === "inbox" ? n + f.unread : n), 0));
  const [data, setData] = useState(kept?.data ?? null);
  const [actions, setActions] = useState(kept?.actions ?? []);
  const [error, setError] = useState<string | null>(null);
  const [changes, setChanges] = useState(0);
  const [loading, setLoading] = useState(true);
  const now = useMinute();
  const midnight = endOfToday(new Date(now * 1000));
  const scroller = useRef<HTMLDivElement>(null);
  const reload = () => setChanges((n) => n + 1);

  useEffect(() => on("outbox:changed", () => setChanges((n) => n + 1)), []);
  useEffect(() => {
    let current = true;
    setLoading(true);
    loadToday()
      .then(async (next) => {
        if (!current) return;
        setData(next);
        setError(null);
        setLoading(false);
        const found = await loadActions(next);
        if (!current) return;
        setActions(found);
        kept = { data: next, actions: found };
      })
      .catch((e) => {
        if (!current) return;
        setError(errorText(e));
        setLoading(false);
      });
    return () => {
      current = false;
    };
  }, [mailVersion, changes, midnight]);

  /** Arrow keys walk through every row on the page. */
  const onKeyDown = (event: KeyboardEvent) => {
    if ((event.key !== "ArrowDown" && event.key !== "ArrowUp") || event.metaKey || event.altKey || event.ctrlKey) return;
    const rows = [...scroller.current!.querySelectorAll<HTMLElement>(".today-row")];
    const at = rows.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    event.preventDefault();
    event.stopPropagation();
    rows[at + (event.key === "ArrowDown" ? 1 : -1)]?.focus();
  };

  return (
    <section className="today" aria-labelledby="today-title">
      <header className="today-head" data-tauri-drag-region>
        <h1 id="today-title">Today</h1>
        <span className="today-date" data-tauri-drag-region>{longDate.format(now * 1000)}</span>
      </header>
      <div className="today-scroll" ref={scroller} onKeyDown={onKeyDown} aria-busy={loading}>
        {data ? (
          <Page
            data={data} actions={actions} accounts={accounts} unreadCount={unreadCount} now={now}
            error={error ?? data.error} onRetry={reload} retrying={loading}
          />
        ) : error ? (
          <EmptyState
            tone="error"
            icon={<TriangleAlert size={24} strokeWidth={1.5} />}
            title="Could not load today"
            text={error}
            action={<Button onClick={reload} busy={loading}>Try again</Button>}
          />
        ) : (
          <Skeleton />
        )}
      </div>
    </section>
  );
}

interface PageProps {
  data: TodayData; actions: ThreadActions[]; accounts: Account[]; unreadCount: number; now: number;
  error: string | null; onRetry: () => void; retrying: boolean;
}

function Page({ data, actions, accounts, unreadCount, now, error, onRetry, retrying }: PageProps) {
  const { show, go, openSettings } = useApp.getState();
  const failed = data.outbox.filter((o) => o.lastError);
  const scheduled = data.outbox.filter((o) => !o.lastError);
  const blocked = accounts.filter((a) => a.status === "auth" || a.status === "error");
  const attention = failed.length + blocked.length > 0;
  const aside = data.returning.length + scheduled.length + data.starred.length > 0;
  const noUnread = !data.important.length && !data.unread.length;
  const row = (thread: ThreadSummary) => <ThreadRow key={thread.id} thread={thread} accounts={accounts} />;

  return (
    <div className="today-page" data-aside={aside || undefined}>
      {error && (
        <div className="today-notice" role="alert">
          <span className="selectable">Some of this page could not be loaded. {error}</span>
          <Button size="s" onClick={onRetry} busy={retrying}>Try again</Button>
        </div>
      )}
      {attention && (
        <Section title="Needs attention" className="today-wide">
          {failed.map((item) => (
            <Row key={`o${item.id}`} icon={<TriangleAlert size={14} />} tone="danger" onOpen={() => go("outbox")}
              title={`Not sent: ${item.draft.subject.trim() || "No subject"}`} text={`${recipients(item)}. ${item.lastError}`} />
          ))}
          {blocked.map((account) => (
            <Row key={`a${account.id}`} icon={<TriangleAlert size={14} />} tone="danger" onOpen={() => openSettings("accounts")}
              title={account.status === "auth" ? `Sign in to ${account.email} again` : `${account.email} is not syncing`}
              text={account.lastError ?? "New mail is not arriving."} />
          ))}
        </Section>
      )}

      <div className="today-main">
        {noUnread ? (
          <Section title="Unread">
            <li className="today-none">No unread mail in your inbox.</li>
          </Section>
        ) : (
          <>
            {data.important.length > 0 && <Section title="Important and unread">{data.important.map(row)}</Section>}
            {data.unread.length > 0 && (
              <Section title={data.important.length ? "Other unread" : "Unread"}>{data.unread.map(row)}</Section>
            )}
            {data.moreUnread && (
              <button type="button" className="today-more" onClick={() => show({ view: "inbox", unreadOnly: true })}>
                {unreadCount > 0 ? `Show all ${unreadCount} unread` : "Show all unread"}
              </button>
            )}
          </>
        )}
        {actions.length > 0 && (
          <Section title="Action items" hint="From summaries written by a connected app">
            {actions.flatMap(({ thread, actions: items }) =>
              items.map((item, i) => (
                <Row key={`${thread.id}.${i}`} onOpen={() => useApp.getState().openThread(thread.id)}
                  title={item.text} wrap text={[item.owner, thread.subject.trim() || "No subject"].filter(Boolean).join(", ")}
                  end={item.due && <span className="today-due">{item.due}</span>} />
              )),
            )}
          </Section>
        )}
      </div>

      {aside && (
        <div className="today-aside">
          {data.returning.length > 0 && (
            <Section title="Back today">
              {data.returning.map((thread) => (
                <Row key={thread.id} icon={<AlarmClock size={14} />} onOpen={() => useApp.getState().openThread(thread.id)}
                  title={thread.subject.trim() || "No subject"} text={senders(thread)}
                  end={<Time at={thread.snoozedUntil!} text={thread.snoozedUntil! <= now ? "Now" : shortTime(thread.snoozedUntil!)} />} />
              ))}
            </Section>
          )}
          {scheduled.length > 0 && (
            <Section title="Waiting to send">
              {scheduled.map((item) => (
                <Row key={item.id} icon={<Clock size={14} />} onOpen={() => go("outbox")}
                  title={item.draft.subject.trim() || "No subject"} text={recipients(item)}
                  end={<Time at={item.sendAt} text={sendTime(item.sendAt, now)} />} />
              ))}
            </Section>
          )}
          {data.starred.length > 0 && (
            <Section title="Starred">
              {data.starred.map((thread) => (
                <Row key={thread.id} icon={<Star size={14} fill="currentColor" />} tone="star"
                  onOpen={() => useApp.getState().openThread(thread.id)}
                  title={thread.subject.trim() || "No subject"} text={senders(thread)}
                  end={<Time at={thread.date} text={shortTime(thread.date)} />} />
              ))}
              {data.moreStarred && (
                <li><button type="button" className="today-more" onClick={() => show({ view: "starred" })}>Show all starred</button></li>
              )}
            </Section>
          )}
        </div>
      )}
    </div>
  );
}

function Section({ title, hint, className = "", children }: { title: string; hint?: string; className?: string; children: ReactNode }) {
  const id = useId();
  return (
    <section className={`today-section ${className}`} aria-labelledby={id}>
      <div className="today-section-head">
        <h2 id={id}>{title}</h2>
        {hint && <span>{hint}</span>}
      </div>
      <ul>{children}</ul>
    </section>
  );
}

function ThreadRow({ thread, accounts }: { thread: ThreadSummary; accounts: Account[] }) {
  const account = accounts.length > 1 ? accounts.find((a) => a.id === thread.accountId) : undefined;
  return (
    <li>
      <button type="button" className="today-row today-thread" onClick={() => useApp.getState().openThread(thread.id)}>
        <span className="today-mark" style={account && { background: account.color }} title={account?.email} />
        <span className="today-from truncate">{senders(thread)}</span>
        <span className="today-subject truncate">
          <span className="today-title">{thread.subject.trim() || "No subject"}</span>
          <span className="today-text">{thread.gist ?? thread.snippet}</span>
        </span>
        <Time at={thread.date} text={shortTime(thread.date)} />
      </button>
    </li>
  );
}

interface RowProps {
  title: string; text: string; end?: ReactNode; icon?: ReactNode; tone?: "danger" | "star";
  /** Let a long title take several lines. */
  wrap?: boolean;
  onOpen: () => void;
}
function Row({ title, text, end, icon, tone, wrap, onOpen }: RowProps) {
  return (
    <li>
      <button type="button" className="today-row" onClick={onOpen}>
        {icon && <span className="today-icon" data-tone={tone} aria-hidden>{icon}</span>}
        <span className="today-lines">
          <span className={wrap ? "today-title" : "today-title truncate"}>{title}</span>
          <span className="today-text truncate">{text}</span>
        </span>
        {end}
      </button>
    </li>
  );
}

const Time = ({ at, text }: { at: number; text: string }) => (
  <time className="today-time num" dateTime={new Date(at * 1000).toISOString()} title={fullTime(at)}>{text}</time>
);

function Skeleton() {
  return (
    <div className="today-page" role="status" aria-label="Loading today">
      <div className="today-main today-skeleton" aria-hidden>
        {Array.from({ length: 8 }, (_, i) => <span key={i} style={{ width: `${88 - ((i * 17) % 40)}%` }} />)}
      </div>
    </div>
  );
}

const senders = (thread: ThreadSummary) => thread.participants.map(addressName).join(", ") || "Unknown sender";

function recipients({ draft }: OutboxItem): string {
  const all = [...draft.to, ...draft.cc, ...draft.bcc];
  if (!all.length) return "No recipients";
  return `To ${addressName(all[0])}${all.length > 1 ? ` and ${all.length - 1} more` : ""}`;
}

function sendTime(at: number, now: number): string {
  if (at <= now + 60) return "Sending";
  return at < endOfToday(new Date(now * 1000)) ? shortTime(at) : futureTime(at);
}

/** The current time, updated every half minute. */
function useMinute(): number {
  const [now, setNow] = useState(nowSeconds);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(nowSeconds()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  return now;
}
