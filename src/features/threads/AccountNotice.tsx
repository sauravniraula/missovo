import { TriangleAlert } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { Account } from "../../lib/types";

/** Above the mail of an account that gets no new mail: why, and the way to fix it. */
export function AccountNotice({ account, onPassword }: { account: Account; onPassword: () => void }) {
  const [busy, setBusy] = useState(false);
  const signIn = account.status === "auth";

  const fix = async () => {
    if (signIn && account.auth === "password") return onPassword();
    setBusy(true);
    try {
      const provider = account.server.provider;
      if (signIn && (provider === "gmail" || provider === "outlook")) {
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
    <div className="account-notice" role="status">
      <TriangleAlert size={16} aria-hidden />
      <div>
        <strong>Not getting new mail</strong>
        <p>{account.lastError ?? (signIn ? "Sign in again to get new mail." : "Mail could not sync.")}</p>
      </div>
      <Button size="s" busy={busy} onClick={() => void fix()}>
        {!signIn ? "Sync again" : account.auth === "password" ? "Enter password" : "Sign in again"}
      </Button>
    </div>
  );
}
