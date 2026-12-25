import { ChevronsUpDown, Maximize2, Minimize2, Minus, Paperclip, Trash2, TriangleAlert, X } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Button, Dialog, IconButton } from "../../components";
import { pickFiles } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { Composer } from "../../lib/app-types";
import { nowSeconds } from "../../lib/format";
import { useLayer } from "../../lib/layers";
import type { Address, Draft } from "../../lib/types";
import { BodyEditor, type BodyHandle } from "./BodyEditor";
import { findGaps, mentionsAttachment, ownRanges, ownText, swapSignature } from "./body";
import { useDock, type Size } from "./dock";
import { RecipientField, type RecipientHandle } from "./RecipientField";
import { isValidEmail } from "./recipients";
import { announceSend } from "./send";
import { SendButton } from "./SendButton";
import { sessionFor, useSession } from "./session";

type Field = "to" | "cc" | "bcc";
const FIELDS: { field: Field; label: string }[] = [
  { field: "to", label: "To" }, { field: "cc", label: "Cc" }, { field: "bcc", label: "Bcc" },
];

type Question = { kind: "discard" } | { kind: "send"; sendAt: number | null; warnings: string[] };

const fileName = (path: string) => path.split(/[/\\]/).pop() || path;
const listed = (items: string[]) => items.slice(0, 3).join(", ") + (items.length > 3 ? ` and ${items.length - 3} more` : "");

