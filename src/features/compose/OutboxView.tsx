import { Send, TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { Button, EmptyState } from "../../components";
import { call, errorText, on } from "../../lib/api";
import { useApp } from "../../lib/app";
import { fullTime, futureTime, nowSeconds } from "../../lib/format";
import type { OutboxItem } from "../../lib/types";
import { useDock } from "./dock";
import { MessageLine } from "./MessageLine";
import { reopen } from "./send";
import "./views.css";

function status(item: OutboxItem, now: number): { text: string; failed?: boolean; sending?: boolean } {
  const wait = item.sendAt - now;
  if (item.lastError) {
    return { failed: true, text: wait > 0 ? `${item.lastError} Trying again ${futureTime(item.sendAt)}.` : `Not sent. ${item.lastError}` };
  }
  if (wait <= 0) return { text: "Sending", sending: true };
  return { text: wait < 60 ? `Sends in ${wait} s` : `Sends ${futureTime(item.sendAt)}` };
}

export function OutboxView() {
  const mailVersion = useApp((s) => s.mailVersion);
  const draftsVersion = useDock((s) => s.draftsVersion);
  const [items, setItems] = useState<OutboxItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState<number[]>([]);
  const [changes, setChanges] = useState(0);
  const [now, setNow] = useState(nowSeconds);
  const reload = () => setChanges((n) => n + 1);

  useEffect(() => on("outbox:changed", reload), []);
  useEffect(() => {
    let current = true;
    call("list_outbox", {}).then(
      (all) => {
        if (!current) return;
        setItems(all.sort((a, b) => a.sendAt - b.sendAt));
        setNow(nowSeconds());
        setError(null);
      },
      (e) => current && setError(errorText(e)),
    );
    return () => {
      current = false;
    };
  }, [changes, mailVersion, draftsVersion]);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(nowSeconds()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  /** One action per message at a time, so a double click cannot send twice. */
  const run = async (item: OutboxItem, action: () => Promise<void>) => {
    if (working.includes(item.id)) return;
    setWorking((ids) => [...ids, item.id]);
    await action();
    setWorking((ids) => ids.filter((id) => id !== item.id));
    reload();
  };

  const sendNow = async (item: OutboxItem) => {
    const app = useApp.getState();
    try {
      const draft = await call("cancel_send", { id: item.id });
      try {
        await call("send_draft", { id: draft.id, sendAt: nowSeconds() });
      } catch (e) {
        // It is a draft again. Show it, so that it is not lost from sight.
        app.compose(draft);
        throw e;
      }
    } catch (e) {
      app.fail(e);
    }
  };

  return (
    <section className="mailbox" aria-labelledby="outbox-title">
      <header className="mailbox-head" data-tauri-drag-region>
        <h1 id="outbox-title">Outbox</h1>
        {!!items?.length && <span className="num">{items.length}</span>}
      </header>
      {error && !items ? (
        <EmptyState
          tone="error"
          icon={<TriangleAlert size={24} strokeWidth={1.5} />}
          title="Could not load the outbox"
          text={error}
          action={<Button onClick={reload}>Try again</Button>}
        />
      ) : !items ? null : !items.length ? (
        <EmptyState icon={<Send size={24} strokeWidth={1.5} />} title="Nothing waiting to be sent" text="Scheduled messages and any that could not be sent are listed here." />
      ) : (
        <ul className="mailbox-list">
          {items.map((item) => {
            const { text, failed, sending } = status(item, now);
            const busy = working.includes(item.id) || !!sending;
            return (
              <li key={item.id} className="line">
                <div className="line-static">
                  <MessageLine draft={item.draft} />
                  <span className="line-status num" data-failed={failed} title={fullTime(item.sendAt)}>{text}</span>
                </div>
                <Button size="s" disabled={busy} onClick={() => void run(item, () => reopen(item))}>Edit</Button>
                <Button size="s" disabled={busy} onClick={() => void run(item, () => sendNow(item))}>Send now</Button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
