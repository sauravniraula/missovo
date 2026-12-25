import {
  AlarmClock, Archive, AtSign, CalendarDays, Clock, FileText, Folder as FolderIcon, Forward, Inbox, Keyboard, Mail, MailOpen, Monitor, Moon,
  PenLine, Plug, RefreshCw, Reply, ReplyAll, Send, Settings, ShieldAlert, Star, StarOff, Sun, Trash2, UserPlus,
  type LucideIcon,
} from "lucide-react";
import { call } from "../../lib/api";
import type { AppState } from "../../lib/app-types";
import { futureTime } from "../../lib/format";
import { useShell } from "../../lib/shell";
import { snoozeChoices } from "../../lib/times";
import type { ThreadAction, ThreadSummary, View } from "../../lib/types";

export interface Command {
  id: string;
  label: string;
  group: string;
  icon: LucideIcon;
  kbd?: string;
  /** More words that find it. */
  keywords?: string;
  /** Muted text after the label, such as the account of a folder. */
  detail?: string;
  /** Left out until something is typed, to keep the first view short. */
  typedOnly?: boolean;
  run: () => void;
}

const VIEWS: [View, string, LucideIcon, string][] = [
  ["inbox", "Inbox", Inbox, ""],
  ["starred", "Starred", Star, "flagged favourites"],
  ["snoozed", "Snoozed", AlarmClock, "later"],
  ["sent", "Sent", Send, ""],
  ["archive", "Archive", Archive, ""],
  ["spam", "Spam", ShieldAlert, "junk"],
  ["trash", "Trash", Trash2, "deleted bin"],
  ["all", "All mail", Mail, "everything"],
];

/** The reader owns replying and the snooze menu. It hears about it the same way as from the keyboard. */
const tellReader = (detail: "reply" | "replyAll" | "forward" | "snooze") =>
  window.dispatchEvent(new CustomEvent("opentelex:key", { detail }));

