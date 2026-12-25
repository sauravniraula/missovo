# Drafts

A draft is one thing, wherever it is written: in the app, by a connected app over MCP, or in
another mail program on the same account. `drafts` in the store is the only copy the UI and MCP
work with. The sync engine keeps it equal to the server's Drafts folder.

## What already exists

- **App:** compose saves as you type, the Drafts screen lists, opens, deletes and undoes.
- **MCP:** `list_drafts`, `read_draft`, `create_draft`, `update_draft`, `delete_draft`,
  `attach_files`, `send_draft`. Permissions as in `MCP.md`.

## Server sync

**Identity.** Each draft gets a random key when it is first saved. The uploaded copy carries it as
`X-Opentelex-Draft: <key>` and has its own Message-ID. The header is trusted only in the Drafts
folder, and neither it nor `Bcc` may appear in mail that is sent.

**Up.** A draft is uploaded once it has not changed for 15 seconds, or at once when its window is
closed. Not while it is empty, in the outbox or being sent.
1. APPEND the new version with `\Draft \Seen`.
2. Only when the server has confirmed it, remove the previous copy, by UID and UIDVALIDITY. Never a
   plain EXPUNGE (REVIEW C8).
3. A crash in between leaves two copies with the same key: the newest wins, the older one goes.

**Down.** A message in the Drafts folder without a known key becomes a local draft: recipients, Cc,
Bcc, subject, text, parent (`In-Reply-To`) and attachments, which are kept for as long as the draft
is. A newer copy with a known key updates the local draft.

**Conflicts.** Changed on both sides since the last sync: keep both, the local one as a new draft.
Text is never dropped silently.

**Formatting.** `Draft.body` is plain text. A draft written elsewhere with formatting has
`formatted: true`. It is not uploaded again until the user really edits it, so opening it and closing
it changes nothing. The first edit makes it plain text; the editor says so beforehand.

**Going away.**
- Sent from here: the server copy is removed after the send succeeded.
- Deleted here: the server copy is removed, also when that has to wait until the account is online.
- Gone on the server (sent or deleted elsewhere): the local draft goes too, unless it was changed here
  since the last sync. Then it stays and is uploaded again. A draft open in a window is never pulled
  away; the editor already shows "deleted or sent outside this window".

**No Drafts folder** on the server: create one, as is done for Sent. If that is refused, drafts stay
local and nothing else fails.

**Lists.** Mail in a Drafts folder is not shown as mail: it does not make a thread unread, count as a
message, reach notifications or appear in MCP mail tools. It is listed under Drafts only, once.

## Contract

`Draft` gains two fields, both sides (`models.rs`, `types.ts`):

| Field | Meaning |
|---|---|
| `formatted: boolean` | Has formatting that is lost on the first edit. Ignored by `save_draft`. |
| `threadId: number or null` | The conversation of `inReplyTo`, if it is here. Ignored by `save_draft`. |

No new commands. `mail:changed` fires when sync adds, changes or removes a draft.
MCP returns `formatted` and `thread_id` in `list_drafts` and `read_draft`, and `update_draft` refuses to
replace the body of a formatted draft unless `replace_formatting` is true.

## Security

- The text of a draft from the server may quote hostile mail. MCP marks it as untrusted, as before.
- Attachments of a downloaded draft follow the same rules as all others: over MCP its recipients cannot
  be changed while it has any, and sending it asks in the app.
- Caps: 25 MB of attachments per downloaded draft, 200 drafts per account. Beyond that the draft is
  left on the server, untouched, and logged.
