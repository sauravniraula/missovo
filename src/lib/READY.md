# Shell: ready to build on

`npm install`, then `npm run dev -- --port <yours>`. Any browser gets the demo backend.
`?demo=empty` has no accounts, `?demo=plain` has no categories, gists or summaries.

UI tests: `OPENTELEX_PORT=<yours> npm run test:ui -- tests/ui/<your>.spec.ts`. The dev server starts by itself, with
hot reload off so edits by others do not reload your page mid-test. Start your spec's page with `page.goto("/")`.

## Data (src/lib)

| Import | Exports |
| --- | --- |
| `lib/app` | `useApp` (see app-types.ts). `updateComposer(key, draft)` writes a draft and its id back to `composers`. Call it after every save, or `compose({ id })` cannot find the open editor |
| `lib/api` | `call(name, args)`, `on(event, handler)` returns unsubscribe, `errorText(error)`, `pickFiles()`, `pickSavePath(filename)`, `tempDir()` |
| `lib/threads` | `patched(thread, action)`, and `useThreads` whose `pending` lists actions the core has not confirmed. The reader can apply those to `detail.thread` for instant star/unread |
| `lib/format` | `shortTime`, `fullTime`, `futureTime`, `relativeTime`, `fileSize`, `addressName`, `initials`, `sameEmail` (ignores case and +tag), `nowSeconds` |
| `lib/links` | `safeUrl(raw)` (http, https, mailto or null), `mismatchedDomain(url, text)`. To open a link always use `useApp().openLink` |
| `lib/times` | `snoozeChoices()`, `sendLaterChoices()`, `toLocalInput(ts)` |
| `lib/layers` | `useLayer(open, onClose)`: Escape handling for your own overlay, also pauses the mail shortcuts. Dialog and Menu already do it. `isTyping(target)` |

- Window event `opentelex:composer` (detail: key) asks an open editor to come forward and take focus.
- Window event `opentelex:key` is described in app-types.ts. The shell sends `snooze` only when a thread is open in the
  reader and nothing is ticked in the list.
- `compose(init)` does not touch the body. Signatures and quoting belong to the compose feature.
- Toasts with `until` show the text and the seconds left, so write `{ text: "Sending", until: item.sendAt, action }`.
- The shell wraps `AddAccount` (in a Dialog titled "Add account", or the full window when `first`), so render contents only.
- `SettingsDialog` and `CommandPalette` are always mounted. Return null when closed.
- In a pane header, keep `--titlebar` height and put `data-tauri-drag-region` on the empty parts.
- `<html data-theme>` is always "light" or "dark".

## Components (`import { ... } from "../../components"`)

| Component | Props |
| --- | --- |
| `Button` | `variant?: "default" \| "primary" \| "quiet" \| "danger"`, `size?: "s" \| "m"`, `icon?`, `busy?`, plus button attributes |
| `IconButton` | `label` (name and tooltip), `kbd?` (shown in the tooltip), `size?`, `pressed?`, children: a lucide icon at size 16 |
| `Menu` | `anchor: Element \| {x, y} \| null` (open while set), `onClose`, `label`, `items: MenuItem[]`, `align?: "start" \| "end"`, `children?`. Toggle it with `setAnchor((a) => (a ? null : el))` |
| `MenuItem` | `{ label, icon?, hint?, checked?, danger?, disabled?, stay?, run }`, `{ heading }` or `"separator"` |
| `TimeMenu` | `anchor`, `onClose`, `label`, `choices: {label, at}[]`, `confirm` (button text), `onPick(at)`, `align?` |
| `Dialog` | `title`, `onClose`, `footer?`, `width?` (440), `height?`, `bare?` (no header or padding), `className?`. Render it only while open. `data-autofocus` picks the first focus |
| `EmptyState` | `title`, `text?`, `icon?` (size 24, strokeWidth 1.5), `action?`, `tone?: "empty" \| "error"` |
| `Field` | `label`, `hint?`, `error?`, children: `(props) => <input className="input" {...props} />` |
| `Switch` | `label`, `hint?`, `checked`, `onChange(checked)`, `disabled?` (a whole row) |
| `Avatar` | `address`, `size?` (28) |
| `Spinner` | `size?` (14), `label?` (announced when set) |
| `Tooltip` | `label`, `kbd?`, one child element |

Also `features/threads/SnoozeMenu`: `SnoozeMenu({ anchor, ids, onClose, align? })` runs the action itself.

CSS: tokens in `src/styles/tokens.css`. Shared classes: `.input` (input, select, textarea), `.selectable` (text people
copy), `.truncate`, `.num` (tabular figures), `.sr-only`, `.field-hint`, `.field-error`.
