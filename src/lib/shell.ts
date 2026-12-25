import { create } from "zustand";
import type { Toast } from "./app-types";

// Shell-only state. Features go through useApp (toast, fail, openLink).
export interface LiveToast extends Toast { id: number }
export interface LinkPrompt { url: string; shown: string }

interface ShellState {
  bootError: string | null;
  toasts: LiveToast[];
  linkPrompt: LinkPrompt | null;
  cheatSheetOpen: boolean;
  /** Opened by a connected app and not touched by the user yet: it stays unread and loads no remote images. */
  askedThreadId: number | null;
}

export const useShell = create<ShellState>()(() => ({
  bootError: null, toasts: [], linkPrompt: null, cheatSheetOpen: false, askedThreadId: null,
}));

let nextId = 1;
export function pushToast(toast: Toast) {
  useShell.setState((s) => ({ toasts: [...s.toasts.slice(-2), { ...toast, id: nextId++ }] }));
}
export function dropToast(id: number) {
  useShell.setState((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
}

/** Runs the newest toast action, if there is one. */
export function runLastToast(): boolean {
  const toast = [...useShell.getState().toasts].reverse().find((t) => t.action);
  if (!toast?.action) return false;
  dropToast(toast.id);
  void toast.action.run();
  return true;
}
