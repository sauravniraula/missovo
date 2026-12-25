import { useEffect, useLayoutEffect, useState } from "react";

const KEY = "opentelex.panes";
const LIMITS = { sidebar: [180, 320], list: [280, 560] } as const;
const DEFAULTS = { sidebar: 228, list: 392 };
/** The reader never gets narrower than this. */
const READER_MIN = 380;

type Widths = typeof DEFAULTS;
const clamp = (value: number, [min, max]: readonly [number, number]) => Math.round(Math.max(min, Math.min(max, value)));

function stored(): Widths {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Widths>;
    return {
      sidebar: clamp(Number(saved.sidebar) || DEFAULTS.sidebar, LIMITS.sidebar),
      list: clamp(Number(saved.list) || DEFAULTS.list, LIMITS.list),
    };
  } catch {
    return DEFAULTS;
  }
}

/** Pane widths: the saved ones, squeezed only as far as the window needs. */
export function usePanes() {
  const [saved, setSaved] = useState(stored);
  const [windowWidth, setWindowWidth] = useState(window.innerWidth);
  useEffect(() => {
    const onResize = () => setWindowWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  let over = Math.max(0, saved.sidebar + saved.list + READER_MIN - windowWidth);
  const list = Math.max(LIMITS.list[0], saved.list - over);
  over -= saved.list - list;
  const sidebar = Math.max(LIMITS.sidebar[0], saved.sidebar - over);

  // On the root, so the toasts can keep clear of the sidebar.
  useLayoutEffect(() => {
    const { style } = document.documentElement;
    style.setProperty("--w-sidebar", `${sidebar}px`);
    style.setProperty("--w-list", `${list}px`);
    return () => {
      style.removeProperty("--w-sidebar");
      style.removeProperty("--w-list");
    };
  }, [sidebar, list]);

  const set = (pane: keyof Widths, width: number) =>
    setSaved((now) => {
      const next = { ...now, [pane]: clamp(width, LIMITS[pane]) };
      localStorage.setItem(KEY, JSON.stringify(next));
      return next;
    });
  return { sidebar, list, set };
}
