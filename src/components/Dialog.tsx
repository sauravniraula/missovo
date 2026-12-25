import { X } from "lucide-react";
import { useEffect, useId, useRef, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useLayer } from "../lib/layers";
import { IconButton } from "./Button";

const FOCUSABLE = "button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), a[href], [tabindex='0']";

interface DialogProps {
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** Buttons, right aligned under the body. */
  footer?: ReactNode;
  width?: number;
  /** A fixed height, for dialogs whose content changes size. */
  height?: number;
  /** Drops the title bar and body padding. The title stays as the accessible name. */
  bare?: boolean;
  className?: string;
}

/** Rendered while mounted. Escape and a click outside close it. Focus goes to
 *  [data-autofocus] or the first control, and returns when it closes. */
export function Dialog({ title, onClose, children, footer, width = 440, height, bare, className = "" }: DialogProps) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  useLayer(true, onClose);

  useEffect(() => {
    const before = document.activeElement;
    const el = ref.current!;
    if (!el.contains(document.activeElement)) {
      const first =
        el.querySelector<HTMLElement>("[data-autofocus]") ??
        el.querySelector<HTMLElement>(`.dialog-body :is(${FOCUSABLE})`) ??
        el.querySelector<HTMLElement>(`.dialog-foot :is(${FOCUSABLE})`);
      (first ?? el).focus();
    }
    return () => {
      if (before instanceof HTMLElement && before.isConnected) before.focus();
    };
  }, []);

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Tab") return;
    // Moved by hand: WebKit skips buttons when tabbing, so focus would slip out.
    event.preventDefault();
    const all = [...ref.current!.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.tabIndex >= 0 && el.offsetParent !== null);
    if (!all.length) return;
    const at = all.indexOf(document.activeElement as HTMLElement);
    all[event.shiftKey ? (at <= 0 ? all.length - 1 : at - 1) : (at + 1) % all.length].focus();
  };

  return createPortal(
    <div className="scrim" onPointerDown={(event) => event.target === event.currentTarget && onClose()}>
      <div
        ref={ref}
        className={`dialog ${className}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        style={{ maxWidth: width, height }}
        onKeyDown={onKeyDown}
      >
        {bare ? (
          <h2 id={titleId} className="sr-only">{title}</h2>
        ) : (
          <div className="dialog-head">
            <h2 id={titleId} className="dialog-title">{title}</h2>
            <IconButton label="Close" onClick={onClose}><X size={16} /></IconButton>
          </div>
        )}
        {bare ? children : <div className="dialog-body">{children}</div>}
        {footer && <div className="dialog-foot">{footer}</div>}
      </div>
    </div>,
    document.body,
  );
}
