import { TriangleAlert } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Button, Switch } from "../../components";
import { errorText, on } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { ConnectRequest, McpPermissions } from "../../lib/types";
import "./mcp.css";
import { claimed, hostName, isLocal } from "./names";
import { NOTHING, PERMISSIONS, READING, SendWarning } from "./permissions";
import { answered, answerRequest, dropRequest, loadMcp, useMcp } from "./store";
import { TopDialog } from "./TopDialog";

/** Mounted once, by App. Asks about one app at a time. */
export function ConnectRequests() {
  const requests = useMcp((s) => s.requests);
  const [shownId, setShownId] = useState<string | null>(null);
  // The one on screen stays until it is answered or gone, whatever else arrives.
  const request = requests.find((r) => r.id === shownId) ?? [...requests].sort((a, b) => a.expiresAt - b.expiresAt)[0] ?? null;
  if (request && request.id !== shownId) setShownId(request.id);

  useEffect(() => {
    void loadMcp();
    return on("mcp:changed", () => void loadMcp());
  }, []);

  const last = useRef<ConnectRequest | null>(null);
  useEffect(() => {
    const before = last.current;
    last.current = request;
    if (!before || before.id === request?.id || answered.has(before.id)) return;
    useApp.getState().toast({ text: `The request from \u201c${claimed(before.name)}\u201d has ended. To connect it, start again in that app.` });
  }, [request]);

  return request && <RequestDialog key={request.id} request={request} waiting={requests.length - 1} />;
}

/** False for the first second, and again each time `view` changes or the window comes forward. */
function useSettled(view: unknown): boolean {
  const [settled, setSettled] = useState(false);
  useLayoutEffect(() => {
    let timer = 0;
    const start = () => {
      setSettled(false);
      window.clearTimeout(timer);
      timer = window.setTimeout(() => setSettled(true), 1000);
    };
    start();
    window.addEventListener("focus", start);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("focus", start);
    };
  }, [view]);
  return settled;
}

function useSecondsLeft(until: number): number {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now() / 1000), 500);
    return () => window.clearInterval(timer);
  }, []);
  return Math.max(0, Math.ceil(until - now));
}

function RequestDialog({ request, waiting }: { request: ConnectRequest; waiting: number }) {
  const titleId = useId();
  const [allowed, setAllowed] = useState<McpPermissions>(NOTHING);
  const [askingSend, setAskingSend] = useState(false);
  const [busy, setBusy] = useState<"allow" | "refuse" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const settled = useSettled(askingSend);
  const left = useSecondsLeft(request.expiresAt);
  const name = claimed(request.name);
  const local = isLocal(request.returnsTo);

  useEffect(() => {
    if (left === 0 && !busy) dropRequest(request.id);
  }, [left, busy]);

  const answer = async (permissions: McpPermissions | null) => {
    if (busy) return;
    setBusy(permissions ? "allow" : "refuse");
    setError(null);
    try {
      await answerRequest(request.id, permissions);
      if (permissions) {
        useApp.getState().toast({
          text: `Connected \u201c${name}\u201d.`,
          action: { label: "Show", run: () => useApp.getState().openSettings("mcp") },
        });
      }
    } catch (reason) {
      const text = errorText(reason);
      await loadMcp();
      if (!useMcp.getState().requests.some((r) => r.id === request.id)) return useApp.getState().toast({ text, tone: "error" });
      setBusy(null);
      setError(text);
    }
  };
  const allow = (key: keyof McpPermissions, on: boolean) => {
    if (!settled || busy) return;
    if (key === "allowSend" && on) setAskingSend(true);
    else setAllowed((now) => ({ ...now, [key]: on }));
  };

  if (askingSend) {
    return (
      <TopDialog key="send" labelledBy={titleId} onEscape={() => setAskingSend(false)}>
        <h2 id={titleId} data-start tabIndex={-1}>Allow <bdi>{"\u201c"}{name}{"\u201d"}</bdi> to send mail?</h2>
        <div className="mcp-body"><SendWarning /></div>
        <div className="mcp-foot">
          <span />
          <Button onClick={() => setAskingSend(false)}>Cancel</Button>
          <Button
            variant="primary"
            disabled={!settled}
            onClick={() => {
              setAllowed((now) => ({ ...now, allowSend: true }));
              setAskingSend(false);
            }}
          >
            Allow sending
          </Button>
        </div>
      </TopDialog>
    );
  }

  return (
    <TopDialog key="main" labelledBy={titleId} onEscape={() => settled && void answer(null)}>
      <h2 id={titleId} data-start tabIndex={-1}>An app wants to read your mail</h2>
      <div className="mcp-body">
        <div className="mcp-who">
          <dl>
            <dt>It calls itself</dt>
            <dd className="mcp-name"><bdi>{name}</bdi></dd>
            <dt>Sign-in returns to</dt>
            <dd>{local ? "This computer" : <bdi>{hostName(request.returnsTo)}</bdi>}</dd>
          </dl>
          <div className="mcp-code">
            <span>Code</span>
            <strong className="num">{request.code}</strong>
          </div>
        </div>
        {!local && (
          <p className="mcp-warning">
            <TriangleAlert size={16} aria-hidden />
            <span>
              Access goes to <b><bdi>{hostName(request.returnsTo)}</bdi></b>, not to an app on this computer. Allow it only
              if you know this address and expected it.
            </span>
          </p>
        )}
        <p>
          Allow it only if you just started this yourself and your browser shows the same code. It may send the mail it
          reads to its own AI provider.
        </p>
        <div className="mcp-permissions" role="group" aria-label="What it may do">
          <div className="switch-row">
            <div className="switch-text"><span>{READING.label}</span><span className="field-hint">{READING.hint}</span></div>
            <span className="mcp-always">Always included</span>
          </div>
          {PERMISSIONS.map(({ key, label, hint }) => (
            <Switch
              key={key}
              label={label}
              hint={<>{hint}{request[key] && <b> It asked for this.</b>}</>}
              checked={allowed[key]}
              onChange={(on) => allow(key, on)}
            />
          ))}
        </div>
        {error && <p className="field-error" role="alert">{error}</p>}
      </div>
      <div className="mcp-foot">
        <span className="num">
          Ends in {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")}
          {waiting > 0 && `, ${waiting} more waiting`}
        </span>
        <Button busy={busy === "refuse"} disabled={!!busy} onClick={() => void answer(null)}>Don't allow</Button>
        <Button variant="primary" busy={busy === "allow"} disabled={!settled || !!busy} onClick={() => void answer(allowed)}>Allow</Button>
      </div>
    </TopDialog>
  );
}
