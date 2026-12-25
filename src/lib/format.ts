import type { Address, Folder } from "./types";

const DAY = 86_400;
const fmt = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(undefined, options);
const time = fmt({ hour: "numeric", minute: "2-digit" });
const weekday = fmt({ weekday: "short" });
const dayMonth = fmt({ day: "numeric", month: "short" });
const dayMonthYear = fmt({ day: "numeric", month: "short", year: "numeric" });
const full = fmt({ weekday: "long", day: "numeric", month: "long", year: "numeric", hour: "numeric", minute: "2-digit" });
const soon = fmt({ weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });

export const nowSeconds = () => Math.floor(Date.now() / 1000);

export function startOfDay(date: Date): number {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime() / 1000;
}

/** Whole days between a timestamp and today: 0 today, 1 yesterday. */
export function daysAgo(ts: number): number {
  return Math.round((startOfDay(new Date()) - startOfDay(new Date(ts * 1000))) / DAY);
}

/** For lists: 14:05, Mon, 3 Dec, 3 Dec 2024. */
export function shortTime(ts: number): string {
  const date = new Date(ts * 1000);
  const days = daysAgo(ts);
  if (days === 0) return time.format(date);
  if (days > 0 && days < 7) return weekday.format(date);
  return (date.getFullYear() === new Date().getFullYear() ? dayMonth : dayMonthYear).format(date);
}

/** For message headers and tooltips. */
export const fullTime = (ts: number) => full.format(new Date(ts * 1000));
/** For things that will happen: Fri, 8 Jan, 08:00. */
export const futureTime = (ts: number) => soon.format(new Date(ts * 1000));

/** 4 min ago, 3 h ago, then a short date. */
export function relativeTime(ts: number): string {
  const seconds = nowSeconds() - ts;
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < DAY) return `${Math.floor(seconds / 3600)} h ago`;
  return shortTime(ts);
}

export function fileSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  if (bytes < 1_000_000) return `${Math.round(bytes / 1000)} KB`;
  return `${(bytes / 1_000_000).toFixed(1)} MB`;
}

/** Providers call it Sent Mail, Sent Items or Sent Messages. */
export const folderName = (f: Folder) => (f.role === "sent" ? "Sent" : f.name);

export const addressName = (a: Address) => a.name.trim() || a.email;

export function initials(a: Address): string {
  const words = addressName(a).replace(/@.*/, "").split(/[\s._-]+/).filter(Boolean);
  return ((words[0]?.[0] ?? "?") + (words.length > 1 ? words[words.length - 1][0] : "")).toUpperCase();
}

/** Compares addresses ignoring case and a +tag. */
export function sameEmail(a: string, b: string): boolean {
  const clean = (s: string) => s.trim().toLowerCase().replace(/\+[^@]*@/, "@");
  return clean(a) === clean(b);
}
