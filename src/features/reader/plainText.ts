// Splits plain text into the writer's own words and what they quoted, and
// finds the links in it.

export interface Part { quote: boolean; text: string }

const ATTRIBUTION = /(?:\bwrote|\bschrieb|\bskrev|\bescribió|\ba écrit|\bscrisse|\bschreef|\bskrifaði)\s*:\s*$/i;
const ORIGINAL = /^-{2,}\s*original message\s*-{2,}\s*$/i;

/** Quoted runs together with the "… wrote:" line that introduces them. */
export function splitQuotes(text: string): Part[] {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const quoted = lines.map((line) => line.startsWith(">"));

  for (let i = 0; i < lines.length; i++) {
    if (!quoted[i] || (i > 0 && quoted[i - 1])) continue;
    let above = i - 1;
    while (above >= 0 && !lines[above].trim()) above--;
    if (above < 0) continue;
    // Mail programs wrap the line, so "wrote:" can sit on its own.
    if (ATTRIBUTION.test(lines[above])) {
      const first = above > 0 && lines[above - 1].trim() && !quoted[above - 1] && !/^\s*(on|am|den|le|el|il|op)\b/i.test(lines[above]) ? above - 1 : above;
      for (let k = first; k < i; k++) quoted[k] = true;
    }
  }
  // Blank lines between two quoted lines belong to the quote.
  for (let i = 1; i < lines.length; i++) {
    if (quoted[i] || lines[i].trim() || !quoted[i - 1]) continue;
    let next = i;
    while (next < lines.length && !lines[next].trim()) next++;
    if (next < lines.length && quoted[next]) quoted.fill(true, i, next);
    i = next;
  }
  const original = lines.findIndex((line) => ORIGINAL.test(line));
  if (original > 0) quoted.fill(true, original);

  const parts: Part[] = [];
  let start = 0;
  for (let i = 1; i <= lines.length; i++) {
    if (i < lines.length && quoted[i] === quoted[start]) continue;
    const body = lines.slice(start, i).join("\n").replace(/^(?:[ \t]*\n)+/, "").trimEnd();
    if (body) parts.push({ quote: quoted[start], text: body });
    start = i;
  }
  return parts;
}

export const unquote = (text: string) => text.split("\n").map((line) => line.replace(/^> ?/, "")).join("\n");

export type Piece = string | { text: string; url: string };

// Bounded repeats: the text comes from strangers.
const LINK = /https?:\/\/[^\s<>"]{1,4000}|\bwww\.[^\s<>"]{1,2000}|(?<![\w.+-])[\w.+-]{1,64}@(?:[\p{L}\p{N}-]{1,63}\.){1,8}\p{L}{2,24}/giu;

export function linkify(text: string): Piece[] {
  const pieces: Piece[] = [];
  let at = 0;
  for (const match of text.matchAll(LINK)) {
    let found = match[0];
    const web = /^(https?:|www\.)/i.test(found);
    if (web) {
      found = found.replace(/[.,;:!?'*_\]}»”’]+$/, "");
      // A closing bracket belongs to the sentence unless the link opened it.
      while (found.endsWith(")") && found.split(")").length > found.split("(").length) found = found.slice(0, -1).replace(/[.,;:!?]+$/, "");
    }
    if (found.length < 5) continue;
    if (match.index > at) pieces.push(text.slice(at, match.index));
    pieces.push({ text: found, url: !web ? `mailto:${found}` : /^www/i.test(found) ? `https://${found}` : found });
    at = match.index + found.length;
  }
  if (at < text.length) pieces.push(text.slice(at));
  return pieces;
}
