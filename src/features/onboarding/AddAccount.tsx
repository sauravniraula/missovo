import { Check, ExternalLink } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { flushSync } from "react-dom";
import icon from "../../../brand/icon.svg";
import { Button, Field, Spinner } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { AppState } from "../../lib/app-types";
import type { Account, OauthClient, ServerSettings } from "../../lib/types";
import { Asked, AskedLater } from "./Asked";
import { OauthClientDialog } from "./OauthClientDialog";
import { OauthClientForm, PROVIDER, type OauthProvider } from "./OauthClientForm";
import { Mark } from "./Mark";
import { PasswordForm } from "./PasswordForm";
import { ProviderMark, ProviderTiles } from "./Providers";
import { domainOf, explain, fromForm, guessServer, looksLikeEmail, toForm, type ServerError, type ServerForm } from "./server";
import "./onboarding.css";

type Step = "address" | "password" | "client" | "browser" | "waiting" | "done";

interface Found {
  email: string;
  server: ServerSettings;
  clients: OauthClient[];
  manual: boolean;
}

type Prefill = NonNullable<AppState["addAccountPrefill"]>;

/** The first account makes the shell swap the setup window for the mailbox, so
 *  the closing step moves into the dialog that opens there. */
let handover: { added: Account; offer: Prefill | null } | null = null;

const oauthProvider = (server: ServerSettings): OauthProvider | null =>
  server.auth.includes("oauth") && (server.provider === "gmail" || server.provider === "outlook") ? server.provider : null;

