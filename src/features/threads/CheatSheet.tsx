import { Dialog } from "../../components";
import { useShell } from "../../lib/shell";
import { SHORTCUTS } from "./shortcuts";
import "./CheatSheet.css";

export function CheatSheet() {
  const open = useShell((s) => s.cheatSheetOpen);
  if (!open) return null;
  return (
    <Dialog title="Keyboard shortcuts" width={640} onClose={() => useShell.setState({ cheatSheetOpen: false })}>
      <div className="cheats">
        {SHORTCUTS.map((group) => (
          <section key={group.title}>
            <h3>{group.title}</h3>
            <dl>
              {group.keys.map(([keys, does]) => (
                <div key={does}>
                  <dt>{does}</dt>
                  <dd>{keys.map((k) => <kbd key={k}>{k}</kbd>)}</dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </Dialog>
  );
}
