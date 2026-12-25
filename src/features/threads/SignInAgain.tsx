import { useRef, useState } from "react";
import { Button, Dialog, Field } from "../../components";
import { call, errorText } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { Account } from "../../lib/types";

/** Replaces a password the server no longer accepts. The password stays in the
 *  field and is read once, on submit. */
export function SignInAgain({ account, onClose }: { account: Account; onClose: () => void }) {
  const field = useRef<HTMLInputElement>(null);
  const [filled, setFilled] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { hint, helpUrl } = account.server;

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await call("set_account_password", { id: account.id, password: field.current!.value });
      await useApp.getState().refreshAccounts();
      onClose();
    } catch (reason) {
      setError(errorText(reason));
      setBusy(false);
    }
  };

  return (
    <Dialog
      title="Enter the new password"
      width={400}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" type="submit" form="sign-in-again" busy={busy} disabled={!filled}>Save</Button>
        </>
      }
    >
      <form
        id="sign-in-again"
        onSubmit={(event) => {
          event.preventDefault();
          if (field.current?.value && !busy) void save();
        }}
      >
        <Field
          label={`Password for ${account.email}`}
          error={error}
          hint={
            hint || helpUrl ? (
              <>
                {hint}{" "}
                {helpUrl && <button type="button" className="notice-help" onClick={() => useApp.getState().openLink(helpUrl)}>Get an app password</button>}
              </>
            ) : undefined
          }
        >
          {(props) => (
            <input
              {...props}
              ref={field}
              className="input"
              type="password"
              autoComplete="current-password"
              data-autofocus
              onChange={(event) => setFilled(!!event.target.value)}
            />
          )}
        </Field>
      </form>
    </Dialog>
  );
}
