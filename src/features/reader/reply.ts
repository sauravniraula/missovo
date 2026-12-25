import { fullTime, sameEmail } from "../../lib/format";
import type { Account, Address, Draft, Message } from "../../lib/types";

export type ReplyKind = "reply" | "replyAll" | "forward";

const PREFIXES = /^(?:\s*(?:re|aw|sv|vs|antw|odp|rif|fwd?|wg|tr|rv|enc)\s*(?:\[\d+\])?\s*[:：]\s*)+/i;

/** One prefix, however many the subject has collected. */
export function prefixed(prefix: "Re" | "Fwd", subject: string): string {
  return `${prefix}: ${subject.replace(PREFIXES, "").trim()}`.trim();
}

const formatted = (a: Address) => (a.name.trim() ? `${a.name.trim()} <${a.email}>` : a.email);
const list = (all: Address[]) => all.map(formatted).join(", ");

export const isOwn = (a: Address, accounts: Account[]) => accounts.some((account) => sameEmail(account.email, a.email));

function recipients(kind: "reply" | "replyAll", message: Message, accounts: Account[]): { to: Address[]; cc: Address[] } {
  const mine = message.outgoing || isOwn(message.from, accounts);
  // Answering our own message continues it, so it goes to the same people.
  const sender = mine && message.to.length ? message.to : message.replyTo.length ? message.replyTo : [message.from];

  const seen = new Set<string>();
  const fresh = (all: Address[]) =>
    all.filter((a) => {
      const key = a.email.trim().toLowerCase();
      if (!key || seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  const others = (all: Address[]) => all.filter((a) => !isOwn(a, accounts));

  if (kind === "reply") return { to: fresh(sender), cc: [] };
  const to = fresh([...others(sender), ...others(message.to)]);
  const cc = fresh(others(message.cc));
  if (to.length) return { to, cc };
  // Only our own addresses, or everyone else was in cc.
  return cc.length ? { to: cc, cc: [] } : { to: fresh(sender), cc: [] };
}

/** The message as text. The core fills it from what the HTML shows and leaves out
 *  hidden text, so an empty one stays empty: falling back to the HTML would
 *  put words into a reply that the user never saw. */
export function messageText(message: Message): string {
  return message.text.replace(/\r\n?/g, "\n").trimEnd();
}

const quoted = (text: string) => text.split("\n").map((line) => (line.startsWith(">") ? `>${line}` : `> ${line}`.trimEnd())).join("\n");

export function replyDraft(kind: ReplyKind, message: Message, accounts: Account[]): Partial<Draft> {
  const signature = accounts.find((a) => a.id === message.accountId)?.signature.replace(/\r\n/g, "\n").trim();
  const top = signature ? `\n\n${signature}\n\n` : "\n\n";
  const text = messageText(message);
  if (kind === "forward") {
    const head = [
      "---------- Forwarded message ----------",
      `From: ${formatted(message.from)}`,
      `Date: ${fullTime(message.date)}`,
      `Subject: ${message.subject}`,
      `To: ${list(message.to)}`,
      ...(message.cc.length ? [`Cc: ${list(message.cc)}`] : []),
    ];
    return {
      accountId: message.accountId, to: [], cc: [], subject: prefixed("Fwd", message.subject), inReplyTo: null,
      body: `${top}${head.join("\n")}\n\n${text}`,
    };
  }
  return {
    accountId: message.accountId, ...recipients(kind, message, accounts), subject: prefixed("Re", message.subject), inReplyTo: message.id,
    body: text ? `${top}On ${fullTime(message.date)}, ${formatted(message.from)} wrote:\n${quoted(text)}` : top,
  };
}
