import { Search } from "lucide-react";
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { Spinner } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import { addressName, fullTime, shortTime } from "../../lib/format";
import { useLayer } from "../../lib/layers";
import { useThreads, visibleThreads } from "../../lib/threads";
import type { ThreadSummary } from "../../lib/types";
import { buildCommands, type Command } from "./commands";
import { match } from "./fuzzy";
import "./palette.css";

const DEBOUNCE = 140;
const COMMANDS_SHOWN = 7;
const MAIL_SHOWN = 8;
const MAIL = "Mail found";

export function CommandPalette() {
  const open = useApp((s) => s.paletteOpen);
  return open ? <Palette /> : null;
}

type Entry =
  | { id: string; group: string; kind: "command"; command: Command; hits: number[] }
  | { id: string; group: string; kind: "search" }
  | { id: string; group: string; kind: "thread"; thread: ThreadSummary };

function Palette() {
  const app = useApp();
  const [query, setQuery] = useState("");
  const [active, setActive] = useState<string | null>(null);
  const thread = useOpenThread();
  const mail = useMailSearch(query.trim());
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const close = () => app.setPaletteOpen(false);
  useLayer(true, close);
  useFocusReturn(input);

  const commands = useMemo(() => buildCommands(app, thread), [app, thread]);
  const entries = useMemo(() => buildEntries(commands, query.trim(), mail.items), [commands, query, mail.items]);
  // The first row stays current until the arrow keys or the pointer say otherwise.
  const at = Math.max(0, entries.findIndex((e) => e.id === active));
  const current = entries[at] as Entry | undefined;

  useLayoutEffect(() => {
    if (at === 0) list.current?.scrollTo(0, 0);
    else list.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }, [at, query]);

  const run = (entry: Entry) => {
    close();
    const action =
      entry.kind === "command" ? entry.command.run
      : entry.kind === "thread" ? () => app.openThread(entry.thread.id)
      : () => app.show({ view: "all", search: query.trim() });
    // After the palette has gone and focus is back, so whatever opens next can take it.
    window.setTimeout(action);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    // Enter and the arrows belong to the input method while it is composing.
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    const step =
      event.key === "ArrowDown" || (event.ctrlKey && event.key === "n") ? 1
      : event.key === "ArrowUp" || (event.ctrlKey && event.key === "p") ? -1 : 0;
    if (step) {
      event.preventDefault();
      if (entries.length) setActive(entries[(at + step + entries.length) % entries.length].id);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (current && !event.repeat) run(current);
    } else if (event.key === "Tab") {
      // The input is the only stop. The rows are reached with the arrows.
      event.preventDefault();
    }
  };

  const groups: { name: string; from: number; entries: Entry[] }[] = [];
  entries.forEach((entry, i) => {
    const last = groups[groups.length - 1];
    if (last?.name === entry.group) last.entries.push(entry);
    else groups.push({ name: entry.group, from: i, entries: [entry] });
  });
  const found = mail.items.length;

  return createPortal(
    <div
      className="scrim palette-scrim"
      onMouseDown={(e) => {
        if (e.target !== e.currentTarget) return;
        // Otherwise the click would take the focus that closing gives back.
        e.preventDefault();
        close();
      }}
    >
      <div className="palette" role="dialog" aria-modal="true" aria-label="Commands and search" onKeyDown={onKeyDown}>
        <div className="palette-field">
          {mail.busy ? <Spinner size={14} /> : <Search size={16} strokeWidth={1.75} aria-hidden />}
          <input
            ref={input}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(null);
            }}
            role="combobox"
            aria-label="Search commands and mail"
            aria-expanded="true"
            aria-controls="palette-list"
            aria-autocomplete="list"
            aria-activedescendant={current && `palette-${current.id}`}
            placeholder="Search commands and mail"
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
          />
        </div>
        <div
          ref={list} id="palette-list" className="palette-list" role="listbox" aria-label="Commands and mail" aria-busy={mail.busy}
          // Keeps the caret in the field.
          onMouseDown={(e) => e.preventDefault()}
        >
          {groups.map((group) => (
            <div key={group.name} role="group" aria-labelledby={`palette-group-${group.from}`}>
              <div id={`palette-group-${group.from}`} className="palette-heading" role="presentation">{group.name}</div>
              {group.entries.map((entry) => (
                <div
                  key={entry.id}
                  id={`palette-${entry.id}`}
                  className="palette-row"
                  role="option"
                  aria-selected={entry === current}
                  onPointerMove={() => entry !== current && setActive(entry.id)}
                  onClick={() => run(entry)}
                >
                  <EntryRow entry={entry} query={query.trim()} />
                </div>
              ))}
            </div>
          ))}
          {mail.error && <p className="palette-note palette-error">Mail could not be searched. {mail.error}</p>}
          {mail.done && !found && !mail.error && <p className="palette-note">No mail matches this.</p>}
        </div>
        <div className="sr-only" role="status">
          {mail.done ? (mail.error ? "Mail could not be searched." : `${found} ${found === 1 ? "conversation" : "conversations"} found`) : ""}
        </div>
      </div>
    </div>,
    document.body,
  );
}

