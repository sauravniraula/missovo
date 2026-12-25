import type { Commands, UiOpen } from "./types";

export interface Events {
  "mail:changed": void;
  "accounts:changed": void;
  "outbox:changed": void;
  "settings:changed": void;
  "mcp:changed": void;
  "ui:open": UiOpen;
  "app:quit": void;
}

/** What the page needs from its host: Tauri in the app, demo.ts in a dev browser. */
export interface Host {
  call(name: string, args: unknown): Promise<unknown>;
  on(event: string, handler: (payload: never) => void): Promise<() => void>;
  openUrl(url: string): Promise<void>;
  pickFiles(): Promise<string[]>;
  pickSavePath(filename: string): Promise<string | null>;
}

export const inTauri = "__TAURI_INTERNALS__" in window;
/** False only for a production bundle opened in an ordinary browser. */
export const hasHost = inTauri || import.meta.env.DEV;

async function tauriHost(): Promise<Host> {
  const [core, event, dialog, opener] = await Promise.all([
    import("@tauri-apps/api/core"),
    import("@tauri-apps/api/event"),
    import("@tauri-apps/plugin-dialog"),
    import("@tauri-apps/plugin-opener"),
  ]);
  return {
    call: (name, args) => core.invoke(name, args as Record<string, unknown>),
    on: (name, handler) => event.listen(name, (e) => handler(e.payload as never)),
    openUrl: (url) => opener.openUrl(url),
    pickFiles: async () => (await dialog.open({ multiple: true, title: "Attach files" })) ?? [],
    pickSavePath: (filename) => dialog.save({ defaultPath: filename }),
  };
}

let host: Promise<Host> | null = null;

function getHost(): Promise<Host> {
  if (host) return host;
  if (inTauri) host = tauriHost();
  else if (import.meta.env.DEV) host = import("./demo").then((m) => m.demoHost);
  else host = Promise.reject("Opentelex runs as a desktop app. Open it from your applications.");
  return host;
}

/** Runs a core command. Rejects with a plain string meant for the user. */
export async function call<K extends keyof Commands>(name: K, args: Commands[K][0]): Promise<Commands[K][1]> {
  return (await getHost()).call(name, args) as Promise<Commands[K][1]>;
}

/** Subscribes to a core event. Returns the unsubscribe function. */
export function on<E extends keyof Events>(event: E, handler: (payload: Events[E]) => void): () => void {
  let stop: (() => void) | null = null;
  let cancelled = false;
  getHost()
    .then((h) => h.on(event, handler as (payload: never) => void))
    .then((unlisten) => {
      if (cancelled) unlisten();
      else stop = unlisten;
    })
    .catch((error) => console.error(`Could not listen for ${event}`, error));
  return () => {
    cancelled = true;
    stop?.();
  };
}

/** Attach picker. Resolves with absolute paths, empty when cancelled. */
export const pickFiles = async () => (await getHost()).pickFiles();
/** Save-as picker. Null when cancelled. */
export const pickSavePath = async (filename: string) => (await getHost()).pickSavePath(filename);
/** Unchecked. Features use `openLink` from the app store instead. */
export const openUrlUnchecked = async (url: string) => (await getHost()).openUrl(url);

export function errorText(error: unknown): string {
  if (typeof error === "string" && error) return error;
  if (error instanceof Error && error.message) return error.message;
  if (error && typeof error === "object" && "message" in error) return String(error.message);
  return "Something went wrong.";
}
