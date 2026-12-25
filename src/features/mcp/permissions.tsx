import type { McpPermissions } from "../../lib/types";
import { APP_NAME } from "./names";

export const NOTHING: McpPermissions = { allowChanges: false, allowSend: false, allowManage: false };

export const READING = { label: "Search and read", hint: "Conversations, folders, drafts and the outbox." };

export const PERMISSIONS: { key: keyof McpPermissions; label: string; hint: string }[] = [
  { key: "allowChanges", label: "Make changes", hint: "Sort mail, write drafts and summaries, save attachments." },
  { key: "allowSend", label: "Send mail", hint: "Send drafts as you, after 30 seconds in the outbox." },
  { key: "allowManage", label: "Manage accounts and settings", hint: "Change signatures and settings, ask to add or remove accounts." },
];

/** What the user reads before any app may send. The same text while connecting and in settings. */
export function SendWarning() {
  return (
    <>
      <p>It will be able to send mail from all your accounts without asking you first. Only drafts with attachments still ask.</p>
      <p>Each message waits 30 seconds in the outbox before it goes out. You can cancel it there while {APP_NAME} is open.</p>
    </>
  );
}
