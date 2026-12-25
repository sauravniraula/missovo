import { TimeMenu } from "../../components";
import { useApp } from "../../lib/app";
import { snoozeChoices } from "../../lib/times";

interface SnoozeMenuProps {
  /** Open while set. */
  anchor: Element | { x: number; y: number } | null;
  ids: number[];
  onClose: () => void;
  align?: "start" | "end";
}

export function SnoozeMenu({ anchor, ids, onClose, align = "end" }: SnoozeMenuProps) {
  return (
    <TimeMenu
      anchor={anchor}
      onClose={onClose}
      align={align}
      label="Snooze until"
      choices={snoozeChoices()}
      confirm="Snooze"
      onPick={(until) => void useApp.getState().act(ids, { kind: "snooze", until })}
    />
  );
}
