// Decides whether a link in a message may open, and whether to ask first.
import type { Draft } from "./types";

const COMMON_TLDS = new Set(
  ("com org net edu gov mil int io co ai app dev me info biz eu uk us ca au de fr es it nl se no dk fi pl ch at be ie pt " +
    "br mx in jp cn kr ru nz za np shop store online site cloud tech bank xyz").split(" "),
);

/** The parsed URL when it is one we are willing to open, otherwise null. */
export function safeUrl(raw: string): URL | null {
  try {
    const url = new URL(raw.trim());
    return ["http:", "https:", "mailto:"].includes(url.protocol) ? url : null;
  } catch {
    return null;
  }
}

/** A mailto: link as a draft. Only the fields a sender may reasonably fill in. */
export function mailtoDraft(raw: string): Partial<Draft> | null {
  const url = safeUrl(raw);
  if (url?.protocol !== "mailto:") return null;
  const decode = (s: string) => {
    try {
      return decodeURIComponent(s);
    } catch {
      return s;
    }
  };
  const fields = new Map<string, string>();
  for (const pair of url.search.slice(1).split("&")) {
    const at = pair.indexOf("=");
    if (at > 0) fields.set(pair.slice(0, at).toLowerCase(), decode(pair.slice(at + 1)));
  }
  const to = `${decode(url.pathname)},${fields.get("to") ?? ""}`
    .split(",").map((email) => email.trim()).filter((email) => email.includes("@")).map((email) => ({ name: "", email }));
  if (!to.length) return null;
  return { to, subject: (fields.get("subject") ?? "").replace(/[\r\n]+/g, " "), body: fields.get("body") ?? "" };
}

/** Every domain the visible text of a link names. */
export function domainsIn(text: string): string[] {
  const clean = text.normalize("NFKC").replace(/[\u00ad\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g, "");
  const found: string[] = [];
  const pattern = /(https?:\/\/)?(?:[^\s/@]*@)?((?:[\p{L}\p{N}](?:[\p{L}\p{N}-]*[\p{L}\p{N}])?\.)+[\p{L}][\p{L}\p{N}-]+)/giu;
  for (const match of clean.matchAll(pattern)) {
    const host = match[2].toLowerCase();
    const tld = host.slice(host.lastIndexOf(".") + 1);
    if (!match[1] && !host.startsWith("www.") && !COMMON_TLDS.has(tld)) continue;
    // Same punycode form as URL.hostname.
    found.push(safeUrl(`https://${host}`)?.hostname ?? host);
  }
  return found;
}

const bare = (host: string) => host.replace(/^www\./, "").replace(/\.$/, "");

/** The domain the text claims when it differs from where the link goes. */
export function mismatchedDomain(url: URL, visibleText: string): string | null {
  if (url.protocol === "mailto:") return null;
  const target = bare(url.hostname);
  for (const named of domainsIn(visibleText)) {
    const shown = bare(named);
    // example.com -> links.example.com is the same owner. The reverse is not a given.
    if (target !== shown && !target.endsWith(`.${shown}`)) return shown;
  }
  return null;
}
