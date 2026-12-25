import { SERVER_NAME } from "../mcp/names";

const quote = (word: string) => (/^[\w@%+=:,./-]+$/.test(word) ? word : `'${word.replace(/'/g, "'\\''")}'`);

/** Adds the server to Claude Code, for every project. https://code.claude.com/docs/en/mcp */
export const claudeCodeCommand = (url: string) => `claude mcp add --transport http --scope user ${SERVER_NAME} ${quote(url)}`;

/** For ~/.cursor/mcp.json, which Grok Build kept from Cursor. https://docs.grok.com/build/agents-window/mcp */
export const cursorConfig = (url: string) => JSON.stringify({ mcpServers: { [SERVER_NAME]: { url } } }, null, 2);

/** What an app in a cloud needs: the public address, with the server's path unless it has one. */
export function cloudAddress(publicUrl: string): string {
  const url = new URL(publicUrl);
  if (url.pathname === "/") url.pathname = "/mcp";
  return url.href;
}

export function portProblem(text: string): string | null {
  const port = Number(text);
  return /^\d+$/.test(text) && port >= 1024 && port <= 65535 ? null : "Enter a number from 1024 to 65535.";
}

export function publicUrlProblem(text: string): string | null {
  if (!text) return null;
  try {
    if (new URL(text).protocol === "https:") return null;
  } catch {
    // Not an address at all.
  }
  return "Enter an address that starts with https://, or leave this empty.";
}
