import { AppWindow, Blocks, ChevronRight, MousePointer2, Plug, Terminal } from "lucide-react";
import { useRef, useState, type FormEvent, type ReactNode, type Ref } from "react";
import { Button, Dialog, Field, Spinner, Switch } from "../../components";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { relativeTime } from "../../lib/format";
import type { ConnectedApp, McpPermissions, McpServerInfo } from "../../lib/types";
import { APP_NAME, SERVER_NAME, claimed, hostName, isLocal } from "../mcp/names";
import { NOTHING, PERMISSIONS, READING, SendWarning } from "../mcp/permissions";
import { loadMcp, putMcp, useMcp } from "../mcp/store";
import { Mark } from "../onboarding/Mark";
import { arrowKeys } from "./arrowKeys";
import { claudeCodeCommand, cloudAddress, cursorConfig, portProblem, publicUrlProblem } from "./connect";
import { Copyable } from "./Copyable";
import { save, useEdited } from "./saving";

type ServerSetting = Pick<McpServerInfo, "enabled" | "port" | "publicUrl">;
const serverTarget = {
  key: "mcp",
  read: (): ServerSetting => useMcp.getState().server!,
  write: async ({ enabled, port, publicUrl }: ServerSetting) => {
    const server = await call("set_mcp_server", { enabled, port, publicUrl });
    putMcp(() => ({ server }));
  },
};

const appTarget = (id: string) => ({
  key: `mcp-app-${id}`,
  // If it has gone, the core says so when saving.
  read: (): McpPermissions => useMcp.getState().apps.find((a) => a.id === id) ?? NOTHING,
  write: async ({ allowChanges, allowSend, allowManage }: McpPermissions) => {
    const app = await call("update_mcp_app", { id, permissions: { allowChanges, allowSend, allowManage } });
    putMcp((s) => ({ apps: s.apps.map((a) => (a.id === id ? app : a)) }));
  },
});

const EXAMPLES: { text: string; needs?: string }[] = [
  { text: "Summarise my unread mail and tell me what needs an answer today." },
  { text: "What did we agree with the printer about price and delivery? Quote the messages." },
  { text: "Draft replies to everyone waiting on me. Leave gaps where you are not sure.", needs: "allowChanges" },
  { text: "Sort my new mail into categories, then suggest what I can archive.", needs: "allowChanges" },
  { text: "Set the undo time to 20 seconds and add my address to my signature.", needs: "allowManage" },
];

export function McpTab() {
  const { server, error } = useMcp();
  if (server) return <Server info={server} />;
  if (!error) return <p className="settings-loading"><Spinner />Loading</p>;
  return (
    <div className="settings-note" data-tone="danger" role="alert">
      <p>These settings could not be read. {error}</p>
      <Button size="s" onClick={() => void loadMcp()}>Try again</Button>
    </div>
  );
}

