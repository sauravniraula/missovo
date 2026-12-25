import { Paperclip } from "lucide-react";
import { useApp } from "../../lib/app";
import type { Draft } from "../../lib/types";
import { ownText } from "./body";
import { recipientNames } from "./send";

/** Who it goes to, the subject and the first words, as in the mail list. */
export function MessageLine({ draft }: { draft: Draft }) {
  const accounts = useApp((s) => s.accounts);
  const account = accounts.find((a) => a.id === draft.accountId);
  const text = ownText(draft.body, account?.signature ?? "").replace(/\s+/g, " ").slice(0, 200);
  return (
    <span className="line-text">
      <span className="line-who">
        {accounts.length > 1 && account && (
          <span className="line-account" style={{ background: account.color }} role="img" aria-label={`From ${account.email}`} title={account.email} />
        )}
        <span className="truncate">{recipientNames(draft)}</span>
        {draft.attachments.length > 0 && <Paperclip size={12} aria-label="Has attachments" />}
      </span>
      <span className="line-subject truncate">
        {draft.subject.trim() || "No subject"}
        {text && <span className="line-snippet"> {text}</span>}
      </span>
    </span>
  );
}
