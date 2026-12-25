import { ChevronRight } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Button, Field } from "../../components";
import { useApp } from "../../lib/app";
import type { Security, ServerSettings } from "../../lib/types";
import {
  SIDE_NAME, checkForm, editEndpoint, isLocalHost, type Problems, type ServerError, type ServerForm, type Side,
} from "./server";

interface PasswordFormProps {
  server: ServerSettings;
  form: ServerForm;
  onForm: (form: ServerForm) => void;
  /** Open the server settings from the start, for manual setup. */
  manual: boolean;
  busy: boolean;
  error: ServerError | null;
  /** Resolves true when the account was added. */
  onSubmit: (password: string) => Promise<boolean>;
  /** Buttons to show before the submit button. */
  actions: ReactNode;
}

const APP_PASSWORDS = ["gmail", "icloud", "yahoo", "fastmail"];

export function PasswordForm({ server, form, onForm, manual, busy, error, onSubmit, actions }: PasswordFormProps) {
  // Read from the field on submit, so the password never sits in state or the DOM tree.
  const password = useRef<HTMLInputElement>(null);
  const [missing, setMissing] = useState(false);
  const [problems, setProblems] = useState<Problems>({});
  const [advanced, setAdvanced] = useState(manual);
  const panel = useId();
  useEffect(() => {
    if (!error) return;
    if (error.side) setAdvanced(true);
    password.current?.focus();
  }, [error]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    const found = checkForm(form);
    const typed = password.current!.value;
    setProblems(found);
    setMissing(!typed);
    if (Object.keys(found).length) return setAdvanced(true);
    if (!typed) return password.current!.focus();
    if ((await onSubmit(typed)) && password.current) password.current.value = "";
  };

  const { hint, helpUrl } = server;
  return (
    <form className="onboarding-form" onSubmit={submit} noValidate>
      <Field
        label={APP_PASSWORDS.includes(server.provider) ? "App password" : "Password"}
        error={missing ? "Enter the password." : null}
        hint={
          (hint || helpUrl) && (
            <>
              {hint}{" "}
              {helpUrl && <button type="button" className="onboarding-link" onClick={() => useApp.getState().openLink(helpUrl)}>Open help page</button>}
            </>
          )
        }
      >
        {(props) => (
          <input {...props} ref={password} data-autofocus className="input" type="password" autoComplete="off" readOnly={busy} onInput={() => missing && setMissing(false)} />
        )}
      </Field>

      <div>
        <button type="button" className="onboarding-disclosure" aria-expanded={advanced} aria-controls={advanced ? panel : undefined} onClick={() => setAdvanced(!advanced)}>
          <ChevronRight size={14} aria-hidden />
          Advanced: server settings
        </button>
        {advanced && (
          <div id={panel} className="onboarding-advanced">
            <Field label="Username" error={problems.username}>
              {(props) => <input {...props} className="input" autoComplete="off" autoCapitalize="off" spellCheck={false} readOnly={busy} value={form.username} onChange={(e) => onForm({ ...form, username: e.target.value })} />}
            </Field>
            {(["imap", "smtp"] as const).map((side) => (
              <ServerFields
                key={side}
                side={side}
                value={form[side]}
                problems={problems}
                failed={error?.side === side}
                busy={busy}
                onChange={(change) => onForm({ ...form, [side]: editEndpoint(side, form[side], change) })}
              />
            ))}
          </div>
        )}
      </div>

      {error && (
        <div className="onboarding-error selectable" role="alert">
          <strong>{error.title}</strong>
          <p>{error.text}</p>
        </div>
      )}
      <div className="onboarding-actions">
        {actions}
        <Button type="submit" variant="primary" busy={busy}>{busy ? "Checking servers" : "Sign in"}</Button>
      </div>
    </form>
  );
}

interface ServerFieldsProps {
  side: Side;
  value: ServerForm[Side];
  problems: Problems;
  failed: boolean;
  busy: boolean;
  onChange: (change: Partial<ServerForm[Side]>) => void;
}

function ServerFields({ side, value, problems, failed, busy, onChange }: ServerFieldsProps) {
  return (
    <fieldset className="onboarding-server" data-failed={failed || undefined}>
      <legend>{SIDE_NAME[side]}</legend>
      <div className="onboarding-server-row">
        <Field label="Server" error={problems[`${side}.host`]}>
          {(props) => <input {...props} className="input" autoComplete="off" autoCapitalize="off" spellCheck={false} readOnly={busy} value={value.host} onChange={(e) => onChange({ host: e.target.value })} />}
        </Field>
        <Field label="Port" error={problems[`${side}.port`]}>
          {(props) => <input {...props} className="input num" inputMode="numeric" autoComplete="off" readOnly={busy} value={value.port} onChange={(e) => onChange({ port: e.target.value })} />}
        </Field>
        <Field label="Security">
          {(props) => (
            <select {...props} className="input" disabled={busy} value={value.security} onChange={(e) => onChange({ security: e.target.value as Security })}>
              <option value="tls">TLS</option>
              <option value="starttls">STARTTLS</option>
              {/* An unencrypted password is only acceptable when it never leaves this computer. */}
              {isLocalHost(value.host) && <option value="none">None</option>}
            </select>
          )}
        </Field>
      </div>
    </fieldset>
  );
}