function Server({ info }: { info: McpServerInfo }) {
  const apps = useMcp((s) => s.apps);
  const { enabled } = useEdited<ServerSetting>("mcp", info);
  const [trying, setTrying] = useState(false);
  const [advanced, setAdvanced] = useState(false);
  const port = useRef<HTMLInputElement>(null);
  const running = info.running && !trying;
  const starting = !info.enabled || trying;

  const retry = async () => {
    setTrying(true);
    try {
      await serverTarget.write(info);
    } catch (error) {
      useApp.getState().fail(error);
    }
    setTrying(false);
  };
  const changePort = () => {
    setAdvanced(true);
    requestAnimationFrame(() => port.current?.select());
  };

  let state = info.running ? "Turning off" : "Off";
  if (enabled) state = running ? `On, listening at ${new URL(info.url).host}` : starting ? "Starting" : "On, but not running";

  return (
    <>
      <div className="settings-group settings-power">
        <Switch
          label="MCP server"
          hint={<span className="settings-state" role="status" data-on={enabled && running}>{state}</span>}
          checked={enabled}
          onChange={(on) => void save("The server setting", serverTarget, { enabled: on })}
        />
        {enabled && (
          <div className="settings-server">
            <Copyable code label="address" text={info.url} />
            {!running && !starting && (
              <div className="settings-note" data-tone="danger" role="alert">
                <p>{info.error ?? "The server stopped for an unknown reason."}</p>
                <div className="settings-actions">
                  <Button size="s" onClick={changePort}>Change port</Button>
                  <Button size="s" onClick={() => void retry()}>Try again</Button>
                </div>
              </div>
            )}
          </div>
        )}
        <div className="settings-runs">
          <p>The server only runs while {APP_NAME} is open.</p>
          <Button size="s" onClick={showOpenAtLogin}>Open at login</Button>
        </div>
      </div>
      <p className="settings-foot">Turning it off disconnects all apps at once. They are remembered for when you turn it on again.</p>

      <div className="settings-hero">
        <Mark hue="ink" size={48}><Plug /></Mark>
        <div>
          <h4>Use your mail in other apps</h4>
          <p>
            Connect an AI app you already use. It can search and read your mail and, if you allow it, sort it, write
            drafts and send.
          </p>
        </div>
      </div>

      {enabled && <ConnectSteps info={info} />}

      {(enabled || apps.length > 0) && (
        <>
          <h4 className="settings-title">Connected apps</h4>
          {apps.length ? (
            <ul className="settings-group settings-accounts">
              {apps.map((app) => <AppRow key={app.id} app={app} startOpen={apps.length === 1} />)}
            </ul>
          ) : (
            <p className="settings-dim">No app is connected yet.</p>
          )}
        </>
      )}
      <p className="settings-foot">
        A connected app may send the mail it reads to its own AI provider, so connect only apps you trust with your mail.
        No app can change its own permissions or see your passwords. Removing an account or attaching a file from this
        computer always asks you first.
      </p>

      <h4 className="settings-title">Things to ask</h4>
      <ul className="settings-group settings-examples">
        {EXAMPLES.map(({ text, needs }) => (
          <li key={text}>
            <Copyable label={`request: ${text}`} text={text}>
              {needs && <span className="settings-label">Needs: {PERMISSIONS.find((p) => p.key === needs)!.label}</span>}
            </Copyable>
          </li>
        ))}
      </ul>
      <p className="settings-foot">
        Some apps also list ready-made requests: summarise a thread, triage the inbox, daily briefing and draft a reply.
      </p>

      <div className="settings-group settings-advanced">
        <button type="button" className="settings-account" aria-expanded={advanced} aria-controls="settings-mcp-advanced" onClick={() => setAdvanced(!advanced)}>
          <span className="settings-account-text"><span className="settings-account-name">Advanced</span></span>
          <ChevronRight size={16} aria-hidden />
        </button>
        <div id="settings-mcp-advanced" hidden={!advanced}><AddressForm info={info} portRef={port} /></div>
      </div>
    </>
  );
}

/** Goes to the switch of that name in General. */
function showOpenAtLogin() {
  useApp.getState().openSettings("general");
  requestAnimationFrame(() => {
    const switches = document.querySelectorAll<HTMLElement>("#settings-panel-general [role='switch']");
    const login = [...switches].find((el) => el.parentElement?.textContent?.startsWith("Open at login"));
    login?.scrollIntoView({ block: "center" });
    login?.focus();
  });
}

type Client = "code" | "cursor" | "other";
const CLIENTS: { id: Client; name: string; mark: ReactNode }[] = [
  { id: "code", name: "Claude Code", mark: <Terminal /> },
  { id: "cursor", name: "Cursor (Grok Build)", mark: <MousePointer2 /> },
  { id: "other", name: "Other app", mark: <Blocks /> },
];