/** Contents only: the shell supplies the window or the dialog. */
export function AddAccount({ first, onDone }: { first: boolean; onDone: () => void }) {
  const prefill = useApp((s) => s.addAccountPrefill);
  const clientFor = useApp((s) => s.oauthClientFor);
  const [added, setAdded] = useState<Account | null>(handover?.added ?? null);
  const [step, setStep] = useState<Step>(added ? "done" : "address");
  const [usualName] = useState(() => useApp.getState().accounts[0]?.displayName ?? "");
  // Requests are copied here at once, because clearing one clears them all.
  const [email, setEmail] = useState((!added && prefill?.email) || "");
  const [name, setName] = useState((!added && prefill?.displayName) || usualName);
  /** The address a connected app asked for, while it is the one in the form. */
  const [asked, setAsked] = useState((!added && prefill?.email) || null);
  /** A request that came while the user was busy here. */
  const [offer, setOffer] = useState<Prefill | null>(handover?.offer ?? null);
  const [clientDialog, setClientDialog] = useState<OauthProvider | null>(null);
  const [clientOffer, setClientOffer] = useState<OauthProvider | null>(null);
  const [found, setFound] = useState<Found | null>(null);
  const [form, setForm] = useState<ServerForm | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [serverError, setServerError] = useState<ServerError | null>(null);

  const provider = found && oauthProvider(found.server);

  const root = useRef<HTMLDivElement>(null);
  const addressField = useRef<HTMLInputElement>(null);
  const mounted = useRef(false);
  /** Bumped to abandon whatever is in flight. */
  const attempt = useRef(0);

  useEffect(() => {
    mounted.current = true;
    handover = null;
    return () => {
      mounted.current = false;
      useApp.getState().clearUiRequest();
    };
  }, []);
  useEffect(() => root.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus(), [step]);

  const go = (next: Step) => {
    setError(null);
    setServerError(null);
    setBusy(false);
    setStep(next);
  };

  const fillIn = (request: Prefill) => {
    attempt.current++;
    setAdded(null);
    setFound(null);
    setForm(null);
    setOffer(null);
    setEmail(request.email);
    if (request.displayName && (name === usualName || !name.trim())) setName(request.displayName);
    setAsked(request.email);
    go("address");
  };
  const untouched = step === "address" && !busy && /^(@.*)?$/.test(email.trim());
  useEffect(() => {
    if (!prefill || prefill.email === asked) return;
    if (untouched) fillIn(prefill);
    else setOffer(prefill);
  }, [prefill]);
  // With accounts, the Accounts tab takes these. Settings do not exist before the first one.
  useEffect(() => {
    if (!first || !clientFor || (step === "client" && provider === clientFor)) return;
    if (untouched) setClientDialog(clientFor);
    else setClientOffer(clientFor);
  }, [clientFor]);

  const use = (next: Found) => {
    const provider = oauthProvider(next.server);
    setFound(next);
    setForm(toForm(next.server));
    if (!provider) return go("password");
    // Without a registered client, an app password is the shorter way in.
    const ready = next.clients.some((c) => c.provider === provider);
    if (ready && next.server.auth[0] === "oauth") go("browser");
    else go(next.server.auth.includes("password") ? "password" : ready ? "browser" : "client");
  };

  const findSettings = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    const address = email.trim();
    if (!looksLikeEmail(address)) return setError("Enter a full email address, such as name@example.com.");
    const taken = useApp.getState().accounts.find((a) => a.email.toLowerCase() === address.toLowerCase());
    if (taken) return setError(`${taken.email} is already set up. You can change it in Settings, Accounts.`);
    // Coming back to the same address keeps the edited settings.
    if (found?.email === address) return go(oauthProvider(found.server) && !found.server.auth.includes("password") ? "browser" : "password");
    const mine = ++attempt.current;
    setBusy(true);
    setError(null);
    try {
      const server = await call("detect_settings", { email: address });
      const clients = oauthProvider(server) ? await call("oauth_clients", {}) : [];
      if (mine === attempt.current) use({ email: address, server, clients, manual: false });
    } catch (reason) {
      if (mine !== attempt.current) return;
      setBusy(false);
      setError(`Could not find the settings for ${domainOf(address)}. ${errorText(reason)}`);
    }
  };

  const setUpManually = () => {
    const address = email.trim();
    if (!looksLikeEmail(address)) return setError("Enter a full email address, such as name@example.com.");
    attempt.current++;
    use({ email: address, server: guessServer(address), clients: [], manual: true });
  };

  const finish = (account: Account, mine: number) => {
    const waitedFor = mine === attempt.current;
    if (waitedFor && first) {
      handover = { added: account, offer };
      useApp.getState().setAddAccountOpen(true);
    }
    if (waitedFor) useApp.getState().clearUiRequest();
    if (waitedFor && mounted.current) {
      setAdded(account);
      go("done");
    } else if (!waitedFor || !first) {
      useApp.getState().toast({ text: `${account.email} was added` });
    }
    void useApp.getState().refreshAccounts();
  };

  const signInWithPassword = async (password: string): Promise<boolean> => {
    const server = fromForm(found!.server, form!);
    const mine = ++attempt.current;
    setBusy(true);
    setServerError(null);
    try {
      finish(await call("add_account", { input: { email: found!.email, displayName: name.trim(), password, server } }), mine);
      return true;
    } catch (reason) {
      const problem = explain(errorText(reason), server);
      if (mounted.current && mine === attempt.current) {
        setServerError(problem);
        setBusy(false);
      } else {
        useApp.getState().toast({ text: `${found!.email} was not added. ${problem.title}. ${problem.text}`, tone: "error" });
      }
      return false;
    }
  };

  const signInWithBrowser = async (provider: OauthProvider, address: string) => {
    const mine = ++attempt.current;
    go("waiting");
    try {
      finish(await call("add_account_oauth", { provider, email: address, displayName: name.trim() }), mine);
    } catch (reason) {
      // Once the user has moved on, an unfinished sign-in is not news.
      if (!mounted.current || mine !== attempt.current) return;
      go("browser");
      setError(errorText(reason));
    }
  };

  const hasPassword = !!found?.server.auth.includes("password");
  const client = found?.clients.find((c) => c.provider === provider);
  const browserStep: Step = client ? "browser" : "client";
  const pickProvider = (domain: string) => {
    const local = email.trim().split("@")[0];
    // Rendered at once, so the cursor can go where the name belongs before the next key.
    flushSync(() => {
      setEmail(domain ? `${local}@${domain}` : local);
      setError(null);
    });
    addressField.current!.focus();
    addressField.current!.setSelectionRange(local.length, local.length);
  };
  const saveClient = (client: OauthClient) =>
    setFound((now) => now && { ...now, clients: [...now.clients.filter((c) => c.provider !== client.provider), client] });
  const back = <Button variant="quiet" className="onboarding-back" disabled={busy} onClick={() => go("address")}>Back</Button>;
  // With a password route, the password form shows this instead.
  const note = found && !hasPassword && (found.server.hint || found.server.helpUrl) && (
    <p>
      {found.server.hint}{" "}
      {found.server.helpUrl && (
        <button type="button" className="onboarding-link" onClick={() => useApp.getState().openLink(found.server.helpUrl!)}>Open help page</button>
      )}
    </p>
  );
  const usePassword = hasPassword && <Button onClick={() => go("password")}>Use an app password</Button>;

  return (
    <div ref={root} className={first ? "onboarding onboarding-first" : "onboarding"}>
      {first && step === "address" && (
        <div className="onboarding-intro">
          <img src={icon} width={104} height={104} alt="" />
          <h1>Missovo</h1>
          <p>All your mail in one calm place, kept on your own computer.</p>
        </div>
      )}

      {offer && (
        <AskedLater action="Use this address" onAccept={() => fillIn(offer)} onDismiss={() => { setOffer(null); useApp.getState().clearUiRequest(); }}>
          {`A connected app asked to add ${offer.email}.`}
        </AskedLater>
      )}
      {clientOffer && (
        <AskedLater
          action="Open form"
          onAccept={() => { setClientDialog(clientOffer); setClientOffer(null); }}
          onDismiss={() => { setClientOffer(null); useApp.getState().clearUiRequest(); }}
        >
          {`A connected app asked you to register ${PROVIDER[clientOffer].name} sign-in.`}
        </AskedLater>
      )}
      {clientDialog && (
        <OauthClientDialog provider={clientDialog} onSaved={saveClient} onClose={() => { setClientDialog(null); useApp.getState().clearUiRequest(); }} />
      )}
      {asked && step === "address" && <Asked>A connected app asked to add this account. Check the details, then continue.</Asked>}

      {step === "address" && (
        <form className="onboarding-form onboarding-start" onSubmit={findSettings} noValidate>
          <ProviderTiles email={email} disabled={busy} onPick={pickProvider} />
          <Field label="Email address" error={error}>
            {(props) => (
              <input
                {...props} ref={addressField} data-autofocus className="input" type="text" inputMode="email" autoComplete="off" autoCapitalize="off" spellCheck={false}
                placeholder="name@example.com" readOnly={busy} value={email} onChange={(e) => { setEmail(e.target.value); setError(null); }}
              />
            )}
          </Field>
          <Field label="Your name" hint="Shown to people you write to.">
            {(props) => <input {...props} className="input" autoComplete="off" readOnly={busy} value={name} onChange={(e) => setName(e.target.value)} />}
          </Field>
          <div className="onboarding-actions">
            {(busy || error?.startsWith("Could not find")) && <Button onClick={setUpManually}>Set up manually</Button>}
            <Button type="submit" variant="primary" busy={busy}>{busy ? "Finding settings" : "Continue"}</Button>
          </div>
        </form>
      )}

      {found && (step === "password" || step === "client" || step === "browser") && (
        <div className="onboarding-who">
          <ProviderMark id={found.server.provider} size={36} />
          <div>
            <h2>Sign in</h2>
            <p className="selectable">{found.email}</p>
          </div>
        </div>
      )}

      {found && form && step === "password" && (
        <PasswordForm
          key={found.email}
          server={found.server}
          form={form}
          onForm={setForm}
          manual={found.manual}
          busy={busy}
          error={serverError}
          onSubmit={signInWithPassword}
          actions={
            <>
              {back}
              {provider && <Button disabled={busy} onClick={() => go(browserStep)}>Sign in with {PROVIDER[provider].name}</Button>}
            </>
          }
        />
      )}

      {found && provider && step === "client" && (
        <OauthClientForm
          provider={provider}
          current={client}
          note={note}
          submit="Save and open browser"
          onSaved={(saved) => {
            saveClient(saved);
            void signInWithBrowser(provider, found.email);
          }}
          actions={<>{back}{usePassword}</>}
        />
      )}

      {found && provider && step === "browser" && (
        <div className="onboarding-form">
          <div className="onboarding-text">
            <p>{PROVIDER[provider].name}'s sign-in page opens in your browser. Missovo gets access to your mail and never sees your password.</p>
            {note}
          </div>
          {error && (
            <div className="onboarding-error selectable" role="alert">
              <strong>{PROVIDER[provider].name} sign-in did not finish</strong>
              <p>{error}</p>
            </div>
          )}
          <button type="button" className="onboarding-link" onClick={() => go("client")}>Change the client ID</button>
          <div className="onboarding-actions">
            {back}
            {usePassword}
            <Button data-autofocus variant="primary" icon={<ExternalLink size={14} />} onClick={() => void signInWithBrowser(provider, found.email)}>
              {error ? "Try again" : "Open browser"}
            </Button>
          </div>
        </div>
      )}

      {found && provider && step === "waiting" && (
        <div className="onboarding-form">
          <div className="onboarding-scene" role="status">
            <div className="onboarding-busy">
              <ProviderMark id={found.server.provider} size={48} />
              <Spinner size={64} />
            </div>
            <div>
              <h2>Finish signing in in your browser</h2>
              <p>Sign in as {found.email} on {PROVIDER[provider].name}'s page, then come back here.</p>
            </div>
          </div>
          <div className="onboarding-actions onboarding-centred">
            <Button data-autofocus onClick={() => { attempt.current++; go("browser"); }}>Stop waiting</Button>
          </div>
        </div>
      )}

      {added && step === "done" && (
        <div className="onboarding-form">
          <div className="onboarding-scene" role="status">
            <Mark hue="green" size={48}><Check /></Mark>
            <div>
              <h2>{added.email} was added</h2>
              <p>Your mail is downloading. You can start reading while it does.</p>
            </div>
          </div>
          <div className="onboarding-actions onboarding-centred">
            <Button
              onClick={() => {
                setAdded(null);
                setFound(null);
                setForm(null);
                setEmail("");
                setAsked(null);
                go("address");
              }}
            >
              Add another account
            </Button>
            <Button data-autofocus variant="primary" onClick={onDone}>Start reading</Button>
          </div>
        </div>
      )}
    </div>
  );
}
