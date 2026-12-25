import { useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import { useLayer } from "../../lib/layers";

/**
 * A dialog over everything, menus and other dialogs included. The browser's own modal dialog
 * makes the rest of the window inert, so whatever opens below cannot take clicks or focus.
 * It has no close button, a click outside does nothing, and focus starts on [data-start],
 * which must not be a control: a key typed for something else then has no effect.
 */
export function TopDialog({ labelledBy, onEscape, children }: { labelledBy: string; onEscape: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  const escape = useRef(onEscape);
  escape.current = onEscape;
  // Keeps the mail shortcuts quiet. Escape is handled below, as another layer may open later.
  useLayer(true, () => {});

  useLayoutEffect(() => {
    const el = ref.current!;
    const before = document.activeElement;
    el.showModal();
    el.querySelector<HTMLElement>("[data-start]")?.focus();
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) escape.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      el.close();
      // Back to where the user was, unless a dialog has opened below in the meantime.
      const below = [...document.querySelectorAll<HTMLElement>(".dialog")].at(-1);
      if (before instanceof HTMLElement && before.isConnected && (!below || below.contains(before))) before.focus();
      else below?.focus();
    };
  }, []);

  const onKeyDown = (event: KeyboardEvent) => {
    event.stopPropagation();
    if (event.key !== "Tab") return;
    // Moved by hand: WebKit skips buttons when tabbing.
    event.preventDefault();
    const all = [...ref.current!.querySelectorAll<HTMLElement>("button:not(:disabled)")];
    const at = all.indexOf(document.activeElement as HTMLElement);
    if (all.length) all[event.shiftKey ? (at <= 0 ? all.length - 1 : at - 1) : (at + 1) % all.length].focus();
  };

  return (
    <dialog ref={ref} className="mcp-dialog" aria-labelledby={labelledBy} onKeyDown={onKeyDown} onCancel={(event) => event.preventDefault()}>
      {children}
    </dialog>
  );
}