function steps(client: Client, { url, publicUrl }: McpServerInfo): ReactNode[] {
  const name = <code>{SERVER_NAME}</code>;
  const allow = <p>Your browser shows a four-digit code. Compare it with the one in this window, then choose <b>Allow</b>.</p>;
  switch (client) {
    case "code":
      return [
        <>
          <p>Run this in a terminal. It adds the server for all your projects.</p>
          <Copyable code label="terminal command" text={claudeCodeCommand(url)} />
        </>,
        <p>Start Claude Code, type <code>/mcp</code>, choose {name} and then <b>Authenticate</b>.</p>,
        allow,
      ];
    case "cursor":
      return [
        <>
          <p>Open the file <code>~/.cursor/mcp.json</code>, or create it. Paste this and save.</p>
          <Copyable code label="configuration" text={cursorConfig(url)} />
          <p className="settings-dim">If the file already lists servers, add only the {name} entry inside <code>mcpServers</code>.</p>
        </>,
        <p>Restart the app. Open <b>Customize</b>, then <b>MCPs</b>, check that {name} is on, and sign in when it asks.</p>,
        <>
          {allow}
          <p className="settings-dim">Sign-in may return to www.cursor.com, which hands it back to the app.</p>
        </>,
      ];
    case "other":
      return [
        <>
          <p>Where the app keeps its MCP servers, add one of the type <b>HTTP</b>, also called streamable HTTP, with this address.</p>
          <Copyable code label="server address" text={url} />
          {publicUrl && (
            <>
              <p>An app that runs in a cloud needs your public address instead.</p>
              <Copyable code label="public address" text={cloudAddress(publicUrl)} />
            </>
          )}
          <p className="settings-dim">If it asks for a key or a token, leave that empty. It signs in through your browser.</p>
        </>,
        allow,
      ];
  }
}

function ConnectSteps({ info }: { info: McpServerInfo }) {
  const [client, setClient] = useState<Client>("code");
  const ref = useRef<HTMLDivElement>(null);
  return (
    <>
      <h4 className="settings-title">Connect an app</h4>
      <div className="settings-group">
        <div ref={ref} className="settings-clients" role="radiogroup" aria-label="App to connect" onKeyDown={(event) => arrowKeys(event, ref.current!)}>
          {CLIENTS.map(({ id, name, mark }) => (
            <button key={id} type="button" role="radio" aria-checked={id === client} tabIndex={id === client ? 0 : -1} onClick={() => setClient(id)}>
              <Mark hue="ink" size={32}>{mark}</Mark>
              {name}
            </button>
          ))}
        </div>
        <ol className="settings-steps">
          {steps(client, info).map((step, i) => <li key={`${client}-${i}`}><div>{step}</div></li>)}
        </ol>
      </div>
    </>
  );
}

