import { Archive, Clock, FolderInput, Forward, Inbox, Mail, MailOpen, OctagonAlert, Reply, ReplyAll, Star, Trash2 } from "lucide-react";
import { useMemo, useState, type Ref } from "react";
import { IconButton, Menu, type MenuItem } from "../../components";
import { useApp } from "../../lib/app";
import { CATEGORY } from "../../lib/categories";
import { folderName, futureTime } from "../../lib/format";
import type { Folder, FolderRole, Message, ThreadAction, ThreadSummary } from "../../lib/types";
import { SnoozeMenu } from "../threads/SnoozeMenu";
import type { ReplyKind } from "./reply";

/** Where the conversation is. Our own sent replies do not count unless there is nothing else. */
export function threadFolder(messages: Message[], folders: Folder[]): Folder | undefined {
  const all = messages.map((m) => folders.find((f) => f.id === m.folderId)).filter((f) => !!f);
  return all.findLast((f) => f.role !== "sent" && f.role !== "drafts") ?? all.at(-1);
}

interface ToolbarProps {
  thread: ThreadSummary;
  folder: Folder | undefined;
  onReply: (kind: ReplyKind) => void;
  snoozeAnchor: Element | null;
  setSnoozeAnchor: React.Dispatch<React.SetStateAction<Element | null>>;
  snoozeButton: Ref<HTMLButtonElement>;
}

export function Toolbar({ thread, folder, onReply, snoozeAnchor, setSnoozeAnchor, snoozeButton }: ToolbarProps) {
  const [moveAnchor, setMoveAnchor] = useState<Element | null>(null);
  const act = (kind: Exclude<ThreadAction["kind"], "move" | "snooze">) => void useApp.getState().act([thread.id], { kind });
  const role = folder?.role;
  const away = role === "archive" || role === "trash" || role === "spam";

  return (
    <div className="r-toolbar" role="toolbar" aria-label="Conversation" data-tauri-drag-region>
      {away
        ? <IconButton label={role === "spam" ? "Not spam" : "Move to inbox"} onClick={() => act("inbox")}><Inbox size={16} /></IconButton>
        : <IconButton label="Archive" kbd="E" onClick={() => act("archive")}><Archive size={16} /></IconButton>}
      {role !== "trash" && <IconButton label="Move to trash" kbd="#" onClick={() => act("trash")}><Trash2 size={16} /></IconButton>}
      {role !== "spam" && <IconButton label="Mark as spam" onClick={() => act("spam")}><OctagonAlert size={16} /></IconButton>}
      <span className="r-toolbar-gap" />
      <IconButton
        label="Move to folder" aria-haspopup="menu" aria-expanded={!!moveAnchor}
        onClick={(event) => {
          const el = event.currentTarget;
          setMoveAnchor((now) => (now ? null : el));
        }}
      >
        <FolderInput size={16} />
      </IconButton>
      <IconButton
        ref={snoozeButton} label="Snooze" kbd="H" aria-haspopup="menu" aria-expanded={!!snoozeAnchor}
        onClick={(event) => {
          const el = event.currentTarget;
          setSnoozeAnchor((now) => (now ? null : el));
        }}
      >
        <Clock size={16} />
      </IconButton>
      <IconButton label={thread.unread ? "Mark as read" : "Mark as unread"} kbd="U" onClick={() => act(thread.unread ? "read" : "unread")}>
        {thread.unread ? <MailOpen size={16} /> : <Mail size={16} />}
      </IconButton>
      <span className="r-toolbar-fill" data-tauri-drag-region />
      <IconButton label="Reply" kbd="R" onClick={() => onReply("reply")}><Reply size={16} /></IconButton>
      <IconButton label="Reply all" kbd="A" onClick={() => onReply("replyAll")}><ReplyAll size={16} /></IconButton>
      <IconButton label="Forward" kbd="F" onClick={() => onReply("forward")}><Forward size={16} /></IconButton>
      <MoveMenu anchor={moveAnchor} onClose={() => setMoveAnchor(null)} thread={thread} current={folder} />
      <SnoozeMenu anchor={snoozeAnchor} ids={[thread.id]} align="start" onClose={() => setSnoozeAnchor(null)} />
    </div>
  );
}

const ORDER: Partial<Record<FolderRole, number>> = { inbox: 0, archive: 1, spam: 2, trash: 3 };

function MoveMenu({ anchor, onClose, thread, current }: { anchor: Element | null; onClose: () => void; thread: ThreadSummary; current: Folder | undefined }) {
  const folders = useApp((s) => s.folders);
  const items = useMemo((): MenuItem[] => {
    const choices = folders
      .filter((f) => f.accountId === thread.accountId && f.role !== "sent" && f.role !== "drafts")
      .sort((a, b) => (ORDER[a.role] ?? 9) - (ORDER[b.role] ?? 9) || a.path.localeCompare(b.path));
    const item = (f: Folder): MenuItem => ({
      label: f.path || f.name, checked: f.id === current?.id, disabled: f.id === current?.id,
      run: () => void useApp.getState().act([thread.id], { kind: "move", folderId: f.id }),
    });
    const own = choices.filter((f) => f.role === "other").map(item);
    return [...choices.filter((f) => f.role !== "other").map(item), ...(own.length ? ["separator" as const, ...own] : [])];
  }, [folders, thread.accountId, thread.id, current?.id]);
  return <Menu anchor={anchor} onClose={onClose} label="Move to folder" items={items} />;
}

interface TitleProps {
  thread: ThreadSummary;
  folder: Folder | undefined;
  count: number;
  allOpen: boolean;
  onToggleAll: () => void;
}

export function Title({ thread, folder, count, allOpen, onToggleAll }: TitleProps) {
  const act = (action: ThreadAction) => void useApp.getState().act([thread.id], action);
  const facts = [
    folder && folder.role !== "inbox" && `In ${folderName(folder)}`,
    count > 1 && `${count} messages`,
  ].filter(Boolean);
  const category = thread.category && CATEGORY[thread.category];
  return (
    <header className="r-title">
      <div className="r-title-row">
        <h1 className="r-subject selectable">{thread.subject.trim() || "No subject"}</h1>
        <IconButton label={thread.starred ? "Remove star" : "Add star"} kbd="S" className="r-star" data-on={thread.starred || undefined} onClick={() => act({ kind: thread.starred ? "unstar" : "star" })}>
          <Star size={16} fill={thread.starred ? "currentColor" : "none"} />
        </IconButton>
      </div>
      {(facts.length > 0 || category || thread.snoozedUntil !== null) && (
        <div className="r-facts">
          {category && (
            <span className="tag" style={{ background: `var(--hue-${category.hue}-bg)`, color: `var(--hue-${category.hue})` }}>
              <category.icon size={12} aria-hidden />
              {category.label}
            </span>
          )}
          {facts.length > 0 && <span>{facts.join(" · ")}</span>}
          {thread.snoozedUntil !== null && (
            <span>
              Snoozed until {futureTime(thread.snoozedUntil)}{" "}
              <button type="button" className="r-text-button" onClick={() => act({ kind: "unsnooze" })}>Unsnooze</button>
            </span>
          )}
          {count > 1 && <button type="button" className="r-text-button r-toggle-all" onClick={onToggleAll}>{allOpen ? "Collapse all" : "Expand all"}</button>}
        </div>
      )}
    </header>
  );
}