/** Everything the palette can do right now. `thread` is the open one, once its state is known. */
export function buildCommands(app: AppState, thread: ThreadSummary | null): Command[] {
  const list: Command[] = [];
  const several = app.accounts.length > 1;
  const emailOf = (accountId: number) => app.accounts.find((a) => a.id === accountId)?.email;

  if (thread) {
    const group = "Open conversation";
    const act = (action: ThreadAction) => () => void app.act([thread.id], action);
    const place = app.query.folderId != null ? app.folders.find((f) => f.id === app.query.folderId)?.role : (app.query.view ?? "inbox");
    const add = (id: string, label: string, icon: LucideIcon, kbd: string | undefined, run: () => void, keywords?: string) =>
      list.push({ id, label, group, icon, kbd, run, keywords });

    add("reply", "Reply", Reply, "R", () => tellReader("reply"), "answer respond");
    add("replyAll", "Reply all", ReplyAll, "A", () => tellReader("replyAll"), "answer respond everyone");
    add("forward", "Forward", Forward, "F", () => tellReader("forward"));
    if (place !== "archive" && place !== "spam" && place !== "trash") add("archive", "Archive", Archive, "E", act({ kind: "archive" }), "done");
    if (thread.snoozedUntil) add("unsnooze", "Bring back from snooze", AlarmClock, undefined, act({ kind: "unsnooze" }), "unsnooze inbox now");
    else add("snooze", "Snooze", AlarmClock, "H", () => tellReader("snooze"), "later remind");
    if (thread.starred) add("unstar", "Remove star", StarOff, "S", act({ kind: "unstar" }), "unstar unflag");
    else add("star", "Star", Star, "S", act({ kind: "star" }), "flag favourite");
    if (thread.unread) add("read", "Mark as read", MailOpen, "U", act({ kind: "read" }), "seen");
    else add("unread", "Mark as unread", Mail, "U", act({ kind: "unread" }));
    if (place !== "inbox" && place !== "all" && place !== "starred" && place !== "snoozed") {
      add("inbox", "Move to inbox", Inbox, undefined, act({ kind: "inbox" }), "not spam restore unarchive");
    }
    if (place !== "trash") add("trash", "Move to trash", Trash2, "#", act({ kind: "trash" }), "delete remove bin");
    if (place !== "spam") add("spam", "Mark as spam", ShieldAlert, undefined, act({ kind: "spam" }), "junk");

    for (const { label, at } of snoozeChoices()) {
      list.push({
        id: `snooze.${at}`, group, icon: AlarmClock, typedOnly: true, label: `Snooze: ${label.toLowerCase()}`,
        detail: futureTime(at), keywords: "until later remind", run: act({ kind: "snooze", until: at }),
      });
    }
    for (const folder of app.folders) {
      if (folder.accountId !== thread.accountId || folder.role !== "other" || folder.id === app.query.folderId) continue;
      list.push({
        id: `move.${folder.id}`, group, icon: FolderIcon, typedOnly: true, label: `Move to ${folder.name}`,
        keywords: "folder file label", run: act({ kind: "move", folderId: folder.id }),
      });
    }
  }

  list.push(
    { id: "compose", group: "Mail", icon: PenLine, label: "New message", kbd: "C", keywords: "compose write email", run: () => app.compose() },
    {
      id: "sync", group: "Mail", icon: RefreshCw, label: "Check for new mail", keywords: "sync refresh fetch get",
      run: () => void call("sync_now", { accountId: null }).catch(app.fail),
    },
  );

  const go = (command: Omit<Command, "group" | "label"> & { name: string }) => {
    const { name, ...rest } = command;
    list.push({ ...rest, group: "Go to", label: `Go to ${name}` });
  };
  go({ id: "go.today", name: "Today", icon: CalendarDays, keywords: "start home", run: () => app.go("today") });
  for (const [view, label, icon, keywords] of VIEWS) {
    go({
      id: `go.${view}`, name: label.toLowerCase(), icon, keywords,
      typedOnly: ["archive", "spam", "trash", "all"].includes(view), run: () => app.show({ view }),
    });
  }
  go({ id: "go.drafts", name: "drafts", icon: FileText, keywords: "unfinished", run: () => app.go("drafts") });
  go({
    id: "go.outbox", name: "outbox", icon: Clock, keywords: "scheduled waiting unsent", typedOnly: !app.outboxCount,
    detail: app.outboxCount ? `${app.outboxCount} waiting` : undefined, run: () => app.go("outbox"),
  });
  if (several) {
    for (const account of app.accounts) {
      go({
        id: `go.account.${account.id}`, name: account.email, icon: AtSign, keywords: `account inbox ${account.displayName}`,
        run: () => app.show({ view: "inbox", accountId: account.id }),
      });
    }
  }
  for (const folder of app.folders) {
    if (folder.role !== "other") continue;
    go({
      id: `go.folder.${folder.id}`, name: folder.name, icon: FolderIcon, keywords: `folder ${folder.path}`, typedOnly: true,
      detail: several ? emailOf(folder.accountId) : undefined, run: () => app.show({ folderId: folder.id, accountId: folder.accountId }),
    });
  }

  const settings = (id: string, label: string, icon: LucideIcon, keywords: string, run: () => void, extra: Partial<Command> = {}) =>
    list.push({ id, label, group: "Settings", icon, keywords, run, ...extra });
  settings("settings", "Settings", Settings, "preferences options general notifications sound images undo", () => app.openSettings("general"), { kbd: "\u2318," });
  settings("settings.accounts", "Account settings", AtSign, "preferences signature password", () => app.openSettings("accounts"), { typedOnly: true });
  settings("settings.mcp", "Connected apps", Plug, "settings mcp server connect", () => app.openSettings("mcp"), { typedOnly: true });
  settings("account.add", "Add account", UserPlus, "new mailbox", () => app.setAddAccountOpen(true), { typedOnly: true });
  settings("shortcuts", "Keyboard shortcuts", Keyboard, "keys help cheat sheet", () => useShell.setState({ cheatSheetOpen: true }), { kbd: "?", typedOnly: true });
  const themes = [["light", "Light", Sun], ["dark", "Dark", Moon], ["system", "Match system", Monitor]] as const;
  for (const [theme, label, icon] of themes) {
    if (app.appSettings.theme === theme) continue;
    settings(`theme.${theme}`, `Theme: ${label.toLowerCase()}`, icon, "appearance colour color mode", () =>
      void app.saveAppSettings({ ...app.appSettings, theme }));
  }
  return list;
}