export function Editor({ composer, size, width }: { composer: Composer; size: Size; width: number }) {
  const { key } = composer;
  const session = sessionFor(composer);
  const { draft, save, error, busy, conflict } = useSession(session);
  const accounts = useApp((s) => s.accounts);
  const setSize = useDock((s) => s.setSize);

  const account = accounts.find((a) => a.id === draft.accountId);
  const signature = account?.signature ?? "";
  const gaps = findGaps(draft.body, ownRanges(draft.body, signature));

  const [shown, setShown] = useState({ cc: draft.cc.length > 0, bcc: draft.bcc.length > 0 });
  const [problem, setProblem] = useState<string | null>(null);
  const [question, setQuestion] = useState<Question | null>(null);

  const root = useRef<HTMLElement>(null);
  const title = useRef<HTMLButtonElement>(null);
  const subject = useRef<HTMLInputElement>(null);
  const body = useRef<BodyHandle>(null);
  const fields = useRef<Partial<Record<Field, RecipientHandle | null>>>({});
  const lastFocus = useRef<HTMLElement | null>(null);
  const large = size === "large";
  const min = size === "min";

  const focusStart = () => {
    if (!session.state.draft.to.length) fields.current.to?.focus();
    else body.current?.focus(0);
  };
  const commit = () => FIELDS.forEach(({ field }) => fields.current[field]?.commit());

  // A new editor takes the keyboard. So does one brought back from a tab.
  const wasMin = useRef<boolean | null>(null);
  useEffect(() => {
    if (min) {
      if (wasMin.current === false) void session.flush();
    } else if (wasMin.current !== false) {
      if (lastFocus.current?.isConnected) lastFocus.current.focus();
      else focusStart();
    }
    wasMin.current = min;
  }, [min]);

  useEffect(() => {
    setSize(key, useDock.getState().sizes[key] ?? "open");
    session.check();
    const onFocus = (event: Event) => {
      if ((event as CustomEvent<string>).detail !== key) return;
      if (useDock.getState().sizes[key] !== "large") setSize(key, "open");
      lastFocus.current?.focus();
    };
    window.addEventListener("opentelex:composer", onFocus);
    return () => window.removeEventListener("opentelex:composer", onFocus);
  }, [key]);

  useLayer(large, () => setSize(key, "open"));

  const minimise = () => {
    commit();
    setSize(key, "min");
    // The field that had the keyboard is hidden now.
    requestAnimationFrame(() => title.current?.focus());
  };

  const leave = () => useApp.getState().closeComposer(key);
  const close = async () => {
    commit();
    if (await session.close()) leave();
    else if (min) setSize(key, "open");
  };
  const discard = async () => {
    setQuestion(null);
    if (await session.discard()) leave();
  };

  const requestSend = (sendAt: number | null) => {
    if (session.state.busy) return;
    commit();
    const now = session.state.draft;
    const refuse = (text: string, field?: Field) => {
      setProblem(text);
      if (field) fields.current[field]?.focus();
    };
    if (!accounts.some((a) => a.id === now.accountId)) return refuse("Choose an account to send from.");
    const wrong = FIELDS.flatMap(({ field }) => now[field].filter((a) => !isValidEmail(a.email)).map((a) => ({ field, email: a.email })));
    if (wrong.length) {
      const names = listed(wrong.map((w) => w.email));
      return refuse(wrong.length === 1 ? `${names} is not a valid address. Correct or remove it to send.` : `These addresses are not valid: ${names}.`, wrong[0].field);
    }
    if (!now.to.length && !now.cc.length && !now.bcc.length) return refuse("Add at least one recipient.", "to");
    setProblem(null);

    const own = ownText(now.body, signature);
    const left = [...findGaps(now.subject), ...findGaps(own)].map((g) => g.text);
    const warnings = [];
    if (left.length) warnings.push(`${left.length === 1 ? "A gap is" : `${left.length} gaps are`} still to be filled in: ${listed(left)}.`);
    if (!now.subject.trim()) warnings.push("The subject is empty.");
    if (!now.attachments.length && mentionsAttachment(`${now.subject}\n${own}`)) warnings.push("The text mentions an attachment, but nothing is attached.");
    if (warnings.length) setQuestion({ kind: "send", sendAt, warnings });
    else void send(sendAt);
  };

  const send = async (sendAt: number | null) => {
    setQuestion(null);
    if (sendAt !== null && sendAt <= nowSeconds()) return setProblem("That time has passed. Pick another one.");
    const item = await session.send(sendAt);
    if (!item) return;
    leave();
    announceSend(item, sendAt !== null, size);
  };

  const keepEditing = () => {
    setQuestion(null);
    // After the dialog has given the focus back.
    if (question?.kind === "send") {
      requestAnimationFrame(() => {
        if (gaps.length) body.current?.select(gaps[0].start, gaps[0].end);
        else if (!draft.subject.trim()) subject.current?.focus();
        else body.current?.focus();
      });
    }
  };

  const attach = async () => {
    try {
      const paths = await pickFiles();
      const { attachments } = session.state.draft;
      const added = [...new Set(paths)].filter((path) => !attachments.includes(path));
      if (added.length) session.update({ attachments: [...attachments, ...added] });
    } catch (e) {
      useApp.getState().fail(e);
    }
  };

  const changeAccount = (accountId: number) => {
    const next = accounts.find((a) => a.id === accountId);
    if (!next) return;
    const swap = swapSignature(session.state.draft.body, signature, next.signature);
    setProblem(null);
    session.update({ accountId });
    if (swap) body.current?.replace(swap.start, swap.end, swap.text);
  };

  const useStored = (stored: Draft) => {
    body.current?.replace(0, session.state.draft.body.length, stored.body);
    session.takeStored(stored);
    setShown({ cc: stored.cc.length > 0, bcc: stored.bcc.length > 0 });
  };

  const onKeyDown = (event: KeyboardEvent) => {
    // Dialogs and menus are elsewhere in the page but bubble through here.
    if (!root.current!.contains(event.target as Node) || event.nativeEvent.isComposing) return;
    const command = event.metaKey || event.ctrlKey;
    if (command && event.key === "Enter") {
      event.preventDefault();
      if (!event.repeat && !min) requestSend(null);
    } else if (event.key === "Escape" && !min) {
      event.preventDefault();
      minimise();
    }
    // Plain keys must not reach the mail shortcuts.
    if (!command) event.stopPropagation();
  };

  const name = draft.subject.trim() || "New message";
  const notice = problem ?? (conflict ? null : error);
  const status = conflict ? "" : save === "saving" ? "Saving" : save === "saved" ? "Saved" : "";

  return (
    <section
      ref={root}
      className="composer"
      data-size={size}
      style={size === "open" ? { width } : undefined}
      role="dialog"
      aria-label={name}
      onKeyDown={onKeyDown}
      onFocus={(event) => {
        if (!root.current!.contains(event.target)) return;
        if (event.target.matches("input, textarea")) lastFocus.current = event.target;
        const { recent } = useDock.getState();
        if (!min && recent.at(-1) !== key) setSize(key, size);
      }}
    >
      <header className="composer-head">
        <button
          ref={title}
          type="button"
          className="composer-title"
          aria-expanded={!min}
          title={min ? name : undefined}
          onClick={() => (min ? setSize(key, "open") : minimise())}
        >
          {min && (conflict || error) && <TriangleAlert size={13} aria-label="Needs attention" />}
          <span className="truncate">{name}</span>
        </button>
        {!min && (
          <>
            <IconButton size="s" label="Minimise" kbd="esc" onClick={minimise}><Minus size={14} /></IconButton>
            <IconButton size="s" label={large ? "Make smaller" : "Make larger"} onClick={() => setSize(key, large ? "open" : "large")}>
              {large ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </IconButton>
          </>
        )}
        <IconButton size="s" label="Save and close" onClick={() => void close()}><X size={14} /></IconButton>
      </header>

      <div className="composer-main" hidden={min}>
        {conflict && (
          <div className="composer-note" role="alert">
            <p>{conflict.kind === "changed" ? "This draft was changed outside this window." : "This draft was deleted or sent outside this window."}</p>
            {conflict.kind === "changed" ? (
              <>
                <Button size="s" onClick={() => useStored(conflict.stored)}>Use the other version</Button>
                <Button size="s" onClick={() => session.keepMine()}>Keep mine</Button>
              </>
            ) : (
              <>
                <Button size="s" onClick={() => session.keepMine()}>Save as a new draft</Button>
                <Button size="s" onClick={() => { session.end(); leave(); }}>Close</Button>
              </>
            )}
          </div>
        )}

        {draft.formatted && !conflict && (
          <p className="composer-plain">This draft was formatted in another mail app. Changing the text here makes it plain text.</p>
        )}

        {(accounts.length > 1 || !account) && (
          <div className="compose-row">
            <label className="compose-label" htmlFor={`${key}-from`}>From</label>
            <select id={`${key}-from`} value={account ? draft.accountId : ""} disabled={busy} onChange={(event) => changeAccount(Number(event.target.value))}>
              {!account && <option value="" disabled>Choose an account</option>}
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>{a.displayName ? `${a.displayName} <${a.email}>` : a.email}</option>
              ))}
            </select>
            <ChevronsUpDown className="compose-picker" size={12} aria-hidden />
          </div>
        )}

        {FIELDS.filter(({ field }) => field === "to" || shown[field] || draft[field].length > 0).map(({ field, label }) => (
          <RecipientField
            key={field}
            ref={(handle) => { fields.current[field] = handle; }}
            label={label}
            value={draft[field]}
            readOnly={busy}
            // Past the Cc and Bcc buttons. Shift+Tab from the next field still reaches them.
            onTab={field === "to" ? () => (fields.current.cc ?? fields.current.bcc ?? subject.current)?.focus() : undefined}
            onChange={(value: Address[]) => {
              setProblem(null);
              session.update({ [field]: value });
            }}
          >
            {field === "to" && (["cc", "bcc"] as const).filter((f) => !shown[f] && !draft[f].length).map((f) => (
              <button
                key={f}
                type="button"
                className="compose-add"
                aria-label={`Add ${f === "cc" ? "Cc" : "Bcc"}`}
                onClick={() => {
                  setShown((s) => ({ ...s, [f]: true }));
                  requestAnimationFrame(() => fields.current[f]?.focus());
                }}
              >
                {f === "cc" ? "Cc" : "Bcc"}
              </button>
            ))}
          </RecipientField>
        ))}

        <div className="compose-row">
          <input
            ref={subject}
            className="compose-subject"
            aria-label="Subject"
            placeholder="Subject"
            value={draft.subject}
            readOnly={busy}
            onChange={(event) => session.update({ subject: event.target.value })}
            onKeyDown={(event) => {
              if (event.key !== "Enter" || event.metaKey || event.ctrlKey || event.nativeEvent.isComposing) return;
              event.preventDefault();
              body.current?.focus(0);
            }}
          />
        </div>

        <div className="compose-scroll">
          <BodyEditor ref={body} value={draft.body} gaps={gaps} readOnly={busy} onChange={(text) => session.update({ body: text })} />
        </div>

        {draft.attachments.length > 0 && (
          <ul className="compose-files" aria-label="Attachments">
            {draft.attachments.map((path) => (
              <li key={path} className="chip" title={path}>
                <Paperclip size={12} aria-hidden />
                <span className="truncate">{fileName(path)}</span>
                <button
                  type="button"
                  className="chip-x"
                  aria-label={`Remove ${fileName(path)}`}
                  disabled={busy}
                  onClick={() => session.update({ attachments: draft.attachments.filter((p) => p !== path) })}
                >
                  <X size={11} />
                </button>
              </li>
            ))}
          </ul>
        )}

        {notice && <p className="composer-error" role="alert">{notice}</p>}

        <footer className="composer-foot">
          <SendButton busy={busy} onSend={requestSend} />
          <IconButton label="Attach files" disabled={busy} onClick={() => void attach()}><Paperclip size={16} /></IconButton>
          <span className="composer-status">{status}</span>
          <IconButton
            label="Discard draft"
            disabled={busy}
            onClick={() => {
              commit();
              if (session.isEmpty()) void discard();
              else setQuestion({ kind: "discard" });
            }}
          >
            <Trash2 size={16} />
          </IconButton>
        </footer>
      </div>

      {question && (
        <Dialog
          title={question.kind === "discard" ? "Discard this draft?" : "Send this message?"}
          width={380}
          onClose={keepEditing}
          footer={
            <>
              <Button data-autofocus onClick={keepEditing}>Keep editing</Button>
              {question.kind === "discard" ? (
                <Button variant="danger" onClick={() => void discard()}>Discard</Button>
              ) : (
                <Button variant="primary" onClick={() => void send(question.sendAt)}>Send anyway</Button>
              )}
            </>
          }
        >
          {question.kind === "discard" ? (
            <p>The text will be deleted. This cannot be undone.</p>
          ) : (
            <ul className="compose-warnings">{question.warnings.map((w) => <li key={w}>{w}</li>)}</ul>
          )}
        </Dialog>
      )}
    </section>
  );
}
