import { ChevronDown } from "lucide-react";
import { useId, useState } from "react";
import { fullTime, relativeTime } from "../../lib/format";
import type { ThreadSummaryAi } from "../../lib/types";

const KEY = "opentelex.reader.summary";

/** A summary a connected app has written. Its words come from mail, so they are shown as text and nothing else. */
export function SummaryCard({ summary }: { summary: ThreadSummaryAi }) {
  const [open, setOpen] = useState(() => localStorage.getItem(KEY) !== "closed");
  const body = useId();
  const toggle = () => {
    setOpen(!open);
    localStorage.setItem(KEY, open ? "closed" : "open");
  };
  return (
    <section className="r-summary" aria-label="Summary">
      <button type="button" className="r-summary-head" aria-expanded={open} aria-controls={body} onClick={toggle}>
        <ChevronDown size={14} className="r-chevron" aria-hidden />
        <span className="r-summary-title">Summary</span>
        {!open && <span className="r-summary-peek truncate">{summary.gist}</span>}
        <span className="r-summary-date" title={fullTime(summary.createdAt)}>{relativeTime(summary.createdAt)}</span>
      </button>
      <div id={body} className="r-summary-body selectable" hidden={!open}>
        <p className="r-summary-gist">{summary.gist}</p>
        {summary.points.length > 0 && (
          <ul className="r-summary-points">{summary.points.map((point, i) => <li key={i}>{point}</li>)}</ul>
        )}
        {summary.actions.length > 0 && (
          <>
            <h3 className="r-summary-label">Action items</h3>
            <ul className="r-summary-actions">
              {summary.actions.map((action, i) => {
                const about = [action.owner, action.due && `due ${action.due}`].filter(Boolean).join(", ");
                return <li key={i}>{action.text}{about && <span className="r-summary-about"> {about}</span>}</li>;
              })}
            </ul>
          </>
        )}
        <p className="r-summary-stale">Written by a connected app, not by the people in this conversation.</p>
        {summary.stale && <p className="r-summary-stale">Newer mail has arrived since this was written.</p>}
      </div>
    </section>
  );
}
