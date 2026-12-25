import { ChevronRight, Plus, RefreshCw } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { Button, Dialog, Field, Spinner } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import { relativeTime } from "../../lib/format";
import { isTyping } from "../../lib/layers";
import type { Account } from "../../lib/types";
import { Asked, AskedLater } from "../onboarding/Asked";
import { OauthClientDialog } from "../onboarding/OauthClientDialog";
import { PROVIDER, type OauthProvider } from "../onboarding/OauthClientForm";
import { AutoText } from "./AutoText";
import { arrowKeys } from "./arrowKeys";
import { save, useEdited } from "./saving";

const COLORS: [name: string, value: string][] = [
  ["Teal", "#2a8f86"], ["Blue", "#3f7fc4"], ["Indigo", "#6673c4"], ["Plum", "#9a5fa8"],
  ["Rose", "#c0567a"], ["Orange", "#c0713a"], ["Ochre", "#a8862c"], ["Green", "#5b8c4a"],
];

type Editable = Pick<Account, "displayName" | "color" | "signature">;
const accountKey = (id: number) => `account:${id}`;
const target = (id: number) => ({
  key: accountKey(id),
  read: (): Editable => {
    const account = useApp.getState().accounts.find((a) => a.id === id);
    if (!account) throw new Error("This account has been removed.");
    return account;
  },
  write: async ({ displayName, color, signature }: Editable) => {
    const account = await call("update_account", { id, displayName, color, signature });
    useApp.setState((s) => ({ accounts: s.accounts.map((a) => (a.id === id ? account : a)) }));
  },
});

function statusText(account: Account): string {
  if (account.status === "auth") return "Sign-in needed";
  if (account.status === "error") return "Sync problem";
  if (account.status === "syncing") return "Syncing";
  return account.lastSync ? `Synced ${relativeTime(account.lastSync)}` : "Not synced yet";
}

type Request = { passwordFor: number } | { clientFor: OauthProvider };

/** True while a request must not take over: text would be lost, or typed into the wrong field. */
function isBusy(panel: HTMLElement): boolean {
  const typing = isTyping(document.activeElement);
  return typing || [...panel.querySelectorAll<HTMLInputElement>("input[type=password]")].some((field) => field.value);
}

export function AccountsTab() {
  const root = useRef<HTMLDivElement>(null);
  const accounts = useApp((s) => s.accounts);
  const setAddAccountOpen = useApp((s) => s.setAddAccountOpen);
  const [open, setOpen] = useState<number | null>(() => (accounts.find((a) => a.status === "auth" || a.status === "error") ?? accounts[0])?.id ?? null);

  // Requests from connected apps are copied here at once, because clearing one clears them all.
  const passwordFor = useApp((s) => s.passwordFor);
  const oauthClientFor = useApp((s) => s.oauthClientFor);
  const clearUiRequest = useApp((s) => s.clearUiRequest);
  const [password, setPassword] = useState<{ id: number; asked: boolean } | null>(null);
  const [client, setClient] = useState<OauthProvider | null>(null);
  const [waiting, setWaiting] = useState<Request[]>([]);

  const accept = (request: Request) => {
    setWaiting((all) => all.filter((r) => r !== request));
    if ("clientFor" in request) return setClient(request.clientFor);
    const account = accounts.find((a) => a.id === request.passwordFor);
    if (!account) return clearUiRequest();
    setOpen(account.id);
    setPassword(account.auth === "password" ? { id: account.id, asked: true } : null);
  };
  const receive = (request: Request) => {
    if (client || isBusy(root.current!)) {
      setWaiting((all) => [...all.filter((r) => JSON.stringify(r) !== JSON.stringify(request)), request]);
    } else accept(request);
  };
  useEffect(() => {
    if (passwordFor !== null && password?.id !== passwordFor) receive({ passwordFor });
  }, [passwordFor]);
  useEffect(() => {
    if (oauthClientFor && client !== oauthClientFor) receive({ clientFor: oauthClientFor });
  }, [oauthClientFor]);
  useEffect(() => clearUiRequest, []);

  const closePassword = () => {
    setPassword(null);
    clearUiRequest();
  };
  const describe = (request: Request) =>
    "clientFor" in request
      ? `A connected app asked you to register ${PROVIDER[request.clientFor].name} sign-in.`
      : `A connected app asked for a new password for ${accounts.find((a) => a.id === request.passwordFor)?.email ?? "an account"}.`;

  return (
    <div ref={root}>
      {waiting.map((request) => (
        <AskedLater
          key={describe(request)}
          action="Open form"
          onAccept={() => accept(request)}
          onDismiss={() => {
            setWaiting(waiting.filter((r) => r !== request));
            clearUiRequest();
          }}
        >
          {describe(request)}
        </AskedLater>
      ))}
      {accounts.length === 0 && <p className="settings-dim settings-none">No accounts yet.</p>}
      {accounts.length > 0 && <ul className="settings-group settings-accounts">
        {accounts.map((account) => (
          <AccountRow
            key={account.id}
            account={account}
            open={open === account.id}
            onToggle={() => {
              setOpen(open === account.id ? null : account.id);
              if (password) closePassword();
            }}
            password={password?.id === account.id ? password : null}
            onPassword={(show) => (show ? setPassword({ id: account.id, asked: false }) : closePassword())}
          />
        ))}
      </ul>}
      <Button icon={<Plus size={14} />} onClick={() => setAddAccountOpen(true)}>Add account</Button>
      {client && (
        <OauthClientDialog
          provider={client}
          onClose={() => {
            setClient(null);
            clearUiRequest();
          }}
        />
      )}
    </div>
  );
}

