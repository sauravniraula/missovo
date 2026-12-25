import { X } from "lucide-react";
import { useEffect, useId, useImperativeHandle, useRef, useState, type ClipboardEvent, type KeyboardEvent, type ReactNode, type Ref } from "react";
import { call } from "../../lib/api";
import { addressName } from "../../lib/format";
import { useLayer } from "../../lib/layers";
import type { Address } from "../../lib/types";
import { addTo, formatAddress, isValidEmail, parseAddresses } from "./recipients";

export interface RecipientHandle {
  focus(): void;
  /** Turns text still being typed into an address. */
  commit(): void;
}

interface RecipientFieldProps {
  label: string;
  value: Address[];
  onChange: (value: Address[]) => void;
  readOnly: boolean;
  /** Where Tab goes, when that is not the next control. */
  onTab?: () => void;
  /** At the end of the row. */
  children?: ReactNode;
  ref: Ref<RecipientHandle>;
}

const LIMIT = 6;

export function RecipientField({ label, value, onChange, readOnly, onTab, children, ref }: RecipientFieldProps) {
  const id = useId();
  const [text, setText] = useState("");
  const [found, setFound] = useState<{ query: string; items: Address[] }>({ query: "", items: [] });
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const chips = useRef<HTMLDivElement>(null);
  // Read by handlers that run before the next render.
  const now = useRef({ text, value });
  now.current.value = value;

  const query = text.trim();
  const items = query && found.query === query ? found.items : [];
  const open = items.length > 0;

  const type = (next: string) => {
    now.current.text = next;
    setText(next);
  };
  const add = (added: Address[]) => {
    type("");
    if (!added.length) return;
    now.current.value = addTo(now.current.value, added);
    onChange(now.current.value);
  };
  const commit = () => add(parseAddresses(now.current.text));

  useImperativeHandle(ref, () => ({ focus: () => input.current!.focus(), commit }));
  useLayer(open, () => setFound({ query: "", items: [] }));

  const search = async (q: string) => {
    const contacts = await call("search_contacts", { query: q }).catch(() => []);
    const taken = new Set(now.current.value.map((a) => a.email.toLowerCase()));
    return contacts.filter((c) => !taken.has(c.email.toLowerCase())).slice(0, LIMIT);
  };

  useEffect(() => {
    if (!query) return;
    let current = true;
    const timer = window.setTimeout(async () => {
      const contacts = await search(query);
      if (!current) return;
      setFound({ query, items: contacts });
      // A complete address is meant as typed. Anything else completes to the first match.
      setActive(isValidEmail(query) ? -1 : 0);
    }, 100);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query]);

  /** Enter or Tab: the highlighted match, or for a quick typist the match still being looked up. */
  const accept = async () => {
    if (open && active >= 0) return add([items[active]]);
    if (query.includes("@") || found.query === query) return commit();
    const [first] = await search(query);
    if (now.current.text.trim() !== query) return;
    if (first) add([first]);
    else commit();
  };

  const focusChip = (index: number) => {
    const all = chips.current!.querySelectorAll<HTMLElement>(".chip-main");
    (all[index] ?? input.current!).focus();
  };
  const remove = (index: number, focus: number | null) => {
    if (readOnly) return;
    onChange(value.filter((_, i) => i !== index));
    // The chips move up once the list has rendered.
    if (focus !== null) requestAnimationFrame(() => focusChip(focus));
  };
  const edit = (index: number) => {
    if (readOnly) return;
    commit();
    const address = now.current.value[index];
    onChange(now.current.value.filter((_, i) => i !== index));
    type(formatAddress(address));
    input.current!.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    const atStart = event.currentTarget.selectionStart === 0 && event.currentTarget.selectionEnd === 0;
    if (open && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive((active + step + items.length) % items.length);
    } else if ((event.key === "Enter" && !event.metaKey && !event.ctrlKey) || (event.key === "Tab" && !event.shiftKey && open && active >= 0)) {
      if (query) void accept();
    } else if ((event.key === "," || event.key === ";") && text.includes("@") && !/"[^"]*$/.test(text)) {
      commit();
    } else if ((event.key === "Backspace" || event.key === "ArrowLeft") && atStart && value.length) {
      focusChip(value.length - 1);
    } else if (event.key === "Tab" && !event.shiftKey && onTab) {
      onTab();
    } else return;
    event.preventDefault();
  };

  const onPaste = (event: ClipboardEvent<HTMLInputElement>) => {
    const pasted = event.clipboardData.getData("text/plain");
    if (readOnly || !/[@,;\n]/.test(pasted)) return;
    event.preventDefault();
    const { selectionStart, selectionEnd } = event.currentTarget;
    add(parseAddresses(text.slice(0, selectionStart ?? 0) + pasted + text.slice(selectionEnd ?? 0)));
  };

  const onChipKeyDown = (event: KeyboardEvent, index: number) => {
    if (event.key === "ArrowLeft") focusChip(Math.max(0, index - 1));
    else if (event.key === "ArrowRight") focusChip(index + 1);
    else if (event.key === "Backspace") remove(index, Math.max(0, index - 1));
    else if (event.key === "Delete") remove(index, index);
    else if (event.key === "Enter" && !event.metaKey && !event.ctrlKey) edit(index);
    else if (event.key === "c" && (event.metaKey || event.ctrlKey)) {
      navigator.clipboard.writeText(formatAddress(value[index])).catch(console.error);
    } else {
      // Typing carries on in the input.
      if (event.key.length === 1 && !event.metaKey && !event.ctrlKey) input.current!.focus();
      return;
    }
    event.preventDefault();
  };

  return (
    <div className="compose-row compose-recipients">
      <label className="compose-label" htmlFor={id}>{label}</label>
      <div
        ref={chips}
        className="chips"
        role="group"
        aria-label={`${label} recipients`}
        onMouseDown={(event) => {
          if (event.target !== event.currentTarget) return;
          event.preventDefault();
          input.current!.focus();
        }}
      >
        {value.map((address, index) => {
          const valid = isValidEmail(address.email);
          return (
            <span key={`${address.email}-${index}`} className="chip" data-invalid={!valid || undefined}>
              <button
                type="button"
                className="chip-main truncate"
                tabIndex={-1}
                title={valid ? formatAddress(address) : `${address.email} is not a valid address`}
                aria-label={valid ? formatAddress(address) : `${address.email}, not a valid address`}
                onKeyDown={(event) => onChipKeyDown(event, index)}
                onDoubleClick={() => edit(index)}
              >
                {addressName(address)}
              </button>
              <button
                type="button"
                className="chip-x"
                tabIndex={-1}
                aria-label={`Remove ${address.email}`}
                onClick={() => remove(index, value.length)}
              >
                <X size={11} />
              </button>
            </span>
          );
        })}
        <input
          ref={input}
          id={id}
          value={text}
          readOnly={readOnly}
          role="combobox"
          aria-expanded={open}
          aria-controls={open ? `${id}-list` : undefined}
          aria-activedescendant={open && active >= 0 ? `${id}-${active}` : undefined}
          aria-autocomplete="list"
          // Room for the text, so an empty input does not take a line of its own.
          style={{ minWidth: text ? `${text.length + 2}ch` : 4 }}
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="off"
          spellCheck={false}
          onChange={(event) => type(event.target.value)}
          onKeyDown={onKeyDown}
          onPaste={onPaste}
          onBlur={() => {
            // Switching to another window is not leaving the field.
            if (document.hasFocus()) commit();
          }}
        />
      </div>
      {children}
      {open && (
        <ul id={`${id}-list`} className="suggestions" role="listbox" aria-label="Contacts">
          {items.map((contact, index) => (
            <li
              key={contact.email}
              id={`${id}-${index}`}
              role="option"
              aria-selected={index === active}
              onPointerMove={() => setActive(index)}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => add([contact])}
            >
              <span className="truncate">{addressName(contact)}</span>
              {contact.name && <span className="suggestion-email truncate">{contact.email}</span>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
