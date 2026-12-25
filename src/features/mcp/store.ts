import { create } from "zustand";
import { call, errorText } from "../../lib/api";
import { nowSeconds } from "../../lib/format";
import type { ConnectedApp, ConnectRequest, McpPermissions, McpServerInfo } from "../../lib/types";

interface McpState {
  server: McpServerInfo | null;
  apps: ConnectedApp[];
  requests: ConnectRequest[];
  /** Why the server state or the apps could not be read. */
  error: string | null;
}
export const useMcp = create<McpState>()(() => ({ server: null, apps: [], requests: [], error: null }));

let running: Promise<void> | null = null;
/** Set when something changed after the running requests left, so their answers may be old. */
let stale = false;

/** Reads everything again. Mounted once by ConnectRequests, at start and on mcp:changed. */
export function loadMcp(): Promise<void> {
  stale = true;
  running ??= (async () => {
    while (stale) {
      stale = false;
      const [main, asked] = await Promise.allSettled([
        Promise.all([call("mcp_server", {}), call("mcp_apps", {})]),
        call("mcp_requests", {}),
      ]);
      if (stale) continue;
      if (main.status === "fulfilled") useMcp.setState({ server: main.value[0], apps: main.value[1], error: null });
      else useMcp.setState({ error: errorText(main.reason) });
      if (asked.status === "fulfilled") useMcp.setState({ requests: asked.value.filter((r) => r.expiresAt > nowSeconds()) });
      else console.error(asked.reason);
    }
    running = null;
  })();
  return running;
}

/** Puts in what a command answered, over anything still being read. */
export function putMcp(change: (state: McpState) => Partial<McpState>) {
  useMcp.setState(change);
  stale = true;
}

/** Requests answered here. Any other that disappears has ended by itself. */
export const answered = new Set<string>();

export const dropRequest = (id: string) => putMcp((s) => ({ requests: s.requests.filter((r) => r.id !== id) }));

/** `permissions` null refuses. Rejects when the core did not take the answer. */
export async function answerRequest(id: string, permissions: McpPermissions | null): Promise<void> {
  // First, since the core may report the change before the command returns.
  answered.add(id);
  try {
    await call("answer_mcp_request", { id, permissions });
  } catch (error) {
    answered.delete(id);
    throw error;
  }
  dropRequest(id);
}
