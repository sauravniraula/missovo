import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties } from "react";
import { isDark, takeAppLook } from "./appLook";
import { LinkArea } from "./links";
import { prepareHtml } from "./prepareHtml";
import { QuoteToggle } from "./TextBody";

// WebKit runs no event listeners at all inside a frame that may not run
// scripts, not even ones added from here (WebKit bug 218086, still true of the
// system web view on macOS 26). So nothing depends on events in the frame:
//  - links are transparent elements laid over the frame, in this document;
//  - focus that lands in the frame is handed back (see useFrameFocus), which
//    keeps shortcuts working while the text selection stays;
//  - ResizeObserver does work across the boundary and drives the size.

/** Widest line of running text. Mail laid out with tables may use the whole pane. */
const TEXT_WIDTH = 720;
/** Wider mail is scaled down this far, then scrolls sideways in its own box. */
const MIN_SCALE = 0.5;
/** Padding of the white page in the dark theme, as in reader.css. */
const PAGE_PADDING = 12;
const MAX_HEIGHT = 60_000;
const MAX_LINKS = 1500;
const MAX_PARTS = 40;

interface Box { left: number; top: number; width: number; height: number; clip?: string; round?: boolean }
interface Area { url: string; text: string; label: string; boxes: Box[] }
/** `shown` is the part of the width that has content. The rest is cut off. */
interface Layout { shown: number; width: number; height: number; scale: number; areas: Area[]; plain: boolean }

function watchTheme(changed: () => void) {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, { attributeFilter: ["data-theme"] });
  return () => observer.disconnect();
}

interface HtmlBodyProps {
  html: string;
  images: boolean;
  inline: Record<string, string>;
  title: string;
}

export function HtmlBody({ html, images, inline, title }: HtmlBodyProps) {
  const { srcdoc, hasQuote } = useMemo(() => prepareHtml(html, images, inline), [html, images, inline]);
  const box = useRef<HTMLDivElement>(null);
  const [layout, setLayout] = useState<Layout | null>(null);
  const [quotes, setQuotes] = useState(false);
  const dark = useSyncExternalStore(watchTheme, isDark);

  return (
    <div className="r-html">
      <div ref={box} />
      <div className="r-html-scroll" data-page={(layout && !layout.plain) || undefined}>
        <div className="r-html-stage" style={layout ? { width: layout.shown * layout.scale, height: layout.height * layout.scale } : undefined}>
          <Frame key={`${dark}${srcdoc}`} srcdoc={srcdoc} title={title} box={box} quotes={quotes} layout={layout} onLayout={setLayout} />
          {layout && (
            <div className="r-html-links" style={{ transform: `scale(${layout.scale})` }}>
              {layout.areas.map((area, i) =>
                area.boxes.map((b, k) => <LinkArea key={`${i}.${k}`} url={area.url} text={area.text} label={area.label} first={k === 0} style={areaStyle(b)} />),
              )}
            </div>
          )}
        </div>
      </div>
      {hasQuote && <QuoteToggle open={quotes} onToggle={() => setQuotes(!quotes)} />}
    </div>
  );
}

const areaStyle = ({ clip, round, ...rect }: Box): CSSProperties => ({ ...rect, clipPath: clip, borderRadius: round ? "50%" : undefined });

interface FrameProps {
  srcdoc: string;
  title: string;
  box: React.RefObject<HTMLDivElement | null>;
  quotes: boolean;
  layout: Layout | null;
  onLayout: (layout: Layout) => void;
}

