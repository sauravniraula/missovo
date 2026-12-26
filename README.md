# Opentelex

A mail client for the desktop. It keeps a copy of your mail on your own computer, works with
any IMAP and SMTP provider, and lets AI apps you choose use your mailbox through MCP.

<picture><source srcset="site/img/app-dark.webp" media="(prefers-color-scheme: dark)"><img src="site/img/app-light.webp" alt="The Opentelex window: accounts on the left, the shared inbox in the middle and an open conversation on the right"></picture>

- Several accounts, one inbox. Search, snooze, stars, categories, undo and scheduled sending.
- Remote images stay blocked until you allow them, and mail is shown without scripts.
- No AI of its own. You connect the AI app you already use, and decide what it may do.

Built with Rust, Tauri 2 and React, for macOS and Linux.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="site/img/app-light.webp" alt="The main window in light mode"><br>Light mode</td>
    <td width="50%"><img src="site/img/app-dark.webp" alt="The main window in dark mode"><br>Dark mode. It follows your system, or you choose.</td>
  </tr>
  <tr>
    <td width="50%"><picture><source srcset="docs/images/today-dark.webp" media="(prefers-color-scheme: dark)"><img src="docs/images/today-light.webp" alt="Today: what is unread, starred and still to do"></picture><br>Today: what is unread, starred and still to do</td>
    <td width="50%"><picture><source srcset="docs/images/reply-dark.webp" media="(prefers-color-scheme: dark)"><img src="docs/images/reply-light.webp" alt="Writing a reply"></picture><br>Writing a reply</td>
  </tr>
  <tr>
    <td width="50%"><picture><source srcset="docs/images/ai-apps-dark.webp" media="(prefers-color-scheme: dark)"><img src="docs/images/ai-apps-light.webp" alt="Connecting an AI app you already use"></picture><br>Connecting an AI app you already use</td>
    <td width="50%"><picture><source srcset="docs/images/approve-dark.webp" media="(prefers-color-scheme: dark)"><img src="docs/images/approve-light.webp" alt="Deciding what that app may do"></picture><br>Deciding what that app may do</td>
  </tr>
</table>

The mailbox in the pictures is made up.

## Install it

