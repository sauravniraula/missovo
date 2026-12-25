import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { addressName, futureTime, nowSeconds } from "../../lib/format";
import type { Draft, OutboxItem } from "../../lib/types";
import { useDock, type Size } from "./dock";

/** "Maya Chen", "Maya Chen and Tom Reid", "Maya Chen and 3 others". */
export function recipientNames(draft: Draft): string {
  const [first, second, ...more] = [...draft.to, ...draft.cc, ...draft.bcc].map(addressName);
  if (!first) return "No recipients";
  if (!second) return first;
  return `${first} and ${more.length ? `${more.length + 1} others` : second}`;
}

/** Takes a queued message back and opens it, in an editor of the size it had. */
export async function reopen(item: OutboxItem, size: Size = "open"): Promise<void> {
  const app = useApp.getState();
  try {
    app.compose(await call("cancel_send", { id: item.id }));
    const key = useApp.getState().composers.at(-1)?.key;
    if (key && size === "large") useDock.getState().setSize(key, size);
  } catch (error) {
    app.fail(error);
  }
}

export function announceSend(item: OutboxItem, scheduled: boolean, size: Size) {
  const { toast } = useApp.getState();
  const names = recipientNames(item.draft);
  if (!scheduled && item.sendAt <= nowSeconds()) return toast({ text: `Sending to ${names}` });
  toast({
    text: scheduled ? `Scheduled for ${futureTime(item.sendAt)}` : `Sending to ${names}`,
    // The countdown is only worth watching when it is seconds away.
    until: scheduled ? undefined : item.sendAt,
    action: { label: "Undo", run: () => reopen(item, size) },
  });
}
