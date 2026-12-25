// Small matcher for command names. Every word of the query has to match
// somewhere; letters that merely occur in order across a label do not count
// unless they start a word, which keeps the list free of noise.

export interface Match {
  score: number;
  /** Indexes into the label, for highlighting. */
  hits: number[];
}

/** Lower case without accents, one code unit in and one out so indexes hold. */
const fold = (text: string) => text.split("").map((c) => (c.normalize("NFD")[0] ?? c).toLowerCase()[0] ?? c).join("");
const isWord = (c: string | undefined) => c !== undefined && /[\p{L}\p{N}]/u.test(c);
const range = (from: number, length: number) => Array.from({ length }, (_, i) => from + i);

function matchWord(word: string, text: string): Match | null {
  const starts = range(0, text.length).filter((i) => isWord(text[i]) && !isWord(text[i - 1]));

  const prefix = starts.findIndex((i) => text.startsWith(word, i));
  if (prefix >= 0) {
    const at = starts[prefix];
    const whole = !isWord(text[at + word.length]);
    return { score: 100 - Math.min(prefix, 5) * 6 + (whole ? 10 : 0), hits: range(at, word.length) };
  }

  // Word starts: "gti" finds "Go to inbox".
  const jump = (i: number, from: number): number[] | null => {
    if (i === word.length) return [];
    const next = from > 0 && text[from] === word[i] ? [from] : [];
    for (const at of [...next, ...starts.filter((s) => s > from && text[s] === word[i])]) {
      const rest = jump(i + 1, at + 1);
      if (rest) return [at, ...rest];
    }
    return null;
  };
  if (word.length > 1 && word.length <= 12) {
    for (const at of starts) {
      if (text[at] !== word[0]) continue;
      const rest = jump(1, at + 1);
      if (rest) return { score: 60, hits: [at, ...rest] };
    }
  }

  if (word.length > 2) {
    const inside = text.indexOf(word);
    if (inside >= 0) return { score: 40, hits: range(inside, word.length) };

    // A dropped letter: "setings".
    for (const at of starts) {
      const hits: number[] = [];
      for (let i = at; i < text.length && hits.length < word.length; i++) {
        if (text[i] === word[hits.length]) hits.push(i);
        else if (i === at) break;
      }
      if (hits.length === word.length && hits[hits.length - 1] - at < word.length + 3) return { score: 15, hits };
    }
  }
  return null;
}

/** Null when the query does not match. `keywords` match at a lower rank. */
export function match(query: string, label: string, keywords = ""): Match | null {
  const words = fold(query).split(/\s+/).filter(Boolean);
  if (!words.length) return { score: 0, hits: [] };
  const text = fold(label);
  const extra = fold(keywords);
  let score = 0;
  const hits: number[] = [];
  for (const word of words) {
    const direct = matchWord(word, text);
    if (direct) {
      score += direct.score;
      hits.push(...direct.hits);
      continue;
    }
    const other = extra ? matchWord(word, extra) : null;
    if (!other || other.score < 40) return null;
    score += other.score * 0.6;
  }
  // Shorter labels are closer to what was typed.
  return { score: score / words.length - Math.min(label.length, 60) / 20, hits };
}
