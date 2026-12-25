import type { KeyboardEvent } from "react";

/** Moves focus between the buttons of a tab list or radio group and picks the new one. */
export function arrowKeys(event: KeyboardEvent, group: HTMLElement) {
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
  if (!step) return;
  const all = [...group.querySelectorAll<HTMLElement>("button")];
  const next = all[(all.indexOf(document.activeElement as HTMLElement) + step + all.length) % all.length];
  event.preventDefault();
  event.stopPropagation();
  next.focus();
  next.click();
}
