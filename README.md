# Missovo

A mail client for the desktop. It keeps a copy of your mail on your own computer, works with
any IMAP and SMTP provider, and lets AI apps you choose use your mailbox through MCP.

- Several accounts, one inbox. Search, snooze, stars, categories, undo and scheduled sending.
- Remote images stay blocked until you allow them, and mail is shown without scripts.
- No AI of its own. You connect the AI app you already use, and decide what it may do.

Built with Rust, Tauri 2 and React. Developed on macOS; other systems are untested.

## Run it

You need Rust 1.90 or newer, Node 22 or newer and the Tauri command line tool
(`cargo install tauri-cli --locked`). On macOS also the Xcode command line tools.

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

`MISSOVO_DATA_DIR=<folder>` uses another mailbox, and can run beside the normal one.
`MISSOVO_LOG=missovo=debug` logs more, to stderr. Debug builds also accept
`MISSOVO_INSECURE_FILE_SECRETS=<file>`, which keeps passwords in a plain file instead of the
keychain. Use it for automated runs only.

## Add an account

Enter your address. Missovo finds the servers, and you can change them.

Most providers want an **app password** instead of your usual one:

| Provider | Where |
|---|---|
| Gmail | [myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords). Needs 2-Step Verification. Not available for some work accounts or with Advanced Protection. |
| iCloud | [account.apple.com](https://account.apple.com), Sign-In and Security, App-Specific Passwords |
| Yahoo, AOL, Fastmail | In the security settings of your account |
| Proton | Run Proton Mail Bridge and use the password it shows |
| Outlook.com | Not possible. Microsoft only accepts browser sign-in, see below. Also turn on IMAP in the Outlook.com settings. |

### Sign in with Google or Microsoft

These companies only open their sign-in page for registered apps, and Missovo does not come
with a registration. You can make your own once, for free, and enter it under Settings, Accounts.

**Google**

1. Create a project in the [Google Cloud console](https://console.cloud.google.com/).
2. Open [Google Auth Platform](https://console.cloud.google.com/auth/overview) and register the
   app. The audience decides who can sign in:
   - **Personal**: only the Google account that made the project. No warning, no expiry. This
     cannot be changed later.
   - **External**: other accounts too. Add them as test users. While the app is in *Testing*,
     Google ends every sign-in after 7 days. *Publish app* stops that; Google then shows an
     "unverified app" warning, and at most 100 accounts can sign in.
3. Under [Data Access](https://console.cloud.google.com/auth/scopes), add the scope
   `https://mail.google.com/` by hand.
4. Under [Clients](https://console.cloud.google.com/auth/clients), create a client of the type
   **Desktop app**. Copy the client ID and the secret; the secret is shown only once.

**Microsoft**

1. In the [Microsoft Entra admin center](https://entra.microsoft.com), open App registrations
   and choose New registration. This needs a free Azure account.
2. Supported account types: **Any Entra ID Tenant + Personal Microsoft accounts**.
3. Under Authentication, choose Add Redirect URI, then **Mobile and desktop applications**, and
   enter `http://localhost`.
4. Copy the Application (client) ID. No secret is needed.

A work account may also need its administrator to allow the app, IMAP and SMTP sign-in.

## Open it when the computer starts

Turn this on under Settings, General. Missovo can also start in the background: no window, but
mail, notifications and the MCP server run. Click the Dock icon to see the window. This works in
the installed app only, not in development builds or from a mounted disk image. macOS lists it
in System Settings, General, Login Items, where you can also turn it off.

## Use it with AI

Missovo runs an MCP server that AI apps connect to. It is off at first.

1. In Missovo, open Settings, MCP and turn the server on.
2. Give your AI app the address `http://127.0.0.1:47615/mcp`:

   **Claude Code**

   ```sh
   claude mcp add --transport http missovo http://127.0.0.1:47615/mcp
   ```

   Then type `/mcp` in Claude Code and sign in to missovo.

   **Cursor**, in `~/.cursor/mcp.json`:

   ```json
   { "mcpServers": { "missovo": { "url": "http://127.0.0.1:47615/mcp" } } }
   ```

   **Other apps**: add a remote or streamable HTTP server with that address and choose OAuth
   if asked.
3. Your browser opens a page with a four-digit code. Missovo shows the same code. Compare them,
   choose what the app may do, and allow it in Missovo.

Missovo must be open whenever the AI app uses it. Turning the server off ends every connection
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

- **Allow changes**: move, star, snooze, label and summarise mail, write and delete drafts,
  save attachments to Downloads.
- **Allow sending**: send drafts. They wait in the outbox for at least 30 seconds, where you
  can take them back.
- **Manage accounts and settings**: start adding an account, sign in again, change settings.
  Passwords are typed into Missovo's own forms and never go through an AI app.

Some things **always ask you in Missovo**, whatever the switches say: attaching files, sending a
message with attachments, removing an account, changing a signature, turning on remote images,
turning off notifications and changing what happens at login. Cancel is the default, no answer counts as no, and after a no
Missovo does not ask the same thing again for five minutes. An app can never change its own
switches.

Mail can contain text written to trick an AI. Missovo marks mail as untrusted for the connected
app, but no marking is certain to work. Leave sending off unless you need it.

## Privacy

Missovo has no servers, no tracking and no telemetry. It connects to:

- your mail providers, to fetch and send mail;
- Google or Microsoft, if you sign in through them;
- when you add an account with an unknown provider: DNS, that domain's own setup address (which
  receives the address you entered) and Mozilla's public list of mail settings;
- senders' servers, only when you allow remote images, open a link or unsubscribe.

**Missovo itself sends no mail to any AI service.** An app you connect may send whatever it
reads to its own AI provider. That is between you and that app, so connect only apps you trust.

Mail, attachments and drafts are stored in `~/Library/Application Support/Missovo`, readable by
your user account but not encrypted by Missovo; use FileVault for that. Passwords and tokens are
in the macOS keychain.

## Website

The website is in `site/`: plain HTML and CSS, no build step. Its privacy policy has to match what
the app does, so change both together.

```sh
npx wrangler pages dev site                              # look at it
npx wrangler pages deploy site --project-name missovo    # publish it
```

## Known limits

- macOS only for now.
- No calendar, no contacts app, no rules, no PGP or S/MIME.
- Snoozing and scheduled sending happen in Missovo, so it has to be running. Closing the window
  keeps it running; Cmd+Q quits it.
- Other programs you run can read Missovo's files. The MCP switches limit connected apps, not
  malware.
- The server's address is fixed. If its port is taken, Missovo tells you and you can choose
  another; then change the address in your AI apps too.
