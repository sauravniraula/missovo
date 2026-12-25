import { useState } from "react";
import { futureTime, nowSeconds } from "../lib/format";
import { toLocalInput, type TimeChoice } from "../lib/times";
import { Button } from "./Button";
import { Menu } from "./Menu";

interface TimeMenuProps {
  anchor: Element | { x: number; y: number } | null;
  onClose: () => void;
  label: string;
  choices: TimeChoice[];
  /** Label of the button next to the custom date field. */
  confirm: string;
  onPick: (at: number) => void;
  align?: "start" | "end";
}

/** Preset times plus a custom date and time. Unix seconds. */
export function TimeMenu({ anchor, onClose, label, choices, confirm, onPick, align }: TimeMenuProps) {
  const [value, setValue] = useState("");
  if (!anchor) return null;
  const custom = value || toLocalInput(choices.find((c) => c.at > nowSeconds() + 6 * 3600)?.at ?? nowSeconds() + 86_400);
  const at = Math.floor(new Date(custom).getTime() / 1000);
  const valid = at > nowSeconds();
  const pick = (time: number) => {
    onClose();
    onPick(time);
  };
  return (
    <Menu
      anchor={anchor}
      onClose={onClose}
      label={label}
      align={align}
      items={[...choices.map((c) => ({ label: c.label, hint: futureTime(c.at), run: () => onPick(c.at) })), "separator"]}
    >
      <form
        className="time-menu-custom"
        onSubmit={(event) => {
          event.preventDefault();
          if (valid) pick(at);
        }}
      >
        <input
          type="datetime-local"
          className="input"
          aria-label="Custom date and time"
          aria-invalid={!valid || undefined}
          value={custom}
          min={toLocalInput(nowSeconds())}
          onChange={(event) => setValue(event.target.value)}
        />
        <Button type="submit" disabled={!valid}>{confirm}</Button>
      </form>
    </Menu>
  );
}
