import { PenLine } from "lucide-react";
import { useEffect, useState } from "react";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import type { Draft } from "../../lib/types";
import { ownText } from "../compose/body";
import { useDock } from "../compose/dock";
import { recipientNames } from "../compose/send";

/** Unsent replies to this conversation, whoever started them: the user here or elsewhere, or a connected app. */
export function ThreadDrafts({ threadId }: { threadId: number }) {
  const mailVersion = useApp((s) => s.mailVersion);
  const draftsVersion = useDock((s) => s.draftsVersion);
  const accounts = useApp((s) => s.accounts);
  const compose = useApp((s) => s.compose);
  const [drafts, setDrafts] = useState<Draft[]>([]);

  useEffect(() => {
    let current = true;
    // The Drafts screen reports what goes wrong; the conversation stays readable without this.
    call("list_drafts", {}).then((all) => current && setDrafts(all.filter((d) => d.threadId === threadId)), console.error);
    return () => {
      current = false;
    };
  }, [threadId, mailVersion, draftsVersion]);

  return drafts.map((draft) => {
    const signature = accounts.find((a) => a.id === draft.accountId)?.signature ?? "";
    const text = ownText(draft.body, signature).replace(/\s+/g, " ").trim().slice(0, 200);
    return (
      <button key={draft.id} type="button" className="r-draft" onClick={() => compose(draft)}>
        <span className="tag" style={{ background: "var(--hue-blue-bg)", color: "var(--hue-blue)" }}><PenLine size={12} aria-hidden />Draft</span>
        <span className="truncate">
          To {recipientNames(draft)}
          {text && <span className="r-draft-text"> {text}</span>}
        </span>
        <span className="r-draft-open">Continue</span>
      </button>
    );
  });
}
