import { useMemo } from "react";
import { create } from "zustand";
import { errorText } from "../../lib/api";
import { useApp } from "../../lib/app";

// Commands replace whole records, so two quick edits could undo each other.
// Saves for one record therefore run in order, each built on the one before,
// and the page shows the saved record with the unfinished edits on top. A
// failed edit simply drops out, which brings the old value back.

const useEdits = create<Record<string, object[]>>()(() => ({}));
const chains = new Map<string, { last: Promise<unknown>; base: object | null }>();

interface Target<T extends object> {
  key: string;
  read: () => T;
  /** Must also update what `read` returns. */
  write: (next: T) => Promise<unknown>;
}

function saveInOrder<T extends object>({ key, read, write }: Target<T>, change: Partial<T>): Promise<void> {
  useEdits.setState((s) => ({ [key]: [...(s[key] ?? []), change] }));
  const chain = chains.get(key) ?? { last: Promise.resolve(), base: null };
  chains.set(key, chain);
  const run = chain.last.then(async () => {
    const next = { ...((chain.base as T | null) ?? read()), ...change };
    try {
      await write(next);
      chain.base = next;
    } finally {
      const left = (useEdits.getState()[key] ?? []).filter((edit) => edit !== change);
      if (!left.length) chain.base = null;
      useEdits.setState({ [key]: left });
    }
  });
  chain.last = run.catch(() => {});
  return run;
}

/** The record as the user should see it, including edits still being saved. */
export function useEdited<T extends object>(key: string, saved: T): T {
  const edits = useEdits((s) => s[key]);
  return useMemo(() => (edits?.length ? Object.assign({}, saved, ...edits) : saved), [saved, edits]);
}

/** The failure was already shown elsewhere. */
export class Reported extends Error {}

interface SaveStatus {
  busy: number;
  /** Counts finished saves, to restart the confirmation. */
  saved: number;
  error: { what: string; text: string; retry: () => void } | null;
}
export const useSaveStatus = create<SaveStatus>()(() => ({ busy: 0, saved: 0, error: null }));

/** Saves a change and reports the outcome. `what` names it: "The signature". */
export async function save<T extends object>(what: string, target: Target<T>, change: Partial<T>): Promise<boolean> {
  useSaveStatus.setState((s) => ({ busy: s.busy + 1, error: s.error?.what === what ? null : s.error }));
  try {
    await saveInOrder(target, change);
    useSaveStatus.setState((s) => ({ busy: s.busy - 1, saved: s.saved + 1 }));
    return true;
  } catch (reason) {
    const retry = () => void save(what, target, change);
    const text = `${what} was not saved. ${errorText(reason)}`;
    const { settingsTab, toast } = useApp.getState();
    const quiet = reason instanceof Reported;
    if (!quiet && !settingsTab) toast({ text, tone: "error", action: { label: "Try again", run: retry } });
    useSaveStatus.setState((s) => ({
      busy: s.busy - 1,
      error: quiet || !settingsTab ? s.error : { what, text, retry },
    }));
    return false;
  }
}
