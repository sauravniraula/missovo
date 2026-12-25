// Where things are in a plain-text body: the writer's own words, the signature
// and the quoted original.

interface Range { start: number; end: number }

const FORWARD = /^(-{3,}\s*(forwarded|original) message\s*-{3,}|begin forwarded message:)\s*$/im;

/** Start of the quoted original with its "wrote:" line, or the end of the body. */
export function quoteStart(body: string): number {
  const lines = body.split("\n");
  const offset = (line: number) => lines.slice(0, line).reduce((sum, l) => sum + l.length + 1, 0);
  let start = body.length;
  const first = lines.findIndex((line) => line.startsWith(">"));
  if (first >= 0) {
    let at = first;
    let above = first - 1;
    while (above >= 0 && !lines[above].trim()) above--;
    if (above >= 0 && lines[above].trimEnd().endsWith(":")) {
      at = above;
      // The line may have wrapped in front of "wrote:".
      if (/^\s*wrote:\s*$/i.test(lines[above]) && above > 0) at = above - 1;
    }
    start = offset(at);
  }
  const forward = FORWARD.exec(body);
  return forward ? Math.min(forward.index, start) : start;
}

const tidy = (signature: string) => signature.replace(/\r\n/g, "\n").trim();

/** The untouched signature, on lines of its own above the quote. */
export function findSignature(body: string, signature: string): Range | null {
  const text = tidy(signature);
  if (!text) return null;
  const head = body.slice(0, quoteStart(body));
  const start = head.lastIndexOf(text);
  const end = start + text.length;
  if (start < 0 || (start > 0 && head[start - 1] !== "\n") || /^[^\n]*\S/.test(head.slice(end))) return null;
  return { start, end };
}

/** Parts of the body the writer is responsible for. */
export function ownRanges(body: string, signature: string): Range[] {
  const sign = findSignature(body, signature);
  const quote = quoteStart(body);
  const ranges = sign ? [{ start: 0, end: sign.start }, { start: sign.end, end: quote }] : [{ start: 0, end: quote }];
  if (quote < body.length && !FORWARD.test(body.slice(quote))) {
    // Answers written between or below quoted lines.
    let at = quote;
    let inQuote = false;
    for (const line of body.slice(quote).split("\n")) {
      if (line.startsWith(">")) inQuote = true;
      else if (inQuote && line.trim()) ranges.push({ start: at, end: at + line.length });
      at += line.length + 1;
    }
  }
  return ranges;
}

export const ownText = (body: string, signature: string) =>
  ownRanges(body, signature).map((r) => body.slice(r.start, r.end)).join("\n").trim();

/** The first body of a new message: room to write, then the signature, then the quote. */
export function startBody(body: string, signature: string): string {
  const text = tidy(signature);
  const quote = quoteStart(body);
  const head = body.slice(0, quote).trimEnd();
  const tail = body.slice(quote);
  const parts = [head];
  if (text && !findSignature(body, text)) parts.push(text);
  if (tail) parts.push(tail);
  return parts.length === 1 ? body : parts.join("\n\n");
}

/** The edit that moves a body to another account's signature. Null when it was edited or there is nothing to do. */
export function swapSignature(body: string, from: string, to: string): (Range & { text: string }) | null {
  const text = tidy(to);
  if (tidy(from) === text) return null;
  if (tidy(from)) {
    const found = findSignature(body, from);
    if (!found) return null;
    if (text) return { ...found, text };
    const gap = /\n{0,2}$/.exec(body.slice(0, found.start))![0].length;
    return { start: found.start - gap, end: found.end, text: "" };
  }
  if (findSignature(body, text)) return null;
  const at = body.slice(0, quoteStart(body)).trimEnd().length;
  return { start: at, end: at, text: `\n\n${text}` };
}

export interface Gap extends Range { text: string }

/** Placeholders such as [date] left to fill in. Skips links, footnotes and tick boxes. */
export function findGaps(text: string, ranges: Range[] = [{ start: 0, end: text.length }]): Gap[] {
  const gaps: Gap[] = [];
  for (const range of ranges) {
    for (const match of text.slice(range.start, range.end).matchAll(/\[([^[\]\n]{2,100})\](?!\()/g)) {
      if (!/\p{L}{2}/u.test(match[1]) || /^sic$/i.test(match[1])) continue;
      const start = range.start + match.index;
      gaps.push({ start, end: start + match[0].length, text: match[0] });
    }
  }
  return gaps;
}

export const mentionsAttachment = (text: string) =>
  /\b(attach(ed|ment|ments|ing)?|enclosed)\b/i.test(text);
