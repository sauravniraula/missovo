import { useEffect, useRef } from "react";

// Open menus and dialogs, innermost last. Escape closes the top one, and the
// mail shortcuts stay quiet while any is open.
const stack: { close: () => void }[] = [];

export const hasLayer = () => stack.length > 0;

document.addEventListener(
  "keydown",
  (event) => {
    if (event.key !== "Escape" || stack.length === 0 || event.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    stack[stack.length - 1].close();
  },
  true,
);

/** Registers an overlay for as long as `open` is true. */
export function useLayer(open: boolean, onClose: () => void) {
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open) return;
    const layer = { close: () => close.current() };
    stack.push(layer);
    return () => {
      stack.splice(stack.indexOf(layer), 1);
    };
  }, [open]);
}

/** True for anything that takes typed text. */
export function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable || target.closest("textarea, select")) return true;
  const input = target.closest("input");
  return !!input && !["checkbox", "radio", "button", "range", "color"].includes(input.type);
}
