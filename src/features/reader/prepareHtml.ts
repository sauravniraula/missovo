import { safeUrl } from "../../lib/links";

// Turns the HTML of a message into the document its frame shows. The core has
// cleaned it already; nothing here relies on that. Three layers, each enough on
// its own to stop code: the frame's sandbox has no allow-scripts, the policy
// below forbids everything but inline styles and images, and this pass removes
// what could run, load or navigate. Links lose their href, so the frame has
// nothing it could follow; HtmlBody draws the clickable areas above it.

const DROP =
  "script, noscript, template, meta, base, link, title, iframe, frame, frameset, object, embed, applet, portal, fencedframe, " +
  "audio, video, source, track, canvas, svg, math, input, select, textarea, dialog, slot";
const UNWRAP = "form, button, fieldset, label, marquee";
const DROP_ATTRIBUTES = new Set([
  "href", "xlink:href", "srcset", "action", "formaction", "target", "ping", "autofocus", "tabindex", "contenteditable",
  "accesskey", "draggable", "popover", "srcdoc", "data-link", "data-quoted", "data-quotes", "data-plain", "lowsrc", "dynsrc", "longdesc",
]);
const IMAGE_DATA = /^data:image\/(?:png|jpe?g|gif|webp|avif|bmp|x-icon|vnd\.microsoft\.icon|svg\+xml)[;,]/i;

export const policy = (images: boolean) =>
  `default-src 'none'; style-src 'unsafe-inline'; img-src data:${images ? " https: http:" : ""}; form-action 'none'; base-uri 'none'`;

const BASE_CSS = `
html { color-scheme: light; background: #fff; overflow: hidden !important; height: auto !important; -webkit-text-size-adjust: 100%; }
body { margin: 0; height: auto !important; color: #0a0a0a; font: 13px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  overflow-wrap: break-word; -webkit-user-select: text; user-select: text; cursor: auto; }
img:not([width]):not([style*="width"]) { max-width: 100%; height: auto; }
pre { white-space: pre-wrap; }
[data-link] { color: #0b57a4; text-decoration: underline; }
blockquote[type="cite"], .gmail_quote blockquote { margin: 8px 0 0; padding-left: 12px; border-left: 1px solid #c9c9c9; }
html:not([data-quotes]) [data-quoted] { display: none !important; }
::selection { background: #d4d4d4; }
html[data-plain] { background: var(--bg); }
html[data-plain="dark"] { color-scheme: dark !important; }
html[data-plain] body { max-width: 68ch; color: var(--text); font: var(--fs-body)/1.6 var(--font); -webkit-font-smoothing: antialiased; }
html[data-plain] [data-link] { color: var(--accent-text); text-decoration-color: color-mix(in srgb, currentColor 40%, transparent); text-underline-offset: 2px; }
html[data-plain] :is(ul, ol) { padding-left: 24px; }
html[data-plain] :is(pre, code) { font-family: var(--font-mono); font-size: 12.5px; }
html[data-plain] table:not([cellpadding]) :is(th, td) { padding: 3px 16px 3px 0; text-align: start; }
html[data-plain] hr { margin: 20px 0; border: 0; border-top: 1px solid var(--line); }
html[data-plain] blockquote { border-color: var(--line-strong); }
html[data-plain] body > p:empty:first-child { display: none; }
html[data-plain] body > :first-child, html[data-plain] body > p:empty:first-child + *, html[data-plain] body > div:first-child > :first-child { margin-top: 0; }
html[data-plain] ::selection { background: var(--bg-selected); }`;

export interface Prepared {
  srcdoc: string;
  /** Images still waiting for permission. */
  blocked: number;
  hasQuote: boolean;
}

