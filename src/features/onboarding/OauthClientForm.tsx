import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Button, Field } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { OauthClient } from "../../lib/types";

export type OauthProvider = OauthClient["provider"];

export const PROVIDER: Record<OauthProvider, { name: string; console: string; url: string; how: string; secret: string }> = {
  gmail: {
    name: "Google",
    console: "Google Cloud console",
    url: "https://console.cloud.google.com/apis/credentials",
    how: "In the console, create an OAuth client ID of the type Desktop app, and add your address as a test user on the consent screen.",
    secret: "Google shows it next to the client ID and expects it for desktop apps.",
  },
  outlook: {
    name: "Microsoft",
    console: "Microsoft Entra admin center",
    url: "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade",
    how: "In the admin center, register an app for personal and work accounts, and add the platform Mobile and desktop applications with the redirect address http://localhost.",
    secret: "Leave this empty unless you created one. Desktop apps usually have none.",
  },
};

interface OauthClientFormProps {
  provider: OauthProvider;
  current?: OauthClient;
  /** Advice from detection, shown above the fields. */
  note?: ReactNode;
  /** Text of the submit button. */
  submit: string;
  /** Called once the registration is stored. */
  onSaved: (client: OauthClient) => void;
  actions: ReactNode;
}

/** Asks for the user's own app registration, which browser sign-in depends on. */
export function OauthClientForm({ provider, current, note, submit: submitLabel, onSaved, actions }: OauthClientFormProps) {
  const { name, console: consoleName, url, how, secret: secretHint } = PROVIDER[provider];
  const [clientId, setClientId] = useState(current?.clientId ?? "");
  const secret = useRef<HTMLInputElement>(null);
  const [missing, setMissing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const idField = useRef<HTMLInputElement>(null);
  useEffect(() => idField.current?.focus(), []);

  // The stored secret belongs to the stored client id and goes away with it.
  const keepsSecret = !!current?.hasSecret && clientId.trim() === current.clientId;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const id = clientId.trim();
    if (!id) return setMissing(true);
    setBusy(true);
    setError(null);
    try {
      const clientSecret = secret.current!.value.trim() || null;
      await call("set_oauth_client", { provider, clientId: id, clientSecret });
      onSaved({ provider, clientId: id, hasSecret: !!clientSecret || keepsSecret });
    } catch (reason) {
      setError(errorText(reason));
      setBusy(false);
    }
  };

  return (
    <form className="onboarding-form" onSubmit={submit} noValidate>
      <div className="onboarding-text">
        <p>
          {name} only opens its sign-in page for registered apps, and Missovo does not come with a registration. You can
          create your own, once, and use it for all your {name} accounts.
        </p>
        <p>
          {how}{" "}
          <button type="button" className="onboarding-link" onClick={() => useApp.getState().openLink(url)}>Open {consoleName}</button>
        </p>
        {note}
      </div>
      <Field label="Client ID" error={missing ? "Enter the client ID." : null}>
        {(props) => (
          <input
            {...props} ref={idField} data-autofocus className="input" autoComplete="off" autoCapitalize="off" spellCheck={false} value={clientId}
            onChange={(e) => { setClientId(e.target.value); setMissing(false); }}
          />
        )}
      </Field>
      <Field label="Client secret (optional)" hint={keepsSecret ? "One is stored. Leave this empty to keep it." : secretHint}>
        {(props) => <input {...props} ref={secret} className="input" type="password" autoComplete="off" />}
      </Field>
      {error && <div className="onboarding-error selectable" role="alert"><strong>The client ID was not saved</strong><p>{error}</p></div>}
      <div className="onboarding-actions">
        {actions}
        <Button type="submit" variant="primary" busy={busy}>{submitLabel}</Button>
      </div>
    </form>
  );
}
