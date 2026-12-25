import { FileText, Trash2, TriangleAlert } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Button, EmptyState, IconButton } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import { fullTime, shortTime } from "../../lib/format";
import type { Draft } from "../../lib/types";
import { useDock } from "./dock";
import { MessageLine } from "./MessageLine";
import { discardOpen } from "./session";
import "./views.css";

export function DraftsView() {
  const mailVersion = useApp((s) => s.mailVersion);
  const compose = useApp((s) => s.compose);
  const draftsVersion = useDock((s) => s.draftsVersion);
  const [drafts, setDrafts] = useState<Draft[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const list = useRef<HTMLUListElement>(null);

  useEffect(() => {
    let current = true;
    call("list_drafts", {}).then(
      (all) => {
        if (!current) return;
        setDrafts(all.sort((a, b) => b.updatedAt - a.updatedAt));
        setError(null);
      },
      (e) => current && setError(errorText(e)),
    );
    return () => {
      current = false;
    };
  }, [mailVersion, draftsVersion, attempt]);

  const remove = async (draft: Draft) => {
    const app = useApp.getState();
    setDrafts((all) => all?.filter((d) => d.id !== draft.id) ?? null);
    try {
      const latest = await discardOpen(draft.id);
      if (!latest) await call("delete_draft", { id: draft.id });
      app.toast({
        text: "Draft deleted",
        action: {
          label: "Undo",
          run: async () => {
            try {
              await call("save_draft", { draft: { ...(latest ?? draft), id: 0 } });
              useDock.getState().draftsChanged();
            } catch (e) {
              app.fail(e);
            }
          },
        },
      });
    } catch (e) {
      app.fail(e);
    }
    useDock.getState().draftsChanged();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    const rows = [...list.current!.querySelectorAll<HTMLElement>(".line-open")];
    const at = rows.indexOf(document.activeElement as HTMLElement);
    if (at < 0 || event.metaKey || event.ctrlKey) return;
    if (event.key === "ArrowDown" || event.key === "j") rows[at + 1]?.focus();
    else if (event.key === "ArrowUp" || event.key === "k") rows[at - 1]?.focus();
    else if (event.key === "Backspace" || event.key === "Delete") {
      void remove(drafts![at]);
      requestAnimationFrame(() => {
        const left = list.current?.querySelectorAll<HTMLElement>(".line-open");
        left?.[Math.min(at, left.length - 1)]?.focus();
      });
    } else return;
    event.preventDefault();
    event.stopPropagation();
  };

  return (
    <section className="mailbox" aria-labelledby="drafts-title">
      <header className="mailbox-head" data-tauri-drag-region>
        <h1 id="drafts-title">Drafts</h1>
        {!!drafts?.length && <span className="num">{drafts.length}</span>}
      </header>
      {error && !drafts ? (
        <EmptyState
          tone="error"
          icon={<TriangleAlert size={24} strokeWidth={1.5} />}
          title="Could not load your drafts"
          text={error}
          action={<Button onClick={() => setAttempt((n) => n + 1)}>Try again</Button>}
        />
      ) : !drafts ? null : !drafts.length ? (
        <EmptyState
          icon={<FileText size={24} strokeWidth={1.5} />}
          title="No drafts"
          text="Messages you start and close are kept here."
          action={<Button onClick={() => compose()}>New message</Button>}
        />
      ) : (
        <ul ref={list} className="mailbox-list" onKeyDown={onKeyDown}>
          {drafts.map((draft) => (
            <li key={draft.id} className="line">
              <button type="button" className="line-open" onClick={() => compose(draft)}>
                <MessageLine draft={draft} />
                <time className="line-time num" title={fullTime(draft.updatedAt)}>{shortTime(draft.updatedAt)}</time>
              </button>
              <IconButton size="s" label="Delete draft" onClick={() => void remove(draft)}><Trash2 size={14} /></IconButton>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
