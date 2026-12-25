import type { Address } from "../../lib/types";

const EMAIL = /^[^\s@<>()[\]\\,;:"]+@[^\s@<>()[\]\\,;:"]+$/;

export function isValidEmail(email: string): boolean {
  if (!EMAIL.test(email) || email.length > 254) return false;
  const [local, domain] = email.split("@");
  const dotsOk = (part: string) => !part.startsWith(".") && !part.endsWith(".") && !part.includes("..");
  const labels = domain.split(".");
  return (
    dotsOk(local) && dotsOk(domain) && labels.length > 1 && labels[labels.length - 1].length > 1 &&
    labels.every((label) => !label.startsWith("-") && !label.endsWith("-"))
  );
}

/** Splits on commas, semicolons, tabs and new lines, except inside quotes and angle brackets. */
function split(text: string): { text: string; end: string }[] {
  const pieces: { text: string; end: string }[] = [];
  let piece = "";
  let closer = "";
  for (let i = 0; i < text.length; i++) {
    const char = text[i];
    if (closer) {
      if (char === closer) closer = "";
      piece += char;
      continue;
    }
    // An opening mark that never closes on its line is ordinary text.
    const rest = text.slice(i + 1).split("\n", 1)[0];
    if (char === '"' && rest.includes('"')) closer = '"';
    else if (char === "<" && /^[^<]*>/.test(rest)) closer = ">";
    if (/[,;\n\r\t]/.test(char)) {
      pieces.push({ text: piece, end: char });
      piece = "";
    } else piece += char;
  }
  pieces.push({ text: piece, end: "" });
  return pieces.map((p) => ({ ...p, text: p.text.trim() })).filter((p) => p.text);
}

const cleanEmail = (text: string) => text.trim().replace(/^mailto:/i, "");
const cleanName = (text: string) => text.trim().replace(/^(["'])(.*)\1$/s, "$2").replace(/\\(["\\])/g, "$1").trim();

function toAddresses(text: string): Address[] {
  const angled = /^(.*)<([^<>]*)>$/s.exec(text);
  if (angled) {
    const email = cleanEmail(angled[2]);
    const name = cleanName(angled[1]);
    return [{ name: name.toLowerCase() === email.toLowerCase() ? "" : name, email }];
  }
  const words = text.split(/\s+/);
  if (words.length > 1) {
    if (words.every((word) => word.includes("@"))) return words.map((word) => ({ name: "", email: cleanEmail(word) }));
    const last = cleanEmail(words[words.length - 1]);
    if (isValidEmail(last)) return [{ name: cleanName(words.slice(0, -1).join(" ")), email: last }];
  }
  return [{ name: "", email: cleanEmail(text) }];
}

/** Reads typed or pasted recipients. What is not an address is kept, so it can be shown as wrong. */
export function parseAddresses(text: string): Address[] {
  const pieces = split(text);
  const out: Address[] = [];
  for (let i = 0; i < pieces.length; i++) {
    const { text: piece, end } = pieces[i];
    const next = pieces[i + 1];
    // Unquoted "Doe, Jane <jane@example.com>" is one person.
    if (end === "," && next && /^\p{Lu}[\p{L}'’ -]*$/u.test(piece) && /^[^@<]+<[^<>]+@[^<>]+>$/.test(next.text)) {
      pieces[i + 1] = { ...next, text: `${piece}, ${next.text}` };
      continue;
    }
    out.push(...toAddresses(piece));
  }
  return out;
}

export function addTo(list: Address[], added: Address[]): Address[] {
  const seen = new Set(list.map((a) => a.email.toLowerCase()));
  return [...list, ...added.filter((a) => !seen.has(a.email.toLowerCase()) && seen.add(a.email.toLowerCase()))];
}

export function formatAddress({ name, email }: Address): string {
  if (!name) return email;
  return `${/[",;<>@]/.test(name) ? `"${name.replace(/(["\\])/g, "\\$1")}"` : name} <${email}>`;
}