function EntryRow({ entry, query }: { entry: Entry; query: string }) {
  if (entry.kind === "search") {
    return (
      <>
        <Search size={15} strokeWidth={1.75} aria-hidden />
        <span className="palette-label truncate">Search all mail for <strong>{query}</strong></span>
      </>
    );
  }
  if (entry.kind === "thread") {
    const { thread } = entry;
    return (
      <>
        <span className="palette-dot" data-unread={thread.unread || undefined} />
        <span className="palette-from truncate">{thread.participants.map(addressName).join(", ") || "Unknown sender"}</span>
        <span className="palette-label truncate">{thread.subject.trim() || "No subject"}</span>
        <time className="palette-kbd num" title={fullTime(thread.date)}>{shortTime(thread.date)}</time>
      </>
    );
  }
  const { icon: Icon, label, detail, kbd } = entry.command;
  return (
    <>
      <Icon size={15} strokeWidth={1.75} aria-hidden />
      <span className="palette-label truncate">
        <Highlight text={label} hits={entry.hits} />
        {detail && <span className="palette-detail">{detail}</span>}
      </span>
      {kbd && <kbd className="palette-kbd">{kbd}</kbd>}
    </>
  );
}

function Highlight({ text, hits }: { text: string; hits: number[] }) {
  if (!hits.length) return text;
  const marked = new Set(hits);
  const parts: { on: boolean; text: string }[] = [];
  for (let i = 0; i < text.length; i++) {
    const last = parts[parts.length - 1];
    if (last?.on === marked.has(i)) last.text += text[i];
    else parts.push({ on: marked.has(i), text: text[i] });
  }
  return parts.map((part, i) => <Fragment key={i}>{part.on ? <strong>{part.text}</strong> : part.text}</Fragment>);
}

function buildEntries(commands: Command[], query: string, threads: ThreadSummary[]): Entry[] {
  const entry = (command: Command, hits: number[], group = command.group): Entry => ({ id: command.id, group, kind: "command", command, hits });
  if (!query) return commands.filter((c) => !c.typedOnly).map((c) => entry(c, []));
  const ranked = commands
    .flatMap((command) => {
      const found = match(query, command.label, command.keywords);
      return found ? [{ command, ...found }] : [];
    })
    .sort((a, b) => b.score - a.score)
    .slice(0, COMMANDS_SHOWN);
  return [
    ...ranked.map((r) => entry(r.command, r.hits, "Commands")),
    { id: "search", group: MAIL, kind: "search" },
    ...threads.map((thread): Entry => ({ id: `thread.${thread.id}`, group: MAIL, kind: "thread", thread })),
  ];
}

/** The open conversation with its star and unread state, which decide what can be done. */
function useOpenThread(): ThreadSummary | null {
  const id = useApp((s) => (s.screen === "mail" ? s.threadId : null));
  // The list usually has it already, so the actions are there from the first frame.
  const [thread, setThread] = useState(() => visibleThreads(useThreads.getState()).find((t) => t.id === id) ?? null);
  useEffect(() => {
    if (id == null) return;
    let current = true;
    // The reader reports a thread that cannot be loaded. Here its actions are just missing.
    call("get_thread", { id }).then((d) => current && setThread(d.thread), () => {});
    return () => {
      current = false;
    };
  }, [id]);
  return thread?.id === id ? thread : null;
}

interface MailSearch { items: ThreadSummary[]; busy: boolean; done: boolean; error: string | null }
const IDLE: MailSearch = { items: [], busy: false, done: false, error: null };

/** Searches as the query settles. An answer to an older query is thrown away, whenever it arrives. */
function useMailSearch(query: string): MailSearch {
  const [state, setState] = useState(IDLE);
  useEffect(() => {
    if (!query) {
      setState(IDLE);
      return;
    }
    let current = true;
    // Rows for the previous text stay until the new ones are here, so the list does not jump.
    setState((s) => ({ ...s, busy: true, done: false, error: null }));
    const timer = window.setTimeout(() => {
      call("list_threads", { query: { view: "all", search: query, limit: MAIL_SHOWN } }).then(
        (page) => current && setState({ items: page.items, busy: false, done: true, error: null }),
        (e) => current && setState({ items: [], busy: false, done: true, error: errorText(e) }),
      );
    }, DEBOUNCE);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query]);
  return state;
}

/** Focuses the field, and on closing gives focus back to where it was. */
function useFocusReturn(input: React.RefObject<HTMLInputElement | null>) {
  const [before] = useState(() => document.activeElement);
  // Layout effects, so this is over before anything that opens next takes the focus.
  useLayoutEffect(() => {
    input.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected && before !== document.body) before.focus();
    };
  }, [before, input]);
}
