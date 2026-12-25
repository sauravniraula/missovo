import {
  Archive, ChevronRight, Clock, FileText, Folder as FolderIcon, Inbox, Newspaper, OctagonAlert, PenLine, RefreshCw,
  Send, SendHorizontal, Settings, Star, Trash2, TriangleAlert, type LucideIcon,
} from "lucide-react";
import { useState } from "react";
import { Button, IconButton, Spinner } from "../../components";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { folderName, relativeTime } from "../../lib/format";
import type { Account, Folder, FolderRole, View } from "../../lib/types";
import { SignInAgain } from "./SignInAgain";
import "./Sidebar.css";

const ROLE_ICON: Record<FolderRole, LucideIcon> = {
  inbox: Inbox, sent: Send, drafts: FileText, archive: Archive, spam: OctagonAlert, trash: Trash2, other: FolderIcon,
};
const ROLE_HUE: Record<FolderRole, string> = {
  inbox: "ink", sent: "green", drafts: "blue", archive: "purple", spam: "orange", trash: "red", other: "gray",
};
const OPEN_KEY = "opentelex.sidebar.open";

function storedOpen(): number[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(OPEN_KEY) ?? "[]");
    return Array.isArray(value) ? value.filter((x) => typeof x === "number") : [];
  } catch {
    return [];
  }
}

export function Sidebar() {
  const accounts = useApp((s) => s.accounts);
  const folders = useApp((s) => s.folders);
  const outboxCount = useApp((s) => s.outboxCount);
  const screen = useApp((s) => s.screen);
  const query = useApp((s) => s.query);
  const { go, show, compose, openSettings } = useApp.getState();
  const [open, setOpen] = useState(storedOpen);
  const [signIn, setSignIn] = useState<Account | null>(null);

  const toggle = (id: number) => {
    const next = open.includes(id) ? open.filter((x) => x !== id) : [...open, id];
    setOpen(next);
    localStorage.setItem(OPEN_KEY, JSON.stringify(next));
  };
  const unread = (role: FolderRole, accountId?: number) =>
    folders.filter((f) => f.role === role && (accountId == null || f.accountId === accountId)).reduce((n, f) => n + f.unread, 0);
  const at = (view: View, accountId: number | null = null) =>
    screen === "mail" && query.folderId == null && !query.search && (query.view ?? "inbox") === view && (query.accountId ?? null) === accountId;
  const view = (name: View, label: string, icon: LucideIcon, hue: string, count = 0) => (
    <Row icon={icon} hue={hue} label={label} count={count} active={at(name)} onClick={() => show({ view: name })} />
  );

  return (
    <div className="sidebar">
      <div className="sidebar-head" data-tauri-drag-region>
        <SyncButton accounts={accounts} />
      </div>
      <button type="button" className="side-compose" onClick={() => compose()}>
        <PenLine size={15} aria-hidden />
        New message
      </button>
      <nav className="sidebar-nav" aria-label="Mailboxes">
        <Row icon={Newspaper} hue="pink" label="Today" active={screen === "today"} onClick={() => go("today")} />
        {view("inbox", "All inboxes", Inbox, "ink", unread("inbox"))}

        <h2 className="sidebar-heading">Accounts</h2>
        {accounts.map((account) => (
          <AccountSection
            key={account.id}
            account={account}
            folders={folders.filter((f) => f.accountId === account.id && f.role !== "inbox")}
            open={open.includes(account.id)}
            active={at("inbox", account.id)}
            folderId={screen === "mail" && !query.search ? (query.folderId ?? null) : null}
            unread={unread("inbox", account.id)}
            onToggle={() => toggle(account.id)}
            onSignIn={() => setSignIn(account)}
          />
        ))}

        <h2 className="sidebar-heading">All accounts</h2>
        {view("starred", "Starred", Star, "amber")}
        {view("snoozed", "Snoozed", Clock, "orange")}
        {view("sent", "Sent", Send, "green")}
        <Row icon={FileText} hue="blue" label="Drafts" active={screen === "drafts"} onClick={() => go("drafts")} />
        {outboxCount > 0 && (
          <Row icon={SendHorizontal} hue="green" label="Outbox" count={outboxCount} active={screen === "outbox"} onClick={() => go("outbox")} />
        )}
        {view("archive", "Archive", Archive, "purple")}
        {view("spam", "Spam", OctagonAlert, "orange", unread("spam"))}
        {view("trash", "Trash", Trash2, "red")}
      </nav>
      <div className="sidebar-foot">
        <button type="button" className="side-row" onClick={() => openSettings("general")}>
          <Settings size={16} aria-hidden />
          <span className="truncate">Settings</span>
        </button>
      </div>
      {signIn && <SignInAgain account={signIn} onClose={() => setSignIn(null)} />}
    </div>
  );
}

