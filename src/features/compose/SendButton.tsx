import { ChevronUp } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components";
import { TimeMenu } from "../../components/TimeMenu";
import { nowSeconds } from "../../lib/format";
import { sendLaterChoices } from "../../lib/times";

interface SendButtonProps {
  busy: boolean;
  /** Null sends now. */
  onSend: (sendAt: number | null) => void;
}

export function SendButton({ busy, onSend }: SendButtonProps) {
  const [anchor, setAnchor] = useState<Element | null>(null);
  return (
    <div className="send-split">
      <Button variant="primary" className="send-now" disabled={busy} title="Send (⌘↩)" onClick={() => onSend(null)}>Send</Button>
      <button
        type="button"
        className="btn btn-primary send-more"
        aria-label="Send later"
        aria-haspopup="menu"
        aria-expanded={!!anchor}
        disabled={busy}
        onClick={(event) => {
          const { currentTarget } = event;
          setAnchor((a) => (a ? null : currentTarget));
        }}
      >
        <ChevronUp size={14} />
      </button>
      <TimeMenu
        anchor={anchor}
        onClose={() => setAnchor(null)}
        label="Send later"
        choices={anchor ? [{ label: "In 1 hour", at: nowSeconds() + 3600 }, ...sendLaterChoices()] : []}
        confirm="Schedule"
        onPick={onSend}
      />
    </div>
  );
}
