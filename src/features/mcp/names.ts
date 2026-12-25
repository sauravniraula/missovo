/** The product as people read it, and as apps list its server. MCP screens name it only through these. */
export const APP_NAME = "Opentelex";
export const SERVER_NAME = "opentelex";

/** Characters that show nothing, or change the order of what is around them. */
const HIDDEN = /[\p{C}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}\u2800]|(?! )\p{Zs}/u;
const MARK = /\p{M}/u;

/**
 * Text another app chose, safe to read: hidden characters are spelled out, stacked accents too,
 * and the length is capped. Always say that it is the app's own claim.
 */
export function claimed(raw: string, max = 60): string {
  let out = "";
  let marks = 0;
  for (const char of raw) {
    marks = MARK.test(char) ? marks + 1 : 0;
    const code = char.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0");
    const shown = HIDDEN.test(char) || marks > 2 ? `[U+${code}]` : char;
    if (out.length + shown.length > max) return `${out.trimEnd()}\u2026`;
    out += shown;
  }
  return out.trim() || "No name given";
}

/** The core says "this computer" for a loopback address and gives the host name otherwise. */
export const isLocal = (returnsTo: string) => returnsTo === "this computer";
/** Host names are at most 253 characters, so the end, which says who owns it, is never cut. */
export const hostName = (returnsTo: string) => claimed(returnsTo, 253);