interface RowProps { icon: LucideIcon; hue: string; label: string; count?: number; active: boolean; onClick: () => void }

function Row({ icon: Icon, hue, label, count = 0, active, onClick }: RowProps) {
  return (
    <button type="button" className="side-row" aria-current={active ? "page" : undefined} onClick={onClick}>
      <Icon size={16} color={`var(--hue-${hue})`} aria-hidden />
      <span className="side-label truncate">{label}</span>
      <Count value={count} />
    </button>
  );
}

function Count({ value }: { value: number }) {
  if (!value) return null;
  return (
    <span className="side-count num">
      {value > 9999 ? "9999+" : value}
      <span className="sr-only"> unread</span>
    </span>
  );
}

interface AccountSectionProps {
  account: Account; folders: Folder[]; open: boolean; active: boolean; folderId: number | null; unread: number;
  onToggle: () => void; onSignIn: () => void;
}

function AccountSection({ account, folders, open, active, folderId, unread, onToggle, onSignIn }: AccountSectionProps) {
  const { show } = useApp.getState();
  const [busy, setBusy] = useState(false);
  const listId = `folders-${account.id}`;
  const broken = account.status === "auth" || account.status === "error";

  const fix = async () => {
    if (account.status === "auth" && account.auth === "password") return onSignIn();
    setBusy(true);
    try {
      const provider = account.server.provider;
      if (account.status === "auth" && (provider === "gmail" || provider === "outlook")) {
        await call("add_account_oauth", { provider, email: account.email, displayName: account.displayName });
      } else {
        await call("sync_now", { accountId: account.id });
      }
      await useApp.getState().refreshAccounts();
    } catch (error) {
      useApp.getState().fail(error);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="side-account">
      <div className="side-account-row" data-active={active || undefined}>
        <button
          type="button"
          className="side-toggle"
          aria-label={`Folders of ${account.email}`}
          aria-expanded={open}
          aria-controls={listId}
          onClick={onToggle}
        >
          <ChevronRight size={12} aria-hidden />
        </button>
        <button
          type="button"
          className="side-row"
          aria-current={active ? "page" : undefined}
          title={account.email}
          onClick={() => show({ view: "inbox", accountId: account.id })}
        >
          <span className="side-badge" style={{ background: account.color }} aria-hidden>{(account.displayName || account.email)[0]?.toUpperCase()}</span>
          <span className="side-label truncate">{account.email}</span>
          {account.status === "syncing" && <Spinner size={11} label="Syncing" />}
          <Count value={unread} />
        </button>
      </div>
      {broken && (
        <div className="side-problem" role="status">
          <TriangleAlert size={13} aria-hidden />
          <div>
            <p>{account.lastError ?? (account.status === "auth" ? "Sign in again to get new mail." : "Mail could not sync.")}</p>
            <Button size="s" busy={busy} onClick={() => void fix()}>
              {account.status === "error" ? "Sync again" : account.auth === "password" ? "Enter password" : "Sign in again"}
            </Button>
          </div>
        </div>
      )}
      {open && (
        <div id={listId} className="side-folders" role="group" aria-label={`Folders of ${account.email}`}>
          {folders.map((folder) => (
            <Row
              key={folder.id}
              icon={ROLE_ICON[folder.role]}
              hue={ROLE_HUE[folder.role]}
              label={folderName(folder)}
              count={folder.role === "other" || folder.role === "spam" ? folder.unread : 0}
              active={folderId === folder.id}
              onClick={() => show({ folderId: folder.id, accountId: account.id })}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function SyncButton({ accounts }: { accounts: Account[] }) {
  const [busy, setBusy] = useState(false);
  const syncing = busy || accounts.some((a) => a.status === "syncing");
  const times = accounts.filter((a) => a.status !== "auth").map((a) => a.lastSync ?? 0);
  const oldest = times.length ? Math.min(...times) : 0;
  const sync = async () => {
    setBusy(true);
    try {
      await call("sync_now", { accountId: null });
    } catch (error) {
      useApp.getState().fail(error);
    } finally {
      setBusy(false);
    }
  };
  return (
    <IconButton label={syncing ? "Syncing" : oldest ? `Sync now. Last synced ${relativeTime(oldest)}` : "Sync now"} disabled={syncing} onClick={() => void sync()}>
      {syncing ? <Spinner size={14} /> : <RefreshCw size={15} />}
    </IconButton>
  );
}