Download it from the [latest release](https://github.com/sauravniraula/opentelex/releases/latest),
which also says how to open it. There are files for Macs with Apple silicon and for Linux on
x86-64 and ARM64.

## Run it

You need Rust 1.90 or newer, Node 22 or newer and the Tauri command line tool
(`cargo install tauri-cli --locked`). On macOS also the Xcode command line tools, on Linux the
packages listed in `.github/workflows/release.yml`.

```sh
npm install
cargo tauri dev      # run with live reload
cargo tauri build    # make the app, in target/release/bundle
```

The app is signed for local use only, not notarised. On another Mac, macOS will ask before
opening it.

Tests:

```sh
cargo test --workspace
npm run typecheck && npm run test:ui
```

`OPENTELEX_DATA_DIR=<folder>` uses another mailbox, and can run beside the normal one.
`OPENTELEX_LOG=opentelex=debug` logs more, to stderr. Debug builds also accept
`OPENTELEX_INSECURE_FILE_SECRETS=<file>`, which keeps passwords in a plain file instead of the
keychain. Use it for automated runs only.

## Add an account

Enter your address. Opentelex finds the servers, and you can change them.

Most providers want an **app password** instead of your usual one:

| Provider | Where |
|---|---|
| Gmail | [myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords). Needs 2-Step Verification. Not available for some work accounts or with Advanced Protection. |
| Yahoo, AOL, Fastmail | In the security settings of your account |
| Proton | Run Proton Mail Bridge and use the password it shows |
| Outlook.com, Microsoft 365, iCloud | Not supported yet |

For Gmail you can also sign in on Google's own page in the browser. A work account may need its
administrator to allow Opentelex.

## Register the app with Google

Only whoever builds Opentelex does this. Google opens its sign-in page for registered apps only, so
the registration is built in. Copy `config/oauth.env.example` to `config/oauth.env`, which Git
ignores, fill it in and build. Without it the app works, but has no Google sign-in.

1. Create a project in the [Google Cloud console](https://console.cloud.google.com/).
2. Open [Google Auth Platform](https://console.cloud.google.com/auth/overview) and register the
   app with the audience **External**. While it is in *Testing*, only test users can sign in and
   Google ends every sign-in after 7 days. *Publish app* stops both; until Google has verified the
   app, it shows an "unverified app" warning and lets at most 100 accounts in.
3. Under [Data Access](https://console.cloud.google.com/auth/scopes), add the scope
   `https://mail.google.com/` by hand.
4. Under [Clients](https://console.cloud.google.com/auth/clients), create a client of the type
   **Desktop app**. Copy the client ID and the secret; the secret is shown only once. Anyone can
   read it out of the app, and Google does not count on it staying secret in desktop apps.

An account stays tied to the client ID it signed in with. After a change of ID, everyone has to
sign in again.

## Open it when the computer starts

Turn this on under Settings, General. Opentelex can also start in the background: no window, but
mail, notifications and the MCP server run. On a Mac it is then in the menu bar only, not in the
Dock, just as after closing the window. Click the icon there, or open the app again, to see the
window. This works in the installed app only, not in development builds or from a mounted
disk image. macOS lists it in System Settings, General, Login Items, where you can also turn it
off.

## Use it with AI

Opentelex runs an MCP server that AI apps connect to. It is off at first.

1. In Opentelex, open Settings, MCP and turn the server on.
2. Give your AI app the address `http://127.0.0.1:47615/mcp`:

   **Claude Code**

   ```sh
   claude mcp add --transport http opentelex http://127.0.0.1:47615/mcp
   ```

   Then type `/mcp` in Claude Code and sign in to opentelex.

   **Cursor**, in `~/.cursor/mcp.json`:

   ```json
   { "mcpServers": { "opentelex": { "url": "http://127.0.0.1:47615/mcp" } } }
   ```

   **Other apps**: add a remote or streamable HTTP server with that address and choose OAuth
   if asked.
3. Your browser opens a page with a four-digit code. Opentelex shows the same code. Compare them,
   choose what the app may do, and allow it in Opentelex.

Opentelex must be open whenever the AI app uses it. Turning the server off ends every connection
at once; apps you allowed are remembered for when you turn it on again.

**Apps that run in a cloud** cannot reach your computer. That includes claude.ai, ChatGPT and
the custom connectors of Claude Desktop, which Anthropic's servers connect to. For those you
need an https tunnel of your own, such as Cloudflare Tunnel or ngrok, to
`http://127.0.0.1:47615`. Enter its https address in Settings, MCP, and give the cloud app that
address followed by `/mcp`. The server is then reachable from the internet, protected by the
sign-in only, so close the tunnel when you do not need it.

### What a connected app may do

Every connected app can **read and search all your mail**. Three switches per app add to that.
All are off until you turn them on, and you can change them or disconnect the app at any time:

- **Allow changes**: move, star, snooze, label and summarise mail, also thousands of conversations
  at once, write and delete drafts, save attachments to Downloads.
- **Allow sending**: send drafts. They wait in the outbox for at least 30 seconds, where you
  can take them back.
- **Manage accounts and settings**: start adding an account, sign in again, change settings.
  Passwords are typed into Opentelex's own forms and never go through an AI app.

Some things **always ask you in Opentelex**, whatever the switches say: attaching files, sending a
message with attachments, removing an account, changing a signature, turning on remote images,
turning off notifications and changing what happens at login. Cancel is the default, no answer counts as no, and after a no
Opentelex does not ask the same thing again for five minutes. An app can never change its own
switches.

**To clean up a full mailbox**, ask the app to summarise it by sender, then to show you a preview of
what it would trash, archive or mark as read. Starred mail, mail with attachments and
conversations you have written in are skipped unless you say otherwise. A whole clean-up can be
undone for 30 days, and no app can delete mail for good. [How it works](docs/MCP.md#cleaning-up-a-large-mailbox).

Mail can contain text written to trick an AI. Opentelex marks mail as untrusted for the connected
app, but no marking is certain to work. Leave sending off unless you need it.

## Privacy

Opentelex has no servers, no tracking and no telemetry. It connects to:

- your mail providers, to fetch and send mail;
- Google or Microsoft, if you sign in through them;
- when you add an account with an unknown provider: DNS, that domain's own setup address (which
  receives the address you entered) and Mozilla's public list of mail settings;
- senders' servers, only when you allow remote images, open a link or unsubscribe.

**Opentelex itself sends no mail to any AI service.** An app you connect may send whatever it
reads to its own AI provider. That is between you and that app, so connect only apps you trust.

Mail, attachments and drafts are stored in `~/Library/Application Support/Opentelex`, readable by
your user account but not encrypted by Opentelex; use FileVault for that. Passwords and tokens are
in the macOS keychain, or the Secret Service (GNOME Keyring, KWallet) on Linux. There, the mail is
in `~/.local/share/Opentelex`.

## Release a new version

1. Raise `version` in `Cargo.toml` and add the notes as `docs/releases/<version>.md`. Merge both.
2. Tag the merged commit on `main` and push the tag, for example
   `git tag v0.2.0 && git push origin v0.2.0`. GitHub tests and builds everything, then makes the
   release. If anything fails, nothing is published; run the failed jobs again from Actions.

The Google registration comes from the repository secrets `OPENTELEX_GOOGLE_CLIENT_ID` and
`OPENTELEX_GOOGLE_CLIENT_SECRET`.

## Website

The website is in `site/`: plain HTML and CSS, no build step. Its privacy policy has to match what
the app does, so change both together.

```sh
npx wrangler pages dev site                              # look at it
npx wrangler pages deploy site --project-name opentelex    # publish it
```

## Known limits

- No Windows version. Linux is tested automatically only.
- No calendar, no contacts app, no rules, no PGP or S/MIME.
- Snoozing and scheduled sending happen in Opentelex, so it has to be running. Closing the window
  keeps it running; Cmd+Q quits it.
- Other programs you run can read Opentelex's files. The MCP switches limit connected apps, not
  malware.
- The server's address is fixed. If its port is taken, Opentelex tells you and you can choose
  another; then change the address in your AI apps too.

## License

[MIT](LICENSE). The website's font, Bricolage Grotesque, has its own license in
`site/img/bricolage-LICENSE.txt`.
