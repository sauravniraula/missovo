import { Forward, Reply, ReplyAll, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Button, EmptyState, Envelope } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import { useShell } from "../../lib/shell";
import { patched, useThreads } from "../../lib/threads";
import { addressName } from "../../lib/format";
import type { Account, Message, ThreadDetail } from "../../lib/types";
import { listed } from "./Attachments";
import { useFrameFocus } from "./HtmlBody";
import { LinkLayer } from "./links";
import { MessageItem } from "./MessageItem";
import "./reader.css";
import { isOwn, replyDraft, type ReplyKind } from "./reply";
import { SummaryCard } from "./SummaryCard";
import { ThreadDrafts } from "./ThreadDrafts";
import { threadFolder, Title, Toolbar } from "./ThreadHeader";

export function Reader({ threadId }: { threadId: number | null }) {
  if (threadId === null) {
    return (
      <section className="reader" aria-label="Conversation">
        <div className="r-toolbar" data-tauri-drag-region />
        <div className="r-fill"><EmptyState icon={<Envelope state="letter" />} title="No conversation selected" text="Choose one from the list to read it here." /></div>
      </section>
    );
  }
  return <Thread key={threadId} id={threadId} />;
}

/** The thread, refetched whenever mail changes. Old contents stay until the new ones are here. */
function useThread(id: number) {
  const version = useApp((s) => s.mailVersion);
  const [detail, setDetail] = useState<ThreadDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const latest = useRef(0);

  const load = useCallback(async () => {
    const request = ++latest.current;
    try {
      const next = await call("get_thread", { id });
      if (request !== latest.current) return;
      setDetail(next);
      setError(null);
    } catch (reason) {
      if (request === latest.current) setError(errorText(reason));
    }
  }, [id]);

  useEffect(() => {
    void load();
  }, [load, version]);
  useEffect(() => () => void (latest.current = -1), []);

  // Star and unread show at once. Confirmed ones are kept until the refetch arrives.
  const pending = useThreads((s) => s.pending);
  useEffect(() => {
    const settled = pending.filter((p) => p.settled && p.ids.includes(id));
    if (settled.length) setDetail((now) => now && { ...now, thread: settled.reduce((t, p) => patched(t, p.action), now.thread) });
  }, [pending, id]);
  const thread = useMemo(
    () => detail && pending.filter((p) => p.ids.includes(id)).reduce((t, p) => patched(t, p.action), detail.thread),
    [detail, pending, id],
  );
  return { detail, thread, error, load };
}

