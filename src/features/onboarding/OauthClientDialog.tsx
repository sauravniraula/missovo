import { useEffect, useState } from "react";
import { Button, Dialog, Spinner } from "../../components";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { OauthClient } from "../../lib/types";
import { Asked } from "./Asked";
import { OauthClientForm, PROVIDER, type OauthProvider } from "./OauthClientForm";

interface OauthClientDialogProps {
  provider: OauthProvider;
  onSaved?: (client: OauthClient) => void;
  onClose: () => void;
}

/** The client id form on its own, opened when a connected app asks for it. */
export function OauthClientDialog({ provider, onSaved, onClose }: OauthClientDialogProps) {
  const [clients, setClients] = useState<OauthClient[] | null>(null);
  const { name } = PROVIDER[provider];

  useEffect(() => {
    let live = true;
    call("oauth_clients", {}).then(
      (list) => live && setClients(list),
      (error) => {
        if (!live) return;
        // The form still works without the current value.
        useApp.getState().fail(error);
        setClients([]);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  return (
    <Dialog title={`${name} client ID`} width={480} onClose={onClose}>
      <div className="onboarding">
        <Asked>{`A connected app asked you to register ${name} sign-in.`}</Asked>
        {clients ? (
          <OauthClientForm
            provider={provider}
            current={clients.find((c) => c.provider === provider)}
            submit="Save"
            onSaved={(client) => {
              useApp.getState().toast({ text: `${name} client ID saved` });
              onSaved?.(client);
              onClose();
            }}
            actions={<Button onClick={onClose}>Cancel</Button>}
          />
        ) : (
          <Spinner label="Loading" />
        )}
      </div>
    </Dialog>
  );
}