interface PasswordProps {
  /** Set while the password form is open. */
  password: { asked: boolean } | null;
  onPassword: (show: boolean) => void;
}

function AccountRow({ account: saved, open, onToggle, ...password }: { account: Account; open: boolean; onToggle: () => void } & PasswordProps) {
  const account = useEdited(accountKey(saved.id), saved);
  const panel = useId();
  const bad = account.status === "auth" || account.status === "error";
  return (
    <li>
      <button type="button" className="settings-account" aria-expanded={open} aria-controls={open ? panel : undefined} onClick={onToggle}>
        <span className="settings-square" style={{ background: account.color }} aria-hidden>{(account.displayName || account.email)[0]?.toUpperCase()}</span>
        <span className="settings-account-text">
          <span className="settings-account-name truncate">{account.email}</span>
          <span className="settings-account-state" data-bad={bad || undefined}>
            {account.status === "syncing" && <Spinner size={11} />}
            {statusText(account)}
          </span>
        </span>
        <ChevronRight size={16} aria-hidden />
      </button>
      {open && <div id={panel} className="settings-account-body"><AccountDetails account={account} {...password} /></div>}
    </li>
  );
}

function AccountDetails({ account, password, onPassword }: { account: Account } & PasswordProps) {
  const [removing, setRemoving] = useState(false);
  const [starting, setStarting] = useState(false);
  const edit = (what: string, change: Partial<Editable>) => save(what, target(account.id), change);
  const usesPassword = account.auth === "password";

  const syncNow = async () => {
    setStarting(true);
    try {
      await call("sync_now", { accountId: account.id });
    } catch (error) {
      useApp.getState().fail(error);
    } finally {
      setStarting(false);
    }
  };

  return (
    <>
      {(account.status === "auth" || account.status === "error") && (
        <div className="settings-note" data-tone={account.status === "auth" ? "warn" : "danger"}>
          <p className="selectable">
            {account.lastError ?? (account.status === "auth" ? `${account.server.imap.host} no longer accepts the saved sign-in.` : "The last sync did not finish.")}
          </p>
          {account.status === "error" ? (
            <Button size="s" busy={starting} onClick={syncNow}>Try again</Button>
          ) : usesPassword ? (
            !password && <Button size="s" onClick={() => onPassword(true)}>Enter new password</Button>
          ) : null}
        </div>
      )}
      {account.status === "auth" && !usesPassword && <SignInAgain account={account} />}
      {password && usesPassword && <NewPassword account={account} asked={password.asked} onDone={() => onPassword(false)} />}

      <div className="settings-form">
        <Field label="Name" hint="Shown to people you write to.">
          {(props) => <AutoText {...props} autoComplete="off" value={account.displayName} onSave={(text) => edit("The name", { displayName: text.trim() })} />}
        </Field>
        <div className="field">
          <span className="field-label">Colour</span>
          <Swatches value={account.color} onChange={(color) => void edit("The colour", { color })} />
        </div>
        <Field label="Signature">
          {(props) => <AutoText {...props} multiline placeholder="Added below messages you write" value={account.signature} onSave={(signature) => edit("The signature", { signature })} />}
        </Field>
        <div className="field">
          <span className="field-label">Servers</span>
          <p className="settings-servers selectable">
            {account.server.imap.host}:{account.server.imap.port} for incoming mail, {account.server.smtp.host}:{account.server.smtp.port} for outgoing
          </p>
        </div>
      </div>

      <div className="settings-actions">
        <Button size="s" icon={<RefreshCw size={13} />} busy={starting || account.status === "syncing"} onClick={syncNow}>Sync now</Button>
        {usesPassword && !password && account.status !== "auth" && <Button size="s" onClick={() => onPassword(true)}>Change password</Button>}
        <span className="settings-spring" />
        <Button size="s" variant="danger" onClick={() => setRemoving(true)}>Remove account</Button>
      </div>
      {removing && <RemoveAccount account={account} onClose={() => setRemoving(false)} />}
    </>
  );
}