function Thread({ id }: { id: number }) {
  const { detail, thread, error, load } = useThread(id);
  const accounts = useApp((s) => s.accounts);
  const folders = useApp((s) => s.folders);
  const asked = useShell((s) => s.askedThreadId === id);
  const always = useApp((s) => s.appSettings.loadRemoteImages) && !asked;
  const [open, setOpen] = useState<ReadonlySet<number>>(new Set());
  const [withImages, setWithImages] = useState<ReadonlySet<number>>(new Set());
  const [snoozeAnchor, setSnoozeAnchor] = useState<Element | null>(null);
  const snoozeButton = useRef<HTMLButtonElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const seen = useRef(new Set<number>());
  useFrameFocus(scroller);

  const messages = detail?.messages;
  const owed = useRef(false);
  const markRead = useCallback(() => {
    owed.current = false;
    void useApp.getState().act([id], { kind: "read" });
  }, [id]);

  // Messages seen for the first time: open what is unread, and the latest one.
  // What the reader has opened or closed since stays as it is.
  useLayoutEffect(() => {
    if (!messages) return;
    const fresh = messages.filter((m) => !seen.current.has(m.id));
    if (!fresh.length) return;
    const first = seen.current.size === 0;
    fresh.forEach((m) => seen.current.add(m.id));
    const last = messages[messages.length - 1];
    setOpen((now) => new Set([...now, ...fresh.filter((m) => m.unread || m === last).map((m) => m.id)]));
    if (!fresh.some((m) => m.unread)) return;
    // What arrives while the window is in the background is read once someone is back.
    if (useShell.getState().askedThreadId !== id && (first || document.hasFocus())) markRead();
    else owed.current = true;
  }, [messages, markRead, id]);
  useEffect(() => {
    const onFocus = () => {
      if (owed.current && useShell.getState().askedThreadId !== id) markRead();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [markRead, id]);
  // A connected app opened this one: it counts as read once the user does something here.
  useEffect(() => {
    if (!asked) return;
    const events = ["pointerdown", "keydown", "wheel"] as const;
    const onUse = () => {
      useShell.setState({ askedThreadId: null });
      if (owed.current) markRead();
    };
    events.forEach((name) => window.addEventListener(name, onUse));
    return () => events.forEach((name) => window.removeEventListener(name, onUse));
  }, [asked, markRead]);

  // A long run of older messages would push the first open one out of sight.
  const placed = useRef(false);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || placed.current || !open.size) return;
    placed.current = true;
    const first = el.querySelector(".r-msg[data-expanded]");
    const oldest = el.querySelector(".r-msg");
    if (!first || !oldest) return;
    const top = first.getBoundingClientRect().top;
    const inView = top - el.getBoundingClientRect().top;
    if (top - oldest.getBoundingClientRect().top > 220 && inView > el.clientHeight * 0.55) el.scrollTop = inView - 72;
  }, [open]);

  const reply = useCallback(async (kind: ReplyKind, message: Message) => {
    const { accounts, compose, fail } = useApp.getState();
    const draft = replyDraft(kind, message, accounts);
    if (kind === "forward") {
      const { paths, missing } = await stageFiles(message);
      if (missing) fail(missing === 1 ? "One attachment could not be added to the forwarded message." : `${missing} attachments could not be added to the forwarded message.`);
      draft.attachments = paths;
    }
    compose(draft);
  }, []);
  const last = messages?.[messages.length - 1];
  const replyLast = useCallback((kind: ReplyKind) => void (last && reply(kind, last)), [reply, last]);

  useEffect(() => {
    const onKey = (event: Event) => {
      const key = (event as CustomEvent<string>).detail;
      if (key === "reply" || key === "replyAll" || key === "forward") replyLast(key);
      else if (key === "snooze") setSnoozeAnchor(snoozeButton.current);
    };
    window.addEventListener("opentelex:key", onKey);
    return () => window.removeEventListener("opentelex:key", onKey);
  }, [replyLast]);

  if (!detail || !thread || !messages) {
    return (
      <section className="reader" aria-label="Conversation" aria-busy={!error}>
        <div className="r-toolbar" data-tauri-drag-region />
        {error
          ? <div className="r-fill"><EmptyState tone="error" icon={<Envelope state="torn" />} title="This conversation could not be opened" text={error} action={<Button onClick={() => void load()}>Try again</Button>} /></div>
          : <Skeleton />}
      </section>
    );
  }

  const folder = threadFolder(messages, folders);
  const allOpen = messages.every((m) => open.has(m.id));
  const toggle = (messageId: number) =>
    setOpen((now) => {
      const next = new Set(now);
      if (!next.delete(messageId)) next.add(messageId);
      return next;
    });

  return (
    <section className="reader" aria-label="Conversation">
      <LinkLayer>
        <Toolbar thread={thread} folder={folder} onReply={replyLast} snoozeAnchor={snoozeAnchor} setSnoozeAnchor={setSnoozeAnchor} snoozeButton={snoozeButton} />
        <div className="r-scroll" ref={scroller}>
          {error && (
            <div className="r-bar" role="status">
              <TriangleAlert size={14} aria-hidden />
              <span className="r-bar-text">This conversation could not be refreshed. {error}</span>
              <Button variant="quiet" size="s" onClick={() => void load()}>Try again</Button>
            </div>
          )}
          <Title
            thread={thread} folder={folder} count={messages.length} allOpen={allOpen}
            onToggleAll={() => setOpen(new Set(allOpen ? [] : messages.map((m) => m.id)))}
          />
          {detail.summary && <SummaryCard summary={detail.summary} />}
          <div className="r-messages">
            {messages.map((message) => (
              <MessageItem
                key={message.id}
                message={message}
                expanded={open.has(message.id)}
                onToggle={messages.length > 1 ? () => toggle(message.id) : null}
                // Images in spam only load when asked for, one message at a time.
                imagesAllowed={withImages.has(message.id) || (always && folder?.role !== "spam")}
                onLoadImages={() => setWithImages((now) => new Set(now).add(message.id))}
                onReply={reply}
                accounts={accounts}
              />
            ))}
          </div>
          <ThreadDrafts threadId={id} />
          {last && (
            <div className="r-end">
              <button type="button" className="r-reply" onClick={() => replyLast("reply")}>
                <Reply size={16} aria-hidden />
                <span className="truncate">Reply to {answerTo(last, accounts)}</span>
              </button>
              {last.to.length + last.cc.length > 1 && <Button icon={<ReplyAll size={15} />} onClick={() => replyLast("replyAll")}>Reply all</Button>}
              <Button icon={<Forward size={15} />} onClick={() => replyLast("forward")}>Forward</Button>
            </div>
          )}
        </div>
      </LinkLayer>
    </section>
  );
}

/** Who a reply to this message goes to, by name. */
function answerTo(message: Message, accounts: Account[]): string {
  const to = isOwn(message.from, accounts) ? message.to : message.replyTo.length ? message.replyTo : [message.from];
  return to.length ? addressName(to[0]) : "this message";
}

/** A draft holds paths, so the core keeps copies of forwarded attachments for as long as the draft lives. */
async function stageFiles(message: Message): Promise<{ paths: string[]; missing: number }> {
  const files = listed(message);
  const saved = await Promise.all(
    files.map(async (file) => {
      try {
        return await call("stage_attachment", { id: file.id });
      } catch (error) {
        console.error(error);
        return null;
      }
    }),
  );
  const paths = saved.filter((path) => path !== null);
  return { paths, missing: files.length - paths.length };
}

function Skeleton() {
  return (
    <div className="r-skeleton" role="status" aria-label="Opening conversation">
      <i style={{ width: "46%", height: 18 }} />
      <i style={{ width: "18%" }} />
      <div className="r-skeleton-who"><i style={{ width: 28, height: 28 }} /><i style={{ width: "30%" }} /></div>
      <i style={{ width: "82%" }} />
      <i style={{ width: "88%" }} />
      <i style={{ width: "61%" }} />
    </div>
  );
}
