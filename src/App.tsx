import { TriangleAlert } from "lucide-react";
import { Component, useEffect, useState, type ReactNode } from "react";
import "./App.css";
import { Button, Dialog, EmptyState } from "./components";
import { Resizer } from "./components/Resizer";
import { Toasts } from "./components/Toast";
import { DraftsView } from "./features/compose/DraftsView";
import { ComposeDock } from "./features/compose/ComposeDock";
import { OutboxView } from "./features/compose/OutboxView";
import { useSaveBeforeQuit } from "./features/compose/quit";
import { ConnectRequests } from "./features/mcp/ConnectRequests";
import { AddAccount } from "./features/onboarding/AddAccount";
import { CommandPalette } from "./features/palette/CommandPalette";
import { Reader } from "./features/reader/Reader";
import { SettingsDialog } from "./features/settings/SettingsDialog";
import { Sidebar } from "./features/sidebar/Sidebar";
import { Today } from "./features/briefing/Today";
import { CheatSheet } from "./features/threads/CheatSheet";
import { useShortcuts } from "./features/threads/shortcuts";
import { ThreadList } from "./features/threads/ThreadList";
import { hasHost, openUrlUnchecked } from "./lib/api";
import { boot, useApp } from "./lib/app";
import { usePanes } from "./lib/panes";
import { useShell } from "./lib/shell";

export function App() {
  const ready = useApp((s) => s.ready);
  const bootError = useShell((s) => s.bootError);
  const firstRun = useApp((s) => s.ready && s.accounts.length === 0);
  useSaveBeforeQuit();

  if (bootError) {
    return (
      <div className="app-notice" data-tauri-drag-region>
        <EmptyState
          tone="error"
          icon={<TriangleAlert size={24} strokeWidth={1.5} />}
          title="Opentelex could not start"
          text={bootError}
          action={hasHost && <Button onClick={() => void boot()}>Try again</Button>}
        />
      </div>
    );
  }
  if (!ready) return <div className="app-notice" data-tauri-drag-region aria-busy="true" />;
  return (
    <>
      {firstRun ? <FirstRun /> : <Workspace />}
      <Toasts />
      <LinkDialog />
      <Boundary name="Connection request"><ConnectRequests /></Boundary>
    </>
  );
}

function FirstRun() {
  return (
    <main className="first-run" data-tauri-drag-region>
      <Boundary name="Setup">
        <AddAccount first onDone={() => void useApp.getState().refreshAccounts()} />
      </Boundary>
    </main>
  );
}

function Workspace() {
  const screen = useApp((s) => s.screen);
  const threadId = useApp((s) => s.threadId);
  const addAccountOpen = useApp((s) => s.addAccountOpen);
  const { sidebar, list, set } = usePanes();
  useShortcuts();

  const closeAdd = () => useApp.getState().setAddAccountOpen(false);
  return (
    <div className="app">
      <div className="pane pane-sidebar"><Boundary name="Sidebar"><Sidebar /></Boundary></div>
      <Resizer label="Resize sidebar" width={sidebar} onResize={(w) => set("sidebar", w)} />
      {screen === "mail" ? (
        <>
          <div className="pane pane-list"><Boundary name="Mail list"><ThreadList /></Boundary></div>
          <Resizer label="Resize mail list" width={list} onResize={(w) => set("list", w)} />
          <main className="pane pane-main"><Boundary name="Reader" resetKey={threadId}><Reader threadId={threadId} /></Boundary></main>
        </>
      ) : (
        <main className="pane pane-main">
          <Boundary name="This view" resetKey={screen}>
            {screen === "today" && <Today />}
            {screen === "drafts" && <DraftsView />}
            {screen === "outbox" && <OutboxView />}
          </Boundary>
        </main>
      )}
      <Boundary name="Compose"><ComposeDock /></Boundary>
      <Boundary name="Search"><CommandPalette /></Boundary>
      <Boundary name="Settings"><SettingsDialog /></Boundary>
      {addAccountOpen && (
        <Dialog title="Add account" width={480} onClose={closeAdd}>
          <Boundary name="Add account">
            <AddAccount
              first={false}
              onDone={() => {
                closeAdd();
                void useApp.getState().refreshAccounts();
              }}
            />
          </Boundary>
        </Dialog>
      )}
      <CheatSheet />
    </div>
  );
}

/** Asks before opening a link whose text names a different domain. */
function LinkDialog() {
  const prompt = useShell((s) => s.linkPrompt);
  const [url, setUrl] = useState<URL | null>(null);
  useEffect(() => setUrl(prompt ? new URL(prompt.url) : null), [prompt]);
  if (!prompt || !url) return null;
  const close = () => useShell.setState({ linkPrompt: null });
  const [before, after] = splitHost(url);
  return (
    <Dialog
      title="Check this link"
      onClose={close}
      footer={
        <>
          <Button
            onClick={() => {
              close();
              openUrlUnchecked(url.href).catch(useApp.getState().fail);
            }}
          >
            Open {url.hostname}
          </Button>
          <Button variant="primary" data-autofocus onClick={close}>Don't open</Button>
        </>
      }
    >
      <p>The text says <strong>{prompt.shown}</strong>, but the link goes to:</p>
      <p className="link-target selectable">{before}<strong>{url.host}</strong>{after}</p>
    </Dialog>
  );
}

function splitHost(url: URL): [string, string] {
  const at = url.href.indexOf(url.host, url.protocol.length);
  return [url.href.slice(0, at), url.href.slice(at + url.host.length)];
}

/** Keeps a crash in one part of the window from taking the rest with it. */
class Boundary extends Component<{ name: string; resetKey?: unknown; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidUpdate(before: { resetKey?: unknown }) {
    if (this.state.failed && before.resetKey !== this.props.resetKey) this.setState({ failed: false });
  }
  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <EmptyState
        tone="error"
        title={`${this.props.name} stopped working`}
        action={<Button onClick={() => this.setState({ failed: false })}>Reload it</Button>}
      />
    );
  }
}
