import { create } from "zustand";

export type Size = "open" | "min" | "large";

interface DockState {
  /** Missing means open. */
  sizes: Record<string, Size>;
  /** Editor keys, most recently used last. */
  recent: string[];
  /** Bumped when this window saves, sends or deletes a draft. */
  draftsVersion: number;
  setSize(key: string, size: Size): void;
  draftsChanged(): void;
}

export const useDock = create<DockState>()((set) => ({
  sizes: {},
  recent: [],
  draftsVersion: 0,
  setSize: (key, size) =>
    set((s) => ({
      // Only one editor can be large.
      sizes: {
        ...(size === "large"
          ? Object.fromEntries(Object.entries(s.sizes).map(([k, v]) => [k, v === "large" ? "open" : v]))
          : s.sizes),
        [key]: size,
      },
      recent: size === "min" ? s.recent : [...s.recent.filter((k) => k !== key), key],
    })),
  draftsChanged: () => set((s) => ({ draftsVersion: s.draftsVersion + 1 })),
}));

const MARGIN = 12;
const GAP = 8;
const TAB = 120;
const MIN_WIDTH = 380;
const MAX_WIDTH = 500;

/** How the editors fit: the least recently used shrink to tabs when there is no room. */
export function arrange(keys: string[], sizes: Record<string, Size>, recent: string[], windowWidth: number) {
  const large = keys.find((key) => sizes[key] === "large");
  // An editor that has just been opened is the newest.
  const order = [...recent, ...keys.filter((key) => !recent.includes(key))];
  const wanted = keys
    .filter((key) => (sizes[key] ?? "open") === "open")
    .sort((a, b) => order.indexOf(b) - order.indexOf(a));
  const room = windowWidth - 2 * MARGIN;
  let count = wanted.length;
  const space = (open: number) => room - (keys.length - open - (large ? 1 : 0)) * (TAB + GAP) - (open - 1) * GAP;
  while (count > 1 && space(count) / count < MIN_WIDTH) count--;
  const open = new Set(wanted.slice(0, count));
  const width = Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, Math.floor(space(count) / Math.max(count, 1))));
  const size = (key: string): Size => (key === large ? "large" : open.has(key) ? "open" : "min");
  return { size, width };
}
