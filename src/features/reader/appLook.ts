// Mail written as plain text with a few links and lists looks like part of the
// app: its type, its colours, no page around it. Mail with a design of its own
// keeps its white page. Decided in the frame, where style sheets have applied.

const MAX_ELEMENTS = 6000;
/** What the frame takes over from the app. */
const TOKENS = ["--bg", "--text", "--text-2", "--accent-text", "--line", "--line-strong", "--bg-selected", "--font", "--font-mono", "--fs-body"];

type Rgb = [number, number, number];

export const isDark = () => document.documentElement.dataset.theme === "dark";

/** Gives plain mail the look of the app. False when the mail has its own design. */
export function takeAppLook(doc: Document): boolean {
  const view = doc.defaultView;
  const all = [doc.body, ...doc.body.querySelectorAll<HTMLElement>("*")];
  if (!view || all.length > MAX_ELEMENTS || hasDesign(doc, all, view)) return false;

  const root = doc.documentElement;
  const app = getComputedStyle(document.documentElement);
  const colors = all.map((el) => view.getComputedStyle(el).color);
  for (const name of TOKENS) root.style.setProperty(name, app.getPropertyValue(name));
  root.setAttribute("data-plain", isDark() ? "dark" : "light");
  if (!isDark()) return true;

  // A colour that did not change with the theme is the sender's own, chosen for white paper.
  const own = all.flatMap((el, i) => (view.getComputedStyle(el).color === colors[i] ? [[el, colors[i]] as const] : []));
  for (const [el, color] of own) {
    const next = onDark(color);
    if (next) el.style.setProperty("color", next, "important");
  }
  for (const el of all) {
    if (view.getComputedStyle(el).backgroundColor !== CLEAR) el.style.setProperty("background-color", "transparent", "important");
  }
  return true;
}

const CLEAR = "rgba(0, 0, 0, 0)";

function hasDesign(doc: Document, all: HTMLElement[], view: Window): boolean {
  // Tables inside tables, or marked as layout, place things. A single one holds data.
  if (doc.querySelector('table table, table[role="presentation"], table[role="none"]')) return true;
  return all.some((el) => {
    const { backgroundColor, backgroundImage } = view.getComputedStyle(el);
    if (backgroundImage !== "none") return true;
    const paint = parse(backgroundColor);
    // White is what editors put behind pasted text. It says nothing.
    return !!paint && paint.alpha > 0 && Math.min(...paint.rgb) < 250;
  });
}

function parse(color: string): { rgb: Rgb; alpha: number } | null {
  const n = /^rgba?\(([^)]+)\)$/.exec(color)?.[1].split(/[\s,/]+/).filter(Boolean).map(Number);
  return n && n.length >= 3 && n.every(Number.isFinite) ? { rgb: [n[0], n[1], n[2]], alpha: n[3] ?? 1 } : null;
}

const DARK: Rgb = [12, 12, 12];
const WHITE: Rgb = [255, 255, 255];
const READABLE = 4.5;

/** The same hue with its lightness turned over. What could be read on white can be read
 *  on the dark background, and what was hidden on white stays hidden. */
export function onDark(color: string): string | null {
  const from = parse(color);
  if (!from || from.alpha === 0) return null;
  const [h, s, l] = toHsl(from.rgb);
  let light = 1 - l * 0.95;
  if (contrast(from.rgb, WHITE) >= READABLE) while (light < 1 && contrast(toRgb(h, s, light), DARK) < READABLE) light += 0.02;
  return `rgb(${toRgb(h, s, Math.min(light, 1)).join(" ")} / ${from.alpha})`;
}

function contrast(a: Rgb, b: Rgb): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

function luminance(rgb: Rgb): number {
  const [r, g, b] = rgb.map((v) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function toHsl(rgb: Rgb): [number, number, number] {
  const [r, g, b] = rgb.map((v) => v / 255);
  const max = Math.max(r, g, b);
  const span = max - Math.min(r, g, b);
  const l = max - span / 2;
  if (!span) return [0, 0, l];
  const h = max === r ? ((g - b) / span + 6) % 6 : max === g ? (b - r) / span + 2 : (r - g) / span + 4;
  return [h * 60, span / (1 - Math.abs(2 * l - 1)), l];
}

function toRgb(h: number, s: number, l: number): Rgb {
  const at = (n: number) => {
    const k = (n + h / 30) % 12;
    return Math.round(255 * (l - s * Math.min(l, 1 - l) * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
  };
  return [at(0), at(8), at(4)];
}