export const contentIds = (html: string) => new Set([...html.matchAll(/\bcid:([^"'\s>)]+)/gi)].map((m) => cleanId(m[1])));

function cleanId(raw: string): string {
  try {
    return decodeURIComponent(raw).replace(/^<|>$/g, "");
  } catch {
    return raw;
  }
}

function unwrap(el: Element) {
  const parent = el.parentNode;
  if (!parent) return;
  while (el.firstChild) parent.insertBefore(el.firstChild, el);
  el.remove();
}

/** Pictures the message brought along, used from CSS. Unknown ones become empty. */
const inlineCss = (css: string, inline: Record<string, string>) =>
  css.replace(/url\(\s*(["']?)cid:([^"')\s]+)\1\s*\)/gi, (_, __, id: string) => {
    const data = inline[cleanId(id)];
    return data && IMAGE_DATA.test(data) && !/["'()\\\s]/.test(data) ? `url("${data}")` : "none";
  });

export function prepareHtml(html: string, images: boolean, inline: Record<string, string>): Prepared {
  // A parsed document is inert: nothing in it runs or loads.
  const doc = new DOMParser().parseFromString(html, "text/html");
  doc.querySelectorAll(DROP).forEach((el) => el.remove());
  doc.querySelectorAll(UNWRAP).forEach(unwrap);

  let blocked = 0;
  for (const el of doc.querySelectorAll("*")) {
    const link = el.localName === "a" || el.localName === "area" ? safeUrl(el.getAttribute("href") ?? "") : null;
    for (const name of el.getAttributeNames()) {
      if (name.startsWith("on") || DROP_ATTRIBUTES.has(name)) el.removeAttribute(name);
    }
    if (link) el.setAttribute("data-link", link.href);

    const css = el.getAttribute("style");
    if (css && /cid:/i.test(css)) el.setAttribute("style", inlineCss(css, inline));
    if (el.localName === "style" && /cid:/i.test(el.textContent ?? "")) el.textContent = inlineCss(el.textContent!, inline);
    const background = el.getAttribute("background")?.trim() ?? "";
    if (background) {
      const data = /^cid:/i.test(background) ? inline[cleanId(background.slice(4))] : background;
      if (data && IMAGE_DATA.test(data)) el.setAttribute("background", data);
      else el.removeAttribute("background");
    }

    const src = el.getAttribute("src")?.trim() ?? "";
    const held = el.getAttribute("data-remote-src") ?? "";
    el.removeAttribute("src");
    el.removeAttribute("data-remote-src");
    if (el.localName !== "img") continue;
    if (/^cid:/i.test(src)) {
      const data = inline[cleanId(src.slice(4))];
      if (data && IMAGE_DATA.test(data)) el.setAttribute("src", data);
    } else if (IMAGE_DATA.test(src)) {
      el.setAttribute("src", src);
    } else {
      const remote = safeUrl(held || src);
      if (!remote || remote.protocol === "mailto:") continue;
      if (images) el.setAttribute("src", remote.href);
      else blocked++;
    }
  }

  const hasQuote = markQuote(doc);
  const meta = (name: string, content: string, http = false) => {
    const el = doc.createElement("meta");
    el.setAttribute(http ? "http-equiv" : "name", name);
    el.setAttribute("content", content);
    return el;
  };
  const style = doc.createElement("style");
  style.textContent = BASE_CSS;
  // The policy comes first: it only covers what follows it.
  doc.head.prepend(meta("Content-Security-Policy", policy(images), true), meta("referrer", "no-referrer"), style);
  return { srcdoc: `<!doctype html>${doc.documentElement.outerHTML}`, blocked, hasQuote };
}

/** Marks the earlier messages a reply carries along. Forwarded mail stays open. */
function markQuote(doc: Document): boolean {
  const quote = [...doc.querySelectorAll('.gmail_quote, blockquote[type="cite"]')].find((el) => !el.parentElement?.closest(".gmail_quote, blockquote"));
  if (!quote) return false;
  if (/^[\s-]*(?:begin )?forwarded message/i.test(quote.textContent ?? "")) return false;
  const range = doc.createRange();
  range.setStart(doc.body, 0);
  range.setEndBefore(quote);
  const before = range.cloneContents();
  range.setStartAfter(quote);
  range.setEnd(doc.body, doc.body.childNodes.length);
  before.querySelectorAll("style").forEach((el) => el.remove());
  // Text below the quote answers it, and would make no sense without it.
  if (!(before.textContent?.trim() || before.querySelector("img")) || range.cloneContents().textContent?.trim()) return false;
  quote.setAttribute("data-quoted", "");
  const line = quote.previousElementSibling;
  if (line?.matches(".gmail_attr")) line.setAttribute("data-quoted", "");
  return true;
}