function Swatches({ value, onChange }: { value: string; onChange: (color: string) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const known = COLORS.some(([, color]) => color === value.toLowerCase());
  const all: typeof COLORS = known ? COLORS : [["Current colour", value], ...COLORS];
  return (
    <div ref={ref} className="settings-swatches" role="radiogroup" aria-label="Colour" onKeyDown={(event) => arrowKeys(event, ref.current!)}>
      {all.map(([name, color]) => {
        const chosen = color === value.toLowerCase() || color === value;
        return (
          <button key={color} type="button" role="radio" aria-label={name} aria-checked={chosen} tabIndex={chosen ? 0 : -1} style={{ color }} onClick={() => !chosen && onChange(color)} />
        );
      })}
    </div>
  );
}

function NewPassword({ account, asked, onDone }: { account: Account; asked: boolean; onDone: () => void }) {
  // Read from the field when needed, so the password never sits in state.
  const field = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => field.current?.focus(), []);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    if (!field.current!.value) return setError("Enter the new password.");
    setBusy(true);
    setError(null);
    try {
      await call("set_account_password", { id: account.id, password: field.current!.value });
      if (field.current) field.current.value = "";
      useApp.getState().toast({ text: `New password saved for ${account.email}` });
      void useApp.getState().refreshAccounts();
      call("sync_now", { accountId: account.id }).catch(useApp.getState().fail);
      onDone();
    } catch (reason) {
      setError(errorText(reason));
      setBusy(false);
      field.current?.focus();
    }
  };

  const { hint, helpUrl } = account.server;
  return (
    <form className="settings-password" onSubmit={submit}>
      {asked && <Asked>A connected app asked for a new password. It goes to the mail server only, not to that app.</Asked>}
      <Field
        label="New password"
        error={error}
        hint={
          (hint || helpUrl) && (
            <>
              {hint}{" "}
              {helpUrl && <button type="button" className="settings-link" onClick={() => useApp.getState().openLink(helpUrl)}>Open help page</button>}
            </>
          )
        }
      >
        {(props) => <input {...props} ref={field} className="input" type="password" autoComplete="off" readOnly={busy} />}
      </Field>
      <div className="settings-actions">
        <Button size="s" type="submit" variant="primary" busy={busy}>{busy ? "Checking" : "Save password"}</Button>
        <Button size="s" variant="quiet" onClick={onDone}>Cancel</Button>
      </div>
    </form>
  );
}

function SignInAgain({ account }: { account: Account }) {
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const attempt = useRef(0);
  useEffect(() => () => void attempt.current++, []);

  const signIn = async () => {
    const mine = ++attempt.current;
    setWaiting(true);
    setError(null);
    try {
      const provider = account.server.provider === "gmail" ? "gmail" : "outlook";
      await call("add_account_oauth", { provider, email: account.email, displayName: account.displayName });
      useApp.getState().toast({ text: `Signed in to ${account.email} again` });
      void useApp.getState().refreshAccounts();
    } catch (reason) {
      if (mine === attempt.current) setError(errorText(reason));
    } finally {
      if (mine === attempt.current) setWaiting(false);
    }
  };

  return (
    <div className="settings-actions" role="status">
      {waiting ? (
        <>
          <Spinner size={13} />
          <span>Finish signing in in your browser.</span>
          <Button size="s" variant="quiet" onClick={() => { attempt.current++; setWaiting(false); }}>Stop waiting</Button>
        </>
      ) : (
        <Button size="s" variant="primary" onClick={signIn}>Sign in again</Button>
      )}
      {error && <span className="field-error">{error}</span>}
    </div>
  );
}

function RemoveAccount({ account, onClose }: { account: Account; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await call("remove_account", { id: account.id });
      useApp.getState().toast({ text: `${account.email} was removed` });
    } catch (reason) {
      setError(errorText(reason));
      setBusy(false);
    }
    // Also after a failure: the account can be gone while its keychain entry is not.
    await useApp.getState().refreshAccounts();
  };

  return (
    <Dialog
      title={`Remove ${account.email}?`}
      onClose={onClose}
      footer={
        <>
          <Button data-autofocus onClick={onClose}>Cancel</Button>
          <Button variant="danger" busy={busy} onClick={remove}>Remove account</Button>
        </>
      }
    >
      <div className="settings-confirm">
        <p>This deletes the copy on this computer: the account's mail, drafts, messages still waiting to be sent, and the saved sign-in.</p>
        <p>Mail on {account.server.imap.host} stays there, and you can add the account again later.</p>
        {error && <p className="field-error" role="alert">{error}</p>}
      </div>
    </Dialog>
  );
}
