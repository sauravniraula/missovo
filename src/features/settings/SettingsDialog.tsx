import { AtSign, Check, Plug, SlidersHorizontal, X, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button, Dialog, IconButton } from "../../components";
import { useApp } from "../../lib/app";
import type { SettingsTab } from "../../lib/app-types";
import { Mark, type Hue } from "../onboarding/Mark";
import { AccountsTab } from "./AccountsTab";
import { arrowKeys } from "./arrowKeys";
import { GeneralTab } from "./GeneralTab";
import { McpTab } from "./McpTab";
import { useSaveStatus } from "./saving";
import "./settings.css";

const TABS: { id: SettingsTab; label: string; icon: LucideIcon; hue: Hue; Panel: () => React.ReactNode }[] = [
  { id: "accounts", label: "Accounts", icon: AtSign, hue: "blue", Panel: AccountsTab },
  { id: "mcp", label: "MCP", icon: Plug, hue: "ink", Panel: McpTab },
  { id: "general", label: "General", icon: SlidersHorizontal, hue: "gray", Panel: GeneralTab },
];

export function SettingsDialog() {
  const tab = useApp((s) => s.settingsTab);
  return tab ? <OpenSettings tab={tab} /> : null;
}

function OpenSettings({ tab }: { tab: SettingsTab }) {
  const openSettings = useApp((s) => s.openSettings);
  const list = useRef<HTMLDivElement>(null);
  const label = TABS.find((t) => t.id === tab)?.label;
  // A page stays once it has been opened, so a connected app that switches
  // tabs cannot throw away a half-typed form.
  const [opened, setOpened] = useState([tab]);
  if (!opened.includes(tab)) setOpened([...opened, tab]);
  const close = () => openSettings(null);

  return (
    <Dialog title="Settings" onClose={close} width={840} height={640} bare className="settings">
      <div className="settings-side">
        <p className="settings-name" aria-hidden>Settings</p>
        <div ref={list} role="tablist" aria-label="Settings" aria-orientation="vertical" onKeyDown={(event) => arrowKeys(event, list.current!)}>
          {TABS.map(({ id, label: name, icon: Icon, hue }) => (
            <button
              key={id}
              type="button"
              role="tab"
              id={`settings-tab-${id}`}
              aria-selected={id === tab}
              aria-controls={`settings-panel-${id}`}
              tabIndex={id === tab ? 0 : -1}
              data-autofocus={id === tab || undefined}
              onClick={() => openSettings(id)}
            >
              <Mark hue={hue} size={24}><Icon /></Mark>
              {name}
            </button>
          ))}
        </div>
      </div>
      <div className="settings-main">
        <div className="settings-head">
          <h3>{label}</h3>
          <SavedNote />
          <IconButton label="Close" onClick={close}><X size={16} /></IconButton>
        </div>
        {TABS.map(({ id, Panel }) => (
          <div key={id} id={`settings-panel-${id}`} className="settings-panel" role="tabpanel" aria-labelledby={`settings-tab-${id}`} hidden={id !== tab}>
            {opened.includes(id) && <Panel />}
          </div>
        ))}
        <SaveError />
      </div>
    </Dialog>
  );
}

/** Says "Saved" for a moment after each save. */
function SavedNote() {
  const saved = useSaveStatus((s) => s.saved);
  const first = useRef(saved);
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (saved === first.current) return;
    setShown(true);
    const timer = window.setTimeout(() => setShown(false), 1800);
    return () => window.clearTimeout(timer);
  }, [saved]);
  return <span className="settings-saved" role="status">{shown && <><Check size={13} aria-hidden />Saved</>}</span>;
}

function SaveError() {
  const error = useSaveStatus((s) => s.error);
  const dismiss = () => useSaveStatus.setState({ error: null });
  useEffect(() => dismiss, []);
  if (!error) return null;
  return (
    <div className="settings-error" role="alert">
      <p>{error.text}</p>
      <Button size="s" onClick={error.retry}>Try again</Button>
      <IconButton size="s" label="Dismiss" onClick={dismiss}><X size={14} /></IconButton>
    </div>
  );
}