function Frame({ srcdoc, title, box, quotes, layout, onLayout }: FrameProps) {
  const ref = useRef<HTMLIFrameElement>(null);
  const measure = useRef(() => undefined as void);
  const quotesOpen = useRef(quotes);
  quotesOpen.current = quotes;

  useEffect(() => {
    const frame = ref.current!;
    let pending = 0;
    let observed: Document | null = null;
    let last = "";
    let plain = false;

    const run = () => {
      pending = 0;
      const doc = ready(frame);
      const room = box.current?.clientWidth ?? 0;
      if (!doc || !room) return;
      const next = measureFrame(frame, doc, room - (!plain && isDark() ? 2 * PAGE_PADDING : 0), plain);
      const key = JSON.stringify(next);
      if (key !== last) onLayout(next);
      last = key;
    };
    const schedule = () => {
      if (!pending) pending = requestAnimationFrame(run);
    };
    measure.current = schedule;
    const sizes = new ResizeObserver(schedule);

    // Not the load event alone: that waits for every remote image.
    const attach = () => {
      const doc = ready(frame);
      if (!doc || doc === observed) return;
      observed = doc;
      window.clearInterval(poll);
      plain = takeAppLook(doc);
      doc.documentElement.toggleAttribute("data-quotes", quotesOpen.current);
      sizes.observe(doc.body);
      doc.querySelectorAll("img").forEach((img) => sizes.observe(img));
      schedule();
    };
    const poll = window.setInterval(attach, 16);
    const onLoad = () => {
      attach();
      schedule();
    };
    frame.addEventListener("load", onLoad);
    sizes.observe(box.current!);
    return () => {
      window.clearInterval(poll);
      cancelAnimationFrame(pending);
      frame.removeEventListener("load", onLoad);
      sizes.disconnect();
    };
  }, [box, onLayout]);

  useLayoutEffect(() => {
    const root = ref.current?.contentDocument?.documentElement;
    if (!root) return;
    root.toggleAttribute("data-quotes", quotes);
    measure.current();
  }, [quotes]);

  return (
    <iframe
      ref={ref}
      className="r-frame"
      aria-label={title}
      sandbox="allow-same-origin"
      referrerPolicy="no-referrer"
      srcDoc={srcdoc}
      scrolling="no"
      tabIndex={-1}
      style={layout ? { transform: `scale(${layout.scale})` } : { visibility: "hidden" }}
    />
  );
}

function ready(frame: HTMLIFrameElement): Document | null {
  const doc = frame.contentDocument;
  return doc?.URL === "about:srcdoc" && doc.body && doc.readyState !== "loading" ? doc : null;
}

/** Sizes the frame to its content. Only the stage around it takes part in the
 *  page's layout, so trying out sizes here never moves the reader. */
function measureFrame(frame: HTMLIFrameElement, doc: Document, room: number, plain: boolean): Layout {
  const root = doc.documentElement;
  const base = doc.querySelector("table") ? room : Math.min(room, TEXT_WIDTH);
  frame.style.width = `${base}px`;
  frame.style.height = "0px";
  let width = Math.max(root.scrollWidth, doc.body.scrollWidth);
  width = width > base + 1 ? width : base;
  frame.style.width = `${width}px`;
  const natural = () => Math.ceil(Math.max(root.scrollHeight, doc.body.getBoundingClientRect().height));
  let height = natural();
  frame.style.height = `${height}px`;
  // Content sized in vh grows with the frame. Follow it once.
  height = Math.min(MAX_HEIGHT, Math.max(height, natural()));
  frame.style.height = `${height}px`;
  return { shown: plain ? width : contentWidth(doc, width), width, height, scale: Math.max(MIN_SCALE, Math.min(1, room / width)), areas: findAreas(doc), plain };
}

/** Mail held to the left by a width of its own leaves the rest of its page empty. */
function contentWidth(doc: Document, width: number): number {
  const range = doc.createRange();
  range.selectNodeContents(doc.body);
  const all = [range, ...doc.body.querySelectorAll("*")].map((el) => el.getBoundingClientRect()).filter((r) => r.width && r.height);
  if (!all.length || Math.min(...all.map((r) => r.left)) > 1) return width;
  return Math.min(width, Math.ceil(Math.max(...all.map((r) => r.right))));
}

