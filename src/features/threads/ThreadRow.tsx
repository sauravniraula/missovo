import { Archive, Clock, Inbox, NotebookPen, Paperclip, Star, Trash2 } from "lucide-react";
import { memo, type MouseEvent } from "react";
import { Avatar, Tooltip } from "../../components";
import { useApp } from "../../lib/app";
import { addressName, fullTime, futureTime, sameEmail, shortTime } from "../../lib/format";
import type { Account, ThreadSummary } from "../../lib/types";

interface ThreadRowProps {
  thread: ThreadSummary;
  accounts: Account[];
  /** Which mailbox kind the list shows. */
  place: string;
  /** Mark the account when the list mixes several. */
  mixed: boolean;
  open: boolean;
  checked: boolean;
  cursor: boolean;
  /** A menu belonging to this row is showing. */
  busy: boolean;
  onPress: (event: MouseEvent, id: number) => void;
  onMenu: (event: MouseEvent, id: number) => void;
  onSnooze: (anchor: Element, id: number) => void;
}

function people(thread: ThreadSummary, accounts: Account[]): string {
  const names = thread.participants.map((p) => (accounts.some((a) => sameEmail(a.email, p.email)) ? "Me" : addressName(p)));
  if (names.length < 2) return names[0] ?? "No sender";
  return names.map((n) => (n.includes("@") ? n : n.split(" ")[0])).join(", ");
}

/** The face of a conversation: the latest person who is not the reader. */
function face(thread: ThreadSummary, accounts: Account[]) {
  const others = thread.participants.filter((p) => !accounts.some((a) => sameEmail(a.email, p.email)));
  return others[others.length - 1] ?? thread.participants[0] ?? { name: "", email: "" };
}

export const ThreadRow = memo(function ThreadRow({
  thread, accounts, place, mixed, open, checked, cursor, busy, onPress, onMenu, onSnooze,
}: ThreadRowProps) {
  const account = accounts.find((a) => a.id === thread.accountId);
  const from = people(thread, accounts);
  const text = thread.gist || thread.snippet;
  const act = (event: MouseEvent, kind: "archive" | "inbox" | "trash" | "star" | "unstar") => {
    event.stopPropagation();
    void useApp.getState().act([thread.id], { kind });
  };
  const away = ["archive", "spam", "trash"].includes(place);

  return (
    <div
      id={`thread-${thread.id}`}
      className="row"
      role="option"
      aria-selected={checked || open}
      data-open={open || undefined}
      data-checked={checked || undefined}
      data-cursor={cursor || undefined}
      data-unread={thread.unread || undefined}
      data-busy={busy || undefined}
      onClick={(event) => onPress(event, thread.id)}
      onContextMenu={(event) => onMenu(event, thread.id)}
    >
      <Avatar address={face(thread, accounts)} size={32} />
      <div className="row-main">
      <div className="row-top">
        {thread.unread && <span className="sr-only">Unread. </span>}
        <span className="row-from truncate">{from}</span>
        {thread.messageCount > 1 && <span className="row-count num" aria-label={`${thread.messageCount} messages`}>{thread.messageCount}</span>}
        <span className="row-gap" />
        {thread.snoozedUntil ? (
          <span className="row-time num"><Clock size={11} aria-hidden /> {futureTime(thread.snoozedUntil)}</span>
        ) : (
          <time className="row-time num" title={fullTime(thread.date)}>{shortTime(thread.date)}</time>
        )}
      </div>
      <div className="row-mid">
        <span className="row-subject truncate">{thread.subject || "No subject"}</span>
        {thread.hasAttachments && <Paperclip size={12} role="img" aria-label="Has attachments" />}
        <button
          type="button"
          tabIndex={-1}
          className="row-star"
          aria-label={thread.starred ? "Remove star" : "Star"}
          aria-pressed={thread.starred}
          onClick={(event) => act(event, thread.starred ? "unstar" : "star")}
        >
          <Star size={13} />
        </button>
      </div>
      <div className="row-low">
        {thread.gist && <NotebookPen size={12} role="img" aria-label="Note by a connected app" />}
        <span className="row-text truncate" title={thread.gist ? "Written by a connected app, not by the sender" : undefined}>{text}</span>
        {mixed && account && <span className="row-account" style={{ background: account.color }} title={account.email} />}
      </div>
      </div>
      <div className="row-actions">
        <Tooltip label={away ? "Move to inbox" : "Archive"} kbd={away ? undefined : "E"}>
          <button type="button" tabIndex={-1} className="icon-btn icon-btn-s" aria-label={away ? "Move to inbox" : "Archive"} onClick={(event) => act(event, away ? "inbox" : "archive")}>
            {away ? <Inbox size={15} /> : <Archive size={15} />}
          </button>
        </Tooltip>
        {place !== "trash" && (
          <Tooltip label="Move to trash" kbd="#">
            <button type="button" tabIndex={-1} className="icon-btn icon-btn-s" aria-label="Move to trash" onClick={(event) => act(event, "trash")}>
              <Trash2 size={15} />
            </button>
          </Tooltip>
        )}
        {!away && (
          <Tooltip label="Snooze" kbd="H">
            <button
              type="button"
              tabIndex={-1}
              className="icon-btn icon-btn-s"
              aria-label="Snooze"
              onClick={(event) => {
                event.stopPropagation();
                onSnooze(event.currentTarget, thread.id);
              }}
            >
              <Clock size={15} />
            </button>
          </Tooltip>
        )}
      </div>
    </div>
  );
});
