import { useRef } from "react";
import { Field, Switch } from "../../components";
import { useApp } from "../../lib/app";
import type { AppSettings } from "../../lib/types";
import { arrowKeys } from "./arrowKeys";
import { Reported, save, useEdited } from "./saving";

const target = {
  key: "app",
  read: () => useApp.getState().appSettings,
  write: async (next: AppSettings) => {
    await useApp.getState().saveAppSettings(next);
    // It puts the old settings back and shows a toast instead of rejecting.
    if (useApp.getState().appSettings !== next) throw new Reported();
  },
};

const DELAYS = [0, 5, 10, 20, 30, 60];

export function GeneralTab() {
  const settings = useEdited("app", useApp((s) => s.appSettings));
  const change = (what: string, edit: Partial<AppSettings>) => void save(what, target, edit);
  const delays = DELAYS.includes(settings.undoSendSeconds) ? DELAYS : [...DELAYS, settings.undoSendSeconds].sort((a, b) => a - b);

  return (
    <>
      <h4 className="settings-title">Appearance</h4>
      <div className="settings-group">
        <ThemePicker value={settings.theme} onChange={(theme) => change("The theme", { theme })} />
      </div>
      <h4 className="settings-title">Startup</h4>
      <div className="settings-group">
        <Switch
          label="Open at login"
          hint="Start by itself when you log in to this computer, so mail stays up to date and connected apps can reach it."
          checked={settings.launchAtLogin}
          onChange={(launchAtLogin) => change("Opening at login", { launchAtLogin })}
        />
        <Switch
          label="Start in the background"
          hint="At login, keep the window closed until you open the app."
          checked={settings.launchAtLogin && settings.startHidden}
          disabled={!settings.launchAtLogin}
          onChange={(startHidden) => change("Starting in the background", { startHidden })}
        />
      </div>
      <h4 className="settings-title">Mail</h4>
      <div className="settings-group">
        <div className="settings-line-field">
          <Field label="Undo send" hint="How long a message waits before it goes out, so you can take it back.">
            {(props) => (
              <select {...props} className="input" value={settings.undoSendSeconds} onChange={(event) => change("The undo delay", { undoSendSeconds: Number(event.target.value) })}>
                {delays.map((seconds) => <option key={seconds} value={seconds}>{seconds ? `${seconds} seconds` : "Off, send at once"}</option>)}
              </select>
            )}
          </Field>
        </div>
        <Switch
          label="Load remote images"
          hint="Images from the web can tell the sender when and where you opened a message. When this is off, you choose for each message."
          checked={settings.loadRemoteImages}
          onChange={(loadRemoteImages) => change("The image setting", { loadRemoteImages })}
        />
        <Switch
          label="Notifications"
          hint="Show a notification when new mail arrives in an inbox."
          checked={settings.notifications}
          onChange={(notifications) => change("The notification setting", { notifications })}
        />
        <Switch
          label="Notification sound"
          hint="Play the system's sound with each notification. System settings can still silence it."
          checked={settings.notifications && settings.notificationSound}
          disabled={!settings.notifications}
          onChange={(notificationSound) => change("The notification sound", { notificationSound })}
        />
      </div>
    </>
  );
}

const THEMES: { value: AppSettings["theme"]; label: string }[] = [
  { value: "system", label: "Match system" }, { value: "light", label: "Light" }, { value: "dark", label: "Dark" },
];

/** Three small drawings of the app window, chosen like radio buttons. */
function ThemePicker({ value, onChange }: { value: AppSettings["theme"]; onChange: (theme: AppSettings["theme"]) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <div ref={ref} className="settings-themes" role="radiogroup" aria-label="Theme" onKeyDown={(event) => arrowKeys(event, ref.current!)}>
      {THEMES.map((theme) => (
        <button key={theme.value} type="button" role="radio" aria-checked={theme.value === value} tabIndex={theme.value === value ? 0 : -1} onClick={() => onChange(theme.value)}>
          <span className="settings-window" aria-hidden>
            {theme.value !== "dark" && <span data-look="light"><i /><i /><i /></span>}
            {theme.value !== "light" && <span data-look="dark"><i /><i /><i /></span>}
          </span>
          {theme.label}
        </button>
      ))}
    </div>
  );
}