function findAreas(doc: Document): Area[] {
  const areas: Area[] = [];
  for (const link of doc.querySelectorAll<HTMLElement>("a[data-link]")) {
    if (areas.length >= MAX_LINKS) break;
    const boxes: Box[] = [];
    for (const el of [link, ...link.querySelectorAll("*")].slice(0, MAX_PARTS)) {
      for (const rect of el.getClientRects()) {
        if (boxes.length >= MAX_PARTS || rect.width < 2 || rect.height < 2 || boxes.some((b) => covers(b, rect))) continue;
        // Skips links that are clipped away or lie under something else.
        const hit = doc.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
        if (hit?.closest("a[data-link]") !== link) continue;
        boxes.push({ left: rect.left, top: rect.top, width: rect.width, height: rect.height });
      }
    }
    if (boxes.length) areas.push(describe(link, boxes));
  }
  for (const img of doc.querySelectorAll<HTMLImageElement>("img[usemap]")) {
    const name = (img.getAttribute("usemap") ?? "").replace(/^#/, "");
    const map = [...doc.querySelectorAll("map")].find((m) => m.getAttribute("name") === name || m.id === name);
    const rect = img.getBoundingClientRect();
    if (!map || rect.width < 2 || rect.height < 2) continue;
    // The first area wins where two overlap, so it goes on top.
    for (const el of [...map.querySelectorAll<HTMLElement>("area[data-link]")].reverse()) {
      const shape = areaBox(el, rect);
      if (shape && areas.length < MAX_LINKS) areas.push(describe(el, [shape]));
    }
  }
  return areas;
}

const covers = (b: Box, r: DOMRect) =>
  r.left >= b.left - 1 && r.top >= b.top - 1 && r.right <= b.left + b.width + 1 && r.bottom <= b.top + b.height + 1;

function describe(el: HTMLElement, boxes: Box[]): Area {
  const alt = el.getAttribute("alt") ?? [...el.querySelectorAll("img")].map((img) => img.alt).join(" ");
  const text = (el.innerText || "").trim() || alt.trim();
  const url = el.getAttribute("data-link")!;
  return { url, text, label: text.replace(/\s+/g, " ").slice(0, 200) || url, boxes };
}

function areaBox(el: HTMLElement, img: DOMRect): Box | null {
  const n = (el.getAttribute("coords") ?? "").split(/[\s,]+/).filter(Boolean).map(Number);
  const shape = (el.getAttribute("shape") ?? "rect").toLowerCase();
  if (shape === "default") return { left: img.left, top: img.top, width: img.width, height: img.height };
  if (n.length < 3 || n.some((v) => !Number.isFinite(v))) return null;
  if (shape.startsWith("circ")) {
    const [x, y, r] = n;
    return { left: img.left + x - r, top: img.top + y - r, width: 2 * r, height: 2 * r, round: true };
  }
  const xs = n.filter((_, i) => i % 2 === 0);
  const ys = n.filter((_, i) => i % 2 === 1);
  if (ys.length < 2) return null;
  const x = Math.max(0, Math.min(...xs));
  const y = Math.max(0, Math.min(...ys));
  const box = { left: img.left + x, top: img.top + y, width: Math.min(img.width, Math.max(...xs)) - x, height: Math.min(img.height, Math.max(...ys)) - y };
  if (box.width < 1 || box.height < 1) return null;
  if (!shape.startsWith("poly")) return box;
  return { ...box, clip: `polygon(${ys.map((v, i) => `${xs[i] - x}px ${v - y}px`).join(", ")})` };
}

/**
 * Hands focus back when a click puts it inside a message frame. Keys then reach
 * the app as usual, and the selection made in the frame stays. Copy and select
 * all act on that selection.
 */
export function useFrameFocus(root: React.RefObject<HTMLElement | null>) {
  useEffect(() => {
    const frames = () => [...(root.current?.querySelectorAll<HTMLIFrameElement>("iframe.r-frame") ?? [])];
    const selected = () => frames().map((f) => f.contentWindow?.getSelection()).find((s) => s && !s.isCollapsed) ?? null;

    const onBlur = () => {
      const frame = document.activeElement;
      if (!(frame instanceof HTMLIFrameElement) || !root.current?.contains(frame)) return;
      for (const other of frames()) if (other !== frame) other.contentWindow?.getSelection()?.removeAllRanges();
      document.getSelection()?.removeAllRanges();
      // After the browser has finished moving focus. A drag that has begun goes on.
      window.setTimeout(() => {
        if (document.activeElement === frame) frame.closest<HTMLElement>("article")?.focus({ preventScroll: true });
      });
    };
    const inUse = () => {
      const active = document.activeElement;
      return (!active || active === document.body || !!root.current?.contains(active)) && !active?.matches("input, textarea");
    };
    const onBeforeCopy = (event: Event) => {
      if (inUse() && document.getSelection()?.isCollapsed !== false && selected()) event.preventDefault();
    };
    const onCopy = (event: ClipboardEvent) => {
      if (event.defaultPrevented || !inUse() || document.getSelection()?.isCollapsed === false) return;
      const text = selected()?.toString();
      if (!text) return;
      event.preventDefault();
      event.clipboardData?.setData("text/plain", text);
    };
    const onSelectAll = (event: KeyboardEvent) => {
      if (event.key.toLowerCase() !== "a" || !(event.metaKey || event.ctrlKey) || event.shiftKey || event.altKey) return;
      const article = document.activeElement?.closest("article");
      if (!article || !root.current?.contains(article) || document.activeElement?.matches("input, textarea")) return;
      event.preventDefault();
      const frame = article.querySelector<HTMLIFrameElement>("iframe.r-frame");
      const body = frame?.contentDocument?.body ?? article.querySelector(".r-text");
      if (!body) return;
      for (const other of frames()) other.contentWindow?.getSelection()?.removeAllRanges();
      (frame?.contentWindow ?? window).getSelection()?.selectAllChildren(body);
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("beforecopy", onBeforeCopy);
    document.addEventListener("copy", onCopy);
    document.addEventListener("keydown", onSelectAll);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("beforecopy", onBeforeCopy);
      document.removeEventListener("copy", onCopy);
      document.removeEventListener("keydown", onSelectAll);
    };
  }, [root]);
}