function AppRow({ app, startOpen }: { app: ConnectedApp; startOpen: boolean }) {
  const [open, setOpen] = useState(startOpen);
  const [asking, setAsking] = useState<"send" | "disconnect" | null>(null);
  const [leaving, setLeaving] = useState(false);
  const allowed = useEdited<McpPermissions>(`mcp-app-${app.id}`, app);
  const name = claimed(app.name);
  const bodyId = `settings-app-${app.id}`;
  const does = ["Read", allowed.allowChanges && "change", allowed.allowSend && "send", allowed.allowManage && "manage"].filter(Boolean).join(", ");

  const allow = (key: keyof McpPermissions, on: boolean) => {
    if (key === "allowSend" && on) setAsking("send");
    else void save(`${PERMISSIONS.find((p) => p.key === key)!.label} for ${name}`, appTarget(app.id), { [key]: on });
  };
  const disconnect = async () => {
    setLeaving(true);
    try {
      await call("disconnect_mcp_app", { id: app.id });
      putMcp((s) => ({ apps: s.apps.filter((a) => a.id !== app.id) }));
    } catch (error) {
      useApp.getState().fail(error);
      setLeaving(false);
      setAsking(null);
    }
  };

  return (
    <li>
      <button type="button" className="settings-account" aria-expanded={open} aria-controls={bodyId} onClick={() => setOpen(!open)}>
        <Mark hue="ink"><AppWindow /></Mark>
        <span className="settings-account-text">
          <span className="settings-account-name settings-app-name"><bdi>{name}</bdi></span>
          <span className="settings-app-meta">
            {isLocal(app.returnsTo) ? "Signs in on this computer" : <>Signs in at <bdi>{hostName(app.returnsTo)}</bdi></>}
            {" \u00b7 "}
            {app.lastUsed ? `Last used ${relativeTime(app.lastUsed)}` : "Not used yet"}
          </span>
        </span>
        <span className="settings-always">{does}</span>
        <ChevronRight size={16} aria-hidden />
      </button>
      <div id={bodyId} className="settings-app" role="group" aria-label={`What ${name} may do`} hidden={!open}>
        <div className="switch-row">
          <div className="switch-text"><span>{READING.label}</span><span className="field-hint">{READING.hint}</span></div>
          <span className="settings-always">Always on</span>
        </div>
        {PERMISSIONS.map(({ key, label, hint }) => (
          <Switch key={key} label={label} hint={hint} checked={allowed[key]} onChange={(on) => allow(key, on)} />
        ))}
        <div className="settings-actions">
          <Button variant="danger" onClick={() => setAsking("disconnect")}>Disconnect</Button>
        </div>
      </div>

      {asking === "send" && (
        <Dialog
          title={`Allow \u201c${name}\u201d to send mail?`}
          onClose={() => setAsking(null)}
          footer={
            <>
              <Button data-autofocus onClick={() => setAsking(null)}>Cancel</Button>
              <Button
                variant="primary"
                onClick={() => {
                  setAsking(null);
                  void save(`Send mail for ${name}`, appTarget(app.id), { allowSend: true });
                }}
              >
                Allow sending
              </Button>
            </>
          }
        >
          <div className="settings-confirm"><SendWarning /></div>
        </Dialog>
      )}
      {asking === "disconnect" && (
        <Dialog
          title={`Disconnect \u201c${name}\u201d?`}
          onClose={() => setAsking(null)}
          footer={
            <>
              <Button data-autofocus onClick={() => setAsking(null)}>Cancel</Button>
              <Button variant="danger" busy={leaving} onClick={() => void disconnect()}>Disconnect</Button>
            </>
          }
        >
          <p>It loses access to your mail at once. To use it again, connect it again from that app.</p>
        </Dialog>
      )}
    </li>
  );
}

function AddressForm({ info, portRef }: { info: McpServerInfo; portRef: Ref<HTMLInputElement> }) {
  /** Null while a field shows the saved value. */
  const [port, setPort] = useState<string | null>(null);
  const [publicUrl, setPublicUrl] = useState<string | null>(null);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const newPort = (port ?? String(info.port)).trim();
  const newUrl = (publicUrl ?? info.publicUrl ?? "").trim();
  const changed = newPort !== String(info.port) || newUrl !== (info.publicUrl ?? "");
  const problems = { port: portProblem(newPort), url: publicUrlProblem(newUrl) };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!changed || busy) return;
    setChecked(true);
    if (problems.port || problems.url) return;
    setBusy(true);
    const saved = await save("The address", serverTarget, { port: Number(newPort), publicUrl: newUrl || null });
    setBusy(false);
    if (!saved) return;
    setChecked(false);
    // Anything typed in the meantime stays.
    setPort((now) => (now === port ? null : now));
    setPublicUrl((now) => (now === publicUrl ? null : now));
  };

  return (
    <form className="settings-form" onSubmit={(event) => void submit(event)} noValidate>
      <Field
        label="Port"
        hint="Change it only if another app uses this port. Apps you have already connected then need the new address."
        error={(checked && problems.port) || (newPort === String(info.port) ? info.error : null)}
      >
        {(props) => (
          <input {...props} ref={portRef} className="input settings-port" inputMode="numeric" autoComplete="off" value={port ?? info.port} onChange={(event) => setPort(event.target.value)} />
        )}
      </Field>
      <Field
        label="Public address"
        hint="Optional. Apps that run in a cloud, such as claude.ai, cannot reach this computer. If you run a tunnel of your own to this server, enter its https address here."
        error={checked ? problems.url : null}
      >
        {(props) => (
          <input {...props} className="input" type="url" autoComplete="off" spellCheck={false} placeholder="https://" value={publicUrl ?? info.publicUrl ?? ""} onChange={(event) => setPublicUrl(event.target.value)} />
        )}
      </Field>
      <div className="settings-actions">
        <Button type="submit" busy={busy} disabled={!changed}>Save</Button>
      </div>
    </form>
  );
}