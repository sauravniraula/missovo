import { useSyncExternalStore } from "react";
import { call, errorText } from "../../lib/api";
import type { Composer } from "../../lib/app-types";
import { updateComposer, useApp } from "../../lib/app";
import type { Draft, OutboxItem } from "../../lib/types";
import { ownText, startBody } from "./body";
import { useDock } from "./dock";

const AUTOSAVE_MS = 800;
const RETRY_MS = 5000;

export type Conflict = { kind: "changed"; stored: Draft } | { kind: "gone" };

export interface SessionState {
  draft: Draft;
  save: "idle" | "saving" | "saved" | "error";
  /** Why the last save or send did not work. */
  error: string | null;
  /** Sending or closing: the text must not change under it. */
  busy: boolean;
  conflict: Conflict | null;
}

const signatureOf = (accountId: number) =>
  useApp.getState().accounts.find((a) => a.id === accountId)?.signature ?? "";

const content = (d: Draft) =>
  JSON.stringify([
    d.accountId, ...[d.to, d.cc, d.bcc].map((list) => list.map((a) => [a.name, a.email])),
    d.subject, d.body, d.inReplyTo, d.attachments,
  ]);

/**
 * The text of one editor and its way to the store. Saves run one at a time, and
 * each sends the newest text, so a slow save can neither create a second draft
 * nor put older text back.
 */
export class DraftSession {
  state: SessionState;
  private listeners = new Set<() => void>();
  private revision = 0;
  private savedRevision = 0;
  /** What the store held when we last read or wrote it. */
  private base: Draft | null;
  private edited = false;
  private ended = false;
  private timer = 0;
  private queue: Promise<unknown> = Promise.resolve();
  private readonly startedNew: boolean;

  constructor(readonly key: string, draft: Draft) {
    this.startedNew = !draft.id;
    this.base = draft.id ? draft : null;
    const body = draft.id ? draft.body : startBody(draft.body, signatureOf(draft.accountId));
    this.state = { draft: { ...draft, body }, save: "idle", error: null, busy: false, conflict: null };
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };
  snapshot = () => this.state;

  private set(patch: Partial<SessionState>) {
    this.state = { ...this.state, ...patch };
    this.listeners.forEach((listener) => listener());
  }

  update(patch: Partial<Draft>) {
    if (this.ended) return;
    this.edited = true;
    this.revision++;
    this.set({ draft: { ...this.state.draft, ...patch }, error: null });
    this.schedule(AUTOSAVE_MS);
  }

  private schedule(ms: number) {
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.flush(), ms);
  }

  /** True once everything typed before the call is stored. */
  flush(verify = false): Promise<boolean> {
    window.clearTimeout(this.timer);
    const target = this.revision;
    const run = this.queue.then(() => this.write(target, verify));
    this.queue = run.catch(() => undefined);
    return run;
  }

  /** Looks for changes made to the stored draft by another app. */
  check() {
    if (!this.state.draft.id) return;
    this.queue = this.queue.then(() => (this.ended || this.state.conflict ? true : this.matchesStore())).catch(console.error);
  }

  private async write(target: number, verify: boolean): Promise<boolean> {
    if (this.ended) return true;
    if (this.state.conflict) return false;
    if (this.savedRevision >= target && !verify) return true;
    try {
      if (this.state.draft.id && !(await this.matchesStore())) return false;
      while (this.savedRevision < target && !this.ended) {
        const revision = this.revision;
        this.set({ save: "saving" });
        const stored = await call("save_draft", { draft: this.state.draft });
        const first = !this.state.draft.id;
        this.base = stored;
        this.savedRevision = revision;
        this.set({
          draft: { ...this.state.draft, id: stored.id, updatedAt: stored.updatedAt, formatted: stored.formatted },
          save: revision === this.revision ? "saved" : "idle",
          error: null,
        });
        if (first) updateComposer(this.key, this.state.draft);
        useDock.getState().draftsChanged();
      }
      return true;
    } catch (error) {
      this.set({ save: "error", error: `Not saved. ${errorText(error)}` });
      if (!this.ended) this.schedule(RETRY_MS);
      return false;
    }
  }

  private async matchesStore(): Promise<boolean> {
    const { id } = this.state.draft;
    const stored = (await call("list_drafts", {})).find((d) => d.id === id);
    if (this.ended) return true;
    if (!stored) {
      this.set({ conflict: { kind: "gone" } });
      return false;
    }
    const same = () => {
      const { updatedAt, formatted } = stored;
      if (updatedAt !== this.state.draft.updatedAt) this.set({ draft: { ...this.state.draft, updatedAt, formatted } });
      return true;
    };
    if (this.base && content(stored) === content(this.base)) return same();
    if (content(stored) === content(this.state.draft)) {
      this.base = stored;
      this.savedRevision = this.revision;
      return same();
    }
    this.set({ conflict: { kind: "changed", stored } });
    return false;
  }

  /** Keeps this editor's text and saves it over, or in place of, the stored draft. */
  keepMine() {
    const { conflict, draft } = this.state;
    if (!conflict) return;
    this.base = conflict.kind === "changed" ? conflict.stored : null;
    this.revision++;
    this.set({
      conflict: null,
      // The store only accepts a save that is based on its newest version.
      draft: conflict.kind === "gone" ? { ...draft, id: 0, updatedAt: 0 } : { ...draft, updatedAt: conflict.stored.updatedAt },
    });
    void this.flush();
  }

  /** Takes the stored version. The caller has already put its body in the editor. */
  takeStored(stored: Draft) {
    window.clearTimeout(this.timer);
    this.base = stored;
    this.savedRevision = this.revision;
    this.set({ conflict: null, draft: stored, save: "saved", error: null });
  }

  /** Nothing in here would be missed. */
  isEmpty(): boolean {
    const { to, cc, bcc, subject, body, attachments, accountId } = this.state.draft;
    const own = ownText(body, signatureOf(accountId));
    if (own) return false;
    // An untouched reply or forward holds nothing but what it was opened with.
    if (this.startedNew && !this.edited) return true;
    if (attachments.length) return false;
    return !to.length && !cc.length && !bcc.length && !subject.trim() && !body.replace(signatureOf(accountId).trim(), "").trim();
  }

  /** Saves, or deletes what is empty. False keeps the editor open. */
  async close(): Promise<boolean> {
    if (this.state.busy) return false;
    if (this.isEmpty()) return this.discard();
    this.set({ busy: true });
    const saved = await this.flush();
    if (saved) this.end();
    else this.set({ busy: false });
    return saved;
  }

  async discard(): Promise<boolean> {
    if (this.state.busy) return false;
    this.set({ busy: true });
    window.clearTimeout(this.timer);
    // A save under way may be about to give the draft its id.
    await this.queue;
    window.clearTimeout(this.timer);
    try {
      const { draft, conflict } = this.state;
      if (draft.id && conflict?.kind !== "gone") await call("delete_draft", { id: draft.id });
      this.end();
      return true;
    } catch (error) {
      this.set({ busy: false, error: errorText(error) });
      return false;
    }
  }

  /** Null when it was not sent; the reason is in `error` or `conflict`. */
  async send(sendAt: number | null): Promise<OutboxItem | null> {
    if (this.state.busy || this.ended) return null;
    this.set({ busy: true, error: null });
    if (!this.state.draft.id) this.revision++;
    try {
      // Verified even when nothing changed here: the stored draft is what goes out.
      if (await this.flush(true)) {
        const item = await call("send_draft", { id: this.state.draft.id, sendAt });
        this.end();
        return item;
      }
      this.set({ busy: false });
    } catch (error) {
      this.set({ busy: false, error: `Not sent. ${errorText(error)}` });
    }
    return null;
  }

  /** Stops saving for good. */
  end() {
    this.ended = true;
    window.clearTimeout(this.timer);
    useDock.getState().draftsChanged();
  }
}

const sessions = new Map<string, DraftSession>();

export function sessionFor(composer: Composer): DraftSession {
  let session = sessions.get(composer.key);
  if (!session) sessions.set(composer.key, (session = new DraftSession(composer.key, composer.draft)));
  return session;
}

/** Lets go of editors that were closed, saving first when something else closed them. */
export function releaseSessions(open: Composer[]) {
  for (const [key, session] of sessions) {
    if (open.some((c) => c.key === key)) continue;
    sessions.delete(key);
    void session.flush().then(() => session.end());
  }
}

/** Deletes a draft through the editor it is open in and returns its last text. Null when it is not open. */
export async function discardOpen(id: number): Promise<Draft | null> {
  for (const [key, session] of sessions) {
    if (session.state.draft.id !== id) continue;
    if (!(await session.discard())) throw session.state.error ?? "The draft is being saved. Try again.";
    useApp.getState().closeComposer(key);
    return session.state.draft;
  }
  return null;
}

export const eachSession = (run: (session: DraftSession) => void) => sessions.forEach(run);

export const useSession = (session: DraftSession) => useSyncExternalStore(session.subscribe, session.snapshot);
