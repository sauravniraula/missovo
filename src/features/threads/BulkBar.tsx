import { Archive, Clock, Ellipsis, FolderInput, Inbox, Mail, MailOpen, OctagonAlert, Star, StarOff, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { IconButton, Menu, type MenuItem } from "../../components";
import { useApp } from "../../lib/app";
import { setChecked } from "../../lib/threads";
import type { Folder, ThreadAction, ThreadSummary } from "../../lib/types";
import { SNOOZE_LIST } from "./shortcuts";
import { SnoozeMenu } from "./SnoozeMenu";
import { toggleRead, toggleStar } from "./targets";

/** Folders these threads can move to. Mail cannot move between accounts. */
export function moveTargets(rows: ThreadSummary[], folders: Folder[], currentId: number | null | undefined): Folder[] {
  const account = rows[0]?.accountId;
  if (rows.some((t) => t.accountId !== account)) return [];
  return folders.filter((f) => f.accountId === account && f.id !== currentId && !["drafts", "sent"].includes(f.role));
}

export function moveItems(rows: ThreadSummary[], folders: Folder[], currentId: number | null | undefined): MenuItem[] {
  const list = moveTargets(rows, folders, currentId);
  if (!list.length) return [{ heading: "Pick mail from one account to move it" }];
  return list.map((f) => ({
    label: f.name,
    run: () => void useApp.getState().act(rows.map((t) => t.id), { kind: "move", folderId: f.id }),
  }));
}

export function BulkBar({ rows, place }: { rows: ThreadSummary[]; place: string }) {
  const folders = useApp((s) => s.folders);
  const folderId = useApp((s) => s.query.folderId);
  const [snooze, setSnooze] = useState<Element | null>(null);
  const [move, setMove] = useState<Element | null>(null);
  const [more, setMore] = useState<Element | null>(null);
  const snoozeButton = useRef<HTMLButtonElement>(null);
  const ids = rows.map((t) => t.id);
  const act = (action: ThreadAction) => void useApp.getState().act(ids, action);
  const away = ["archive", "spam", "trash"].includes(place);
  const read = toggleRead(rows).kind === "read";
  const star = toggleStar(rows).kind === "star";

  useEffect(() => {
    const open = () => setSnooze(snoozeButton.current);
    window.addEventListener(SNOOZE_LIST, open);
    return () => window.removeEventListener(SNOOZE_LIST, open);
  }, []);

  return (
    <div className="bulk" role="toolbar" aria-label="Selected conversations">
      <IconButton label="Clear selection" kbd="Esc" size="s" onClick={() => setChecked([])}><X size={15} /></IconButton>
      <span className="bulk-count num" role="status">{rows.length} selected</span>
      {away ? (
        <IconButton label="Move to inbox" onClick={() => act({ kind: "inbox" })}><Inbox size={16} /></IconButton>
      ) : (
        <IconButton label="Archive" kbd="E" onClick={() => act({ kind: "archive" })}><Archive size={16} /></IconButton>
      )}
      {place !== "trash" && <IconButton label="Move to trash" kbd="#" onClick={() => act({ kind: "trash" })}><Trash2 size={16} /></IconButton>}
      <IconButton ref={snoozeButton} label="Snooze" kbd="H" aria-haspopup="menu" aria-expanded={!!snooze} onClick={(e) => { const el = e.currentTarget; setSnooze((a) => (a ? null : el)); }}>
        <Clock size={16} />
      </IconButton>
      <IconButton label="Move to folder" aria-haspopup="menu" aria-expanded={!!move} onClick={(e) => { const el = e.currentTarget; setMove((a) => (a ? null : el)); }}>
        <FolderInput size={16} />
      </IconButton>
      <IconButton label="More actions" aria-haspopup="menu" aria-expanded={!!more} onClick={(e) => { const el = e.currentTarget; setMore((a) => (a ? null : el)); }}>
        <Ellipsis size={16} />
      </IconButton>
      <SnoozeMenu anchor={snooze} ids={ids} onClose={() => setSnooze(null)} />
      <Menu anchor={move} onClose={() => setMove(null)} label="Move to folder" align="end" items={moveItems(rows, folders, folderId)} />
      <Menu
        anchor={more}
        onClose={() => setMore(null)}
        label="More actions"
        align="end"
        items={[
          { label: read ? "Mark as read" : "Mark as unread", hint: "U", icon: read ? <MailOpen size={15} /> : <Mail size={15} />, run: () => act(toggleRead(rows)) },
          { label: star ? "Star" : "Remove star", hint: "S", icon: star ? <Star size={15} /> : <StarOff size={15} />, run: () => act(toggleStar(rows)) },
          ...(place === "spam" ? [] : [{ label: "Mark as spam", icon: <OctagonAlert size={15} />, run: () => act({ kind: "spam" }) }]),
        ]}
      />
    </div>
  );
}
