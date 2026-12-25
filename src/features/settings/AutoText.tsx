import { useEffect, useRef, useState, type InputHTMLAttributes } from "react";

interface AutoTextProps extends Pick<InputHTMLAttributes<HTMLInputElement>, "id" | "placeholder" | "autoComplete" | "aria-describedby"> {
  value: string;
  /** Resolves false when the save failed. */
  onSave: (value: string) => Promise<boolean>;
  multiline?: boolean;
}

/** A text field that saves after a pause, on blur, and when it goes away. */
export function AutoText({ value, onSave, multiline, ...rest }: AutoTextProps) {
  /** Null when there is nothing typed that differs from what was last saved. */
  const [draft, setDraft] = useState<string | null>(null);
  const timer = useRef(0);
  const live = useRef({ draft, value, onSave });
  live.current = { draft, value, onSave };

  const commit = () => {
    window.clearTimeout(timer.current);
    const { draft: text, value: saved, onSave: run } = live.current;
    if (text === null) return;
    if (text === saved) return setDraft(null);
    // Keep anything typed since. Otherwise show the saved value, old or new.
    void run(text).then(() => setDraft((now) => (now === text ? null : now)));
  };
  const commitRef = useRef(commit);
  commitRef.current = commit;
  useEffect(() => () => commitRef.current(), []);

  const props = {
    ...rest,
    className: "input",
    value: draft ?? value,
    onChange: (event: { target: { value: string } }) => {
      setDraft(event.target.value);
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => commitRef.current(), 900);
    },
    onBlur: commit,
  };
  return multiline ? <textarea rows={3} {...props} /> : (
    <input type="text" {...props} onKeyDown={(event) => event.key === "Enter" && !event.nativeEvent.isComposing && commit()} />
  );
}
