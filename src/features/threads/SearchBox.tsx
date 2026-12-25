import { Search, X } from "lucide-react";
import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { Spinner } from "../../components";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { Address, ThreadQuery } from "../../lib/types";
import { FOCUS_SEARCH } from "./shortcuts";
import { placeOf } from "./targets";

const OPERATORS: [insert: string, meaning: string][] = [
  ["from:", "sender"],
  ["to:", "recipient"],
  ["subject:", "words in the subject"],
  ["has:attachment", "with files"],
  ["is:unread", "not read yet"],
  ["is:starred", "starred"],
  ["before:", "date as YYYY-MM-DD"],
  ["after:", "date as YYYY-MM-DD"],
];

interface Suggestion { insert: string; label: string; detail: string }

// Where a cleared search goes back to.
let beforeSearch: ThreadQuery | null = null;

function search(text: string) {
  const { query, show } = useApp.getState();
  const value = text.trim();
  if ((query.search ?? "") === value) return;
  if (!value) {
    show(beforeSearch ?? { view: "inbox", accountId: query.accountId });
    beforeSearch = null;
    return;
  }
  if (!query.search) beforeSearch = query;
  // Spam, trash and plain folders are searched on their own, everything else together.
  const narrow = query.folderId != null || ["spam", "trash"].includes(placeOf(query));
  show(narrow || query.search ? { ...query, category: null, search: value } : { view: "all", accountId: query.accountId, search: value });
}

/** The word being typed: everything after the last space outside quotes. */
function lastToken(text: string): string {
  return /(?:[^\s"]|"[^"]*"?)*$/.exec(text)?.[0] ?? "";
}

export function SearchBox({ busy }: { busy: boolean }) {
  const current = useApp((s) => s.query.search ?? "");
  const [text, setText] = useState(current);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [people, setPeople] = useState<Address[]>([]);
  const input = useRef<HTMLInputElement>(null);
  const sent = useRef(current);
  const timer = useRef(0);
  const listId = useId();

  // The palette and the sidebar can change the search from outside.
  useEffect(() => {
    if (current === sent.current) return;
    window.clearTimeout(timer.current);
    sent.current = current;
    setText(current);
  }, [current]);

  useEffect(() => {
    const focus = () => {
      input.current?.focus();
      input.current?.select();
    };
    window.addEventListener(FOCUS_SEARCH, focus);
    return () => {
      window.removeEventListener(FOCUS_SEARCH, focus);
      window.clearTimeout(timer.current);
    };
  }, []);

  const submit = (value: string) => {
    window.clearTimeout(timer.current);
    sent.current = value.trim();
    search(value);
  };
  const change = (value: string, wait = 180) => {
    setText(value);
    setActive(-1);
    window.clearTimeout(timer.current);
    // An operator still missing its value would match nothing.
    if (/(^|\s)(from|to|subject|before|after|has|is):$/i.test(value)) return;
    timer.current = window.setTimeout(() => submit(value), wait);
  };

  const token = lastToken(text);
  const person = /^(from|to):"?([^"]*)$/i.exec(token);
  const wanted = person?.[2] ?? null;
  useEffect(() => {
    if (!open || !wanted) return setPeople([]);
    let live = true;
    call("search_contacts", { query: wanted }).then((found) => live && setPeople(found.slice(0, 5)), () => live && setPeople([]));
    return () => {
      live = false;
    };
  }, [open, wanted]);

  const suggestions: Suggestion[] = person
    ? people
        .filter((p) => p.email !== wanted)
        .map((p) => ({ insert: `${person[1]}:${p.email}`, label: p.name || p.email, detail: p.name ? p.email : "" }))
    : OPERATORS.filter(([op]) => op.startsWith(token.toLowerCase()) && op !== token.toLowerCase()).map(([op, detail]) => ({ insert: op, label: op, detail }));
  const shown = open && suggestions.length > 0;

  const choose = (s: Suggestion) => {
    const done = !s.insert.endsWith(":");
    change(text.slice(0, text.length - token.length) + s.insert + (done ? " " : ""), 0);
    if (done) setOpen(false);
    input.current?.focus();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if ((event.key === "ArrowDown" || event.key === "ArrowUp") && suggestions.length) {
      event.preventDefault();
      setOpen(true);
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive((a) => (a + step + suggestions.length + (a < 0 && step < 0 ? 1 : 0)) % suggestions.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (shown && active >= 0) return choose(suggestions[active]);
      submit(text);
      setOpen(false);
      input.current?.blur();
    } else if (event.key === "Escape") {
      event.preventDefault();
      if (shown) return setOpen(false);
      if (text) {
        setText("");
        submit("");
      } else input.current?.blur();
    }
  };

  return (
    <div className="search" onBlur={(event) => !event.currentTarget.contains(event.relatedTarget) && setOpen(false)}>
      {busy && text ? <Spinner size={13} /> : <Search size={14} aria-hidden />}
      <input
        ref={input}
        type="text"
        role="combobox"
        aria-label="Search mail"
        aria-expanded={shown}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={shown && active >= 0 ? `${listId}-${active}` : undefined}
        autoComplete="off"
        spellCheck={false}
        placeholder="Search"
        value={text}
        onFocus={() => setOpen(true)}
        onClick={() => setOpen(true)}
        onChange={(event) => {
          setOpen(true);
          change(event.target.value);
        }}
        onKeyDown={onKeyDown}
      />
      {text && (
        <button
          type="button"
          className="search-clear"
          aria-label="Clear search"
          onClick={() => {
            setText("");
            submit("");
            input.current?.focus();
          }}
        >
          <X size={14} />
        </button>
      )}
      <ul id={listId} role="listbox" aria-label="Search suggestions" className="search-list" hidden={!shown}>
        {suggestions.map((s, i) => (
          <li
            key={s.insert}
            id={`${listId}-${i}`}
            role="option"
            aria-selected={i === active}
            onPointerDown={(event) => event.preventDefault()}
            onPointerMove={() => setActive(i)}
            onClick={() => choose(s)}
          >
            <span className="truncate">{s.label}</span>
            <span className="search-detail truncate">{s.detail}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
