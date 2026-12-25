import { useImperativeHandle, useRef, type Ref } from "react";
import type { Gap } from "./body";

export interface BodyHandle {
  focus(at?: number): void;
  select(start: number, end: number): void;
  /** Changes part of the text as one step that native undo can take back. */
  replace(start: number, end: number, text: string): void;
}

interface BodyEditorProps {
  value: string;
  gaps: Gap[];
  readOnly: boolean;
  onChange: (text: string) => void;
  ref: Ref<BodyHandle>;
}

/**
 * A plain textarea, so spelling, input methods and undo are the system's own.
 * A copy of the text behind it sets the height and carries the gap highlights.
 */
export function BodyEditor({ value, gaps, readOnly, onChange, ref }: BodyEditorProps) {
  const area = useRef<HTMLTextAreaElement>(null);

  useImperativeHandle(ref, () => ({
    focus(at) {
      area.current!.focus();
      if (at !== undefined) area.current!.setSelectionRange(at, at);
    },
    select(start, end) {
      area.current!.focus();
      area.current!.setSelectionRange(start, end);
    },
    replace(start, end, text) {
      const el = area.current!;
      const focused = document.activeElement;
      const locked = el.readOnly;
      // Where the cursor ends up: it moves with the text around it.
      const move = (at: number) => (at <= start ? at : at >= end ? at + text.length - (end - start) : start + Math.min(at - start, text.length));
      const [from, to] = [move(el.selectionStart), move(el.selectionEnd)];
      el.readOnly = false;
      const scroller = el.closest(".compose-scroll")!;
      const { scrollTop } = scroller;
      el.focus({ preventScroll: true });
      el.setSelectionRange(start, end);
      const done = text ? document.execCommand("insertText", false, text) : start === end || document.execCommand("delete");
      if (!done) {
        el.setRangeText(text, start, end, "end");
        el.dispatchEvent(new InputEvent("input", { bubbles: true }));
      }
      el.setSelectionRange(from, to);
      scroller.scrollTop = scrollTop;
      el.readOnly = locked;
      if (focused instanceof HTMLElement && focused !== el) focused.focus({ preventScroll: true });
    },
  }), []);

  const parts = [];
  let at = 0;
  for (const gap of gaps) {
    parts.push(value.slice(at, gap.start), <mark key={gap.start}>{gap.text}</mark>);
    at = gap.end;
  }
  // The extra character keeps a last empty line its full height.
  parts.push(`${value.slice(at)}\u200b`);

  return (
    <div className="compose-body">
      <div className="compose-body-copy" aria-hidden>{parts}</div>
      <textarea
        ref={area}
        aria-label="Message"
        spellCheck
        defaultValue={value}
        readOnly={readOnly}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}
