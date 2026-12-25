import type { Endpoint, Security, ServerSettings } from "../../lib/types";

export type Side = "imap" | "smtp";
/** Settings while being edited. The port is text until it is checked. */
export interface ServerForm {
  username: string;
  imap: { host: string; port: string; security: Security };
  smtp: { host: string; port: string; security: Security };
}
/** Keys are "username", "imap.host", "smtp.port" and so on. */
export type Problems = Partial<Record<string, string>>;

export const SIDE_NAME: Record<Side, string> = { imap: "Incoming mail (IMAP)", smtp: "Outgoing mail (SMTP)" };
const PORTS: Record<Side, Record<Security, number>> = {
  imap: { tls: 993, starttls: 143, none: 143 },
  smtp: { tls: 465, starttls: 587, none: 25 },
};

export const looksLikeEmail = (text: string) => /^[^\s@]+@[^\s@]+\.[^\s@.]+$/.test(text) || /^[^\s@]+@localhost$/.test(text);
export const domainOf = (email: string) => email.slice(email.lastIndexOf("@") + 1).toLowerCase();

export const isLocalHost = (host: string) =>
  /^(localhost|127(\.\d{1,3}){3}|\[?::1\]?)$/i.test(host.trim());

/** A starting point to edit when detection gives nothing. */
export function guessServer(email: string): ServerSettings {
  const domain = domainOf(email);
  return {
    provider: "imap",
    username: email,
    imap: { host: `imap.${domain}`, port: PORTS.imap.tls, security: "tls" },
    smtp: { host: `smtp.${domain}`, port: PORTS.smtp.tls, security: "tls" },
    auth: ["password"],
    hint: null,
    helpUrl: null,
  };
}

export function toForm({ username, imap, smtp }: ServerSettings): ServerForm {
  const text = (e: Endpoint) => ({ ...e, port: String(e.port) });
  return { username, imap: text(imap), smtp: text(smtp) };
}

/** Applies an edit to one server. Keeps the port in step with the security
 *  while it is a standard one, and drops "none" for anything but this computer. */
export function editEndpoint(side: Side, now: ServerForm[Side], change: Partial<ServerForm[Side]>): ServerForm[Side] {
  const next = { ...now, ...change };
  if (next.security === "none" && !isLocalHost(next.host)) next.security = "tls";
  if (next.security !== now.security && now.port === String(PORTS[side][now.security])) {
    next.port = String(PORTS[side][next.security]);
  }
  return next;
}

export function checkForm(form: ServerForm): Problems {
  const problems: Problems = {};
  if (!form.username.trim()) problems.username = "Enter a username.";
  for (const side of ["imap", "smtp"] as const) {
    const { host, port } = form[side];
    if (!host.trim()) problems[`${side}.host`] = "Enter a server.";
    else if (/[\s/@]/.test(host.trim())) problems[`${side}.host`] = "Enter only the server name.";
    if (!/^\d{1,5}$/.test(port.trim()) || +port < 1 || +port > 65535) problems[`${side}.port`] = "1 to 65535";
  }
  return problems;
}

export function fromForm(base: ServerSettings, form: ServerForm): ServerSettings {
  const endpoint = (e: ServerForm[Side]): Endpoint => ({ host: e.host.trim(), port: Number(e.port), security: e.security });
  return { ...base, username: form.username.trim(), imap: endpoint(form.imap), smtp: endpoint(form.smtp) };
}

export interface ServerError { side: Side | null; title: string; text: string }

/** Works out which server a rejection is about. The core starts those with
 *  "Incoming mail (IMAP):" or "Outgoing mail (SMTP):". */
export function explain(message: string, server: Pick<ServerSettings, Side>): ServerError {
  const { imap, smtp } = server;
  const names = (word: RegExp, host: string, other: string) =>
    word.test(message) || (host !== other && message.toLowerCase().includes(host.toLowerCase()));
  const incoming = names(/\bimap\b|\bincoming\b/i, imap.host, smtp.host);
  const outgoing = names(/\bsmtp\b|\boutgoing\b/i, smtp.host, imap.host);
  const side = incoming === outgoing ? null : incoming ? "imap" : "smtp";
  const text = message.replace(/^(Incoming mail \(IMAP\)|Outgoing mail \(SMTP\)):\s*/, "");
  if (side === "imap") return { side, title: `Problem with the incoming mail server, ${imap.host}`, text };
  if (side === "smtp") return { side, title: `Problem with the outgoing mail server, ${smtp.host}`, text };
  const where = imap.host === smtp.host ? imap.host : `${imap.host} and ${smtp.host}`;
  return { side, title: `Could not sign in with ${where}`, text };
}
