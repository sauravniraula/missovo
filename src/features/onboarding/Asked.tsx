import { Plug } from "lucide-react";
import { Button } from "../../components";
import "./onboarding.css";

/** Says that something was opened for a connected app, not by the user. */
export function Asked({ children }: { children: string }) {
  return <p className="onboarding-asked"><Plug size={14} aria-hidden />{children}</p>;
}

/** A request that came while the user was busy. It waits here instead of taking over. */
export function AskedLater({ children, action, onAccept, onDismiss }: { children: string; action: string; onAccept: () => void; onDismiss: () => void }) {
  return (
    <div className="onboarding-asked" role="status">
      <Plug size={14} aria-hidden />
      <p>{children}</p>
      <Button size="s" onClick={onAccept}>{action}</Button>
      <Button size="s" variant="quiet" onClick={onDismiss}>Ignore</Button>
    </div>
  );
}
