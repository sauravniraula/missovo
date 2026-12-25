import { Check, Copy } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Button } from "../../components";
import { useApp } from "../../lib/app";

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Some web views refuse the clipboard API. The old command works from a click.
    const onCopy = (event: ClipboardEvent) => {
      event.clipboardData?.setData("text/plain", text);
      event.preventDefault();
    };
    document.addEventListener("copy", onCopy, { once: true });
    const copied = document.execCommand("copy");
    document.removeEventListener("copy", onCopy);
    return copied;
  }
}

/** Text to paste somewhere else, with a copy button. */
export function Copyable({ text, label, code, children }: { text: string; label: string; code?: boolean; children?: ReactNode }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const copy = async () => {
    if (!(await copyText(text))) {
      useApp.getState().toast({ text: "Could not copy. Select the text and copy it instead.", tone: "error" });
      return;
    }
    setCopied(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setCopied(false), 2000);
  };

  return (
    <div className={code ? "settings-copy settings-code" : "settings-copy"}>
      {code ? <pre className="selectable" tabIndex={0} aria-label={label}>{text}</pre> : <div><p className="selectable">{text}</p>{children}</div>}
      <Button size="s" variant={code ? "primary" : "quiet"} icon={copied ? <Check size={13} /> : <Copy size={13} />} aria-label={`Copy ${label}`} onClick={copy}>
        <span aria-live="polite">{copied ? "Copied" : "Copy"}</span>
      </Button>
    </div>
  );
}
