import { useEffect } from "react";
import { useApp } from "../../lib/app";
import { hasLayer, isTyping } from "../../lib/layers";
import { runLastToast, useShell } from "../../lib/shell";
import { setChecked, useThreads, visibleThreads } from "../../lib/threads";
import { moveCursor, openNow, placeOf, runOnTargets, settleCursor, toggleRead, toggleStar } from "./targets";

export const FOCUS_SEARCH = "opentelex:search";
export const SNOOZE_LIST = "opentelex:snooze-list";

export const SHORTCUTS: { title: string; keys: [keys: string[], does: string][] }[] = [
  {
    title: "Move around",
    keys: [
      [["J", "K"], "Next or previous conversation"],
      [["Return"], "Open the conversation"],
      [["/"], "Search mail"],
      [["\u2318", "K"], "Go to anything"],
      [["Esc"], "Clear selection, close conversation"],
    ],
  },
  {
    title: "Sort mail",
    keys: [
      [["E"], "Archive"],
      [["#"], "Move to trash"],
      [["S"], "Star or remove star"],
      [["U"], "Mark read or unread"],
      [["H"], "Snooze"],
      [["\u2318", "Z"], "Undo the last action"],
    ],
  },
  {
    title: "Write",
    keys: [
      [["C"], "New message"],
      [["R"], "Reply"],
      [["A"], "Reply all"],
      [["F"], "Forward"],
      [["\u2318", "Return"], "Send"],
    ],
  },
  {
    title: "Select",
    keys: [
      [["X"], "Select the conversation"],
      [["\u21e7", "\u2193"], "Extend the selection"],
      [["\u2318", "A"], "Select all"],
      [["\u2318", ","], "Settings"],
      [["?"], "This list"],
    ],
  },
];

function focusSearch() {
  if (useApp.getState().screen !== "mail") useApp.getState().go("mail");
  // The list may only mount now.
  requestAnimationFrame(() => window.dispatchEvent(new Event(FOCUS_SEARCH)));
}

const toReader = (detail: string) => window.dispatchEvent(new CustomEvent("opentelex:key", { detail }));

function onKey(event: KeyboardEvent) {
  if (event.defaultPrevented || event.isComposing) return;
  const app = useApp.getState();
  const typing = isTyping(event.target);
  const command = event.metaKey || event.ctrlKey;
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;

  // The palette opens from anywhere, a text field included.
  if (command && key === "k" && !event.shiftKey && !event.altKey) {
    if (hasLayer() && !app.paletteOpen) return;
    event.preventDefault();
    app.setPaletteOpen(!app.paletteOpen);
    return;
  }
  if (hasLayer() || app.paletteOpen || app.settingsTab || app.addAccountOpen) return;
  if (command && !event.altKey) {
    if (key === ",") {
      event.preventDefault();
      app.openSettings("general");
    } else if (key === "n" && !event.shiftKey) {
      event.preventDefault();
      app.compose();
    } else if (!typing && key === "z" && !event.shiftKey) {
      if (runLastToast()) event.preventDefault();
    } else if (!typing && key === "a" && app.screen === "mail" && !inReader(event)) {
      event.preventDefault();
      setChecked(visibleThreads(useThreads.getState()).map((t) => t.id));
    }
    return;
  }
  if (typing || event.altKey || command) return;

  const run = (does: () => void) => {
    event.preventDefault();
    does();
  };
  switch (key) {
    case "c": return run(() => app.compose());
    case "/": return run(focusSearch);
    case "?": return run(() => useShell.setState({ cheatSheetOpen: true }));
  }
  if (app.screen !== "mail") return;

  const { checked, cursorId } = useThreads.getState();
  switch (key) {
    case "j": return run(() => moveCursor(1, event.shiftKey));
    case "k": return run(() => moveCursor(-1, event.shiftKey));
    // In the reader the arrows scroll.
    case "ArrowDown": return inReader(event) ? undefined : run(() => moveCursor(1, event.shiftKey));
    case "ArrowUp": return inReader(event) ? undefined : run(() => moveCursor(-1, event.shiftKey));
    case "Enter":
      if (cursorId == null || (event.target as HTMLElement).closest("button, a, summary, [role='button'], [role='separator']")) return;
      return run(() => openNow(cursorId));
    case "Escape":
      if (checked.size) return run(() => setChecked([]));
      if (app.threadId != null) return run(() => app.openThread(null));
      return;
    case "x":
      if (cursorId == null) return;
      return run(() => setChecked(checked.has(cursorId) ? [...checked].filter((id) => id !== cursorId) : [...checked, cursorId]));
    case "e":
      return run(() => {
        settleCursor();
        if (!["archive", "spam", "trash"].includes(placeOf(app.query))) runOnTargets({ kind: "archive" });
      });
    case "#":
      return run(() => {
        settleCursor();
        if (placeOf(app.query) !== "trash") runOnTargets({ kind: "trash" });
      });
    case "s": return run(() => runOnTargets(toggleStar));
    case "u": return run(() => runOnTargets(toggleRead));
    case "h":
      return run(() => {
        settleCursor();
        if (checked.size || useApp.getState().threadId == null) window.dispatchEvent(new Event(SNOOZE_LIST));
        else toReader("snooze");
      });
    case "r": case "a": case "f":
      return run(() => {
        settleCursor();
        if (useApp.getState().threadId != null) toReader(key === "r" ? "reply" : key === "a" ? "replyAll" : "forward");
      });
  }
}

const inReader = (event: KeyboardEvent) => event.target instanceof Element && !!event.target.closest(".pane-main");

/** The app-wide key map. Mounted once, by App. */
export function useShortcuts() {
  useEffect(() => {
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}
