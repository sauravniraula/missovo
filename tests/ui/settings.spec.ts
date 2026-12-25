import { expect, test, type Page } from "@playwright/test";
import type { UiOpen } from "../../src/lib/types";

type Call = { name: string; args: any };
const calls = (page: Page, name: string): Promise<Call[]> =>
  page.evaluate((n) => window.__missovoDemo.calls.filter((c) => c.name === n) as Call[], name);
const failNext = (page: Page, name: string, message: string) =>
  page.evaluate(([n, m]) => window.__missovoDemo.failNext(n as never, m), [name, message]);
const delay = (page: Page, name: string, ms: number) =>
  page.evaluate(([n, d]) => window.__missovoDemo.delay(n as never, d as number), [name, ms] as const);

/** What the core does when a connected app wants something shown. */
const request = (page: Page, payload: UiOpen) => page.evaluate((p) => window.__missovoDemo.emit("ui:open", p), payload);

async function openSettings(page: Page, tab: "Accounts" | "MCP" | "General" = "Accounts") {
  await page.keyboard.press("Meta+,");
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("tab", { name: tab }).click();
  return dialog;
}
async function reopen(page: Page, tab: "Accounts" | "MCP" | "General" = "Accounts") {
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  return openSettings(page, tab);
}

test.beforeEach(async ({ page }) => {
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
});

test("tabs work from the keyboard and focus stays inside", async ({ page }) => {
  const dialog = await openSettings(page);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Meta+,");
  // Opens with the chosen tab focused.
  await expect(dialog.locator("[role=tab][aria-selected=true]")).toBeFocused();
  await dialog.getByRole("tab", { name: "Accounts" }).click();
  await page.keyboard.press("ArrowDown");
  await expect(dialog.getByRole("tab", { name: "MCP" })).toBeFocused();
  await expect(dialog.getByRole("heading", { name: "Use your mail in other apps" })).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await expect(dialog.getByRole("radio", { name: "Match system" })).toBeVisible();
  await page.keyboard.press("Shift+Tab");
  for (let i = 0; i < 12; i++) {
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => !!document.activeElement?.closest(".settings"))).toBe(true);
  }
});

test("account edits save on their own and survive reopening", async ({ page }) => {
  let dialog = await openSettings(page);
  await dialog.getByRole("button", { name: /mara@lindqvist.studio/ }).click();
  await dialog.getByLabel("Name").fill("Mara L");
  await dialog.getByLabel("Signature").fill("Mara\nStudio");
  await dialog.getByRole("radio", { name: "Plum" }).click();
  await expect(dialog.getByRole("status").filter({ hasText: "Saved" })).toBeVisible();
  await expect.poll(async () => (await calls(page, "update_account")).at(-1)?.args).toEqual({
    id: 1, displayName: "Mara L", color: "#9a5fa8", signature: "Mara\nStudio",
  });

  // Closing right after typing must not lose the edit.
  await dialog.getByLabel("Name").fill("Mara Lind");
  dialog = await reopen(page);
  await dialog.getByRole("button", { name: /mara@lindqvist.studio/ }).click();
  await expect(dialog.getByLabel("Name")).toHaveValue("Mara Lind");
  await expect(dialog.getByLabel("Signature")).toHaveValue("Mara\nStudio");
  await expect(dialog.getByRole("radio", { name: "Plum" })).toBeChecked();
});

test("overlapping saves build on each other", async ({ page }) => {
  await delay(page, "update_account", 400);
  const dialog = await openSettings(page);
  await dialog.getByRole("button", { name: /mara@lindqvist.studio/ }).click();
  await dialog.getByLabel("Name").fill("First edit");
  await dialog.getByRole("radio", { name: "Blue" }).click();
  await dialog.getByRole("radio", { name: "Rose" }).click();
  await dialog.getByLabel("Signature").fill("Last edit");
  await dialog.getByLabel("Signature").blur();
  await expect.poll(async () => (await calls(page, "update_account")).length).toBe(4);
  expect((await calls(page, "update_account")).at(-1)!.args).toMatchObject({
    displayName: "First edit", color: "#c0567a", signature: "Last edit",
  });
});

test("a failed save restores the old value, says why and can be retried", async ({ page }) => {
  const dialog = await openSettings(page);
  await dialog.getByRole("button", { name: /mara@lindqvist.studio/ }).click();
  await failNext(page, "update_account", "The disk is full.");
  await dialog.getByLabel("Name").fill("Will not stick");
  await dialog.getByLabel("Name").blur();
  await expect(dialog.getByRole("alert")).toContainText("The name was not saved. The disk is full.");
  await expect(dialog.getByLabel("Name")).toHaveValue("Mara Lindqvist");
  await dialog.getByRole("alert").getByRole("button", { name: "Try again" }).click();
  await expect(dialog.getByLabel("Name")).toHaveValue("Will not stick");
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});

test("a rejected password can be replaced", async ({ page }) => {
  const dialog = await openSettings(page);
  // The account that needs attention is open from the start.
  await expect(dialog.getByText("The server no longer accepts this password.")).toBeVisible();
  await dialog.getByRole("button", { name: "Enter new password" }).click();
  await expect(dialog.getByLabel("New password")).toBeFocused();
  await dialog.getByLabel("New password").fill("wrong");
  await page.keyboard.press("Enter");
  await expect(dialog.getByText("The server rejected this password.")).toBeVisible();
  await expect(dialog.getByLabel("New password")).toHaveValue("wrong");
  await dialog.getByLabel("New password").fill("right-password");
  await dialog.getByRole("button", { name: "Save password" }).click();
  await expect(dialog.getByLabel("New password")).toHaveCount(0);
  await expect(dialog.getByText("Sign-in needed")).toHaveCount(0);
  expect(await page.content()).not.toContain("right-password");
});

test("removing an account asks first and says what is deleted", async ({ page }) => {
  const dialog = await openSettings(page);
  await dialog.getByRole("button", { name: /mara@lindqvist.studio/ }).click();
  await dialog.getByRole("button", { name: "Remove account" }).focus();
  await page.keyboard.press("Enter");
  const confirm = page.getByRole("dialog", { name: "Remove mara@lindqvist.studio?" });
  await expect(confirm).toContainText("This deletes the copy on this computer");
  await expect(confirm).toContainText("Mail on imap.fastmail.com stays there");
  await expect(confirm.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(confirm).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Remove account" })).toBeFocused();
  expect(await calls(page, "remove_account")).toHaveLength(0);

  await dialog.getByRole("button", { name: "Remove account" }).click();
  await confirm.getByRole("button", { name: "Remove account" }).click();
  await expect(confirm).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /mara@lindqvist.studio/ })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /mara.lindqvist@gmail.com/ })).toBeVisible();
  expect((await calls(page, "remove_account")).map((c) => c.args)).toEqual([{ id: 1 }]);
});

test("general settings persist", async ({ page }) => {
  let dialog = await openSettings(page, "General");
  await dialog.getByRole("radio", { name: "Dark" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await dialog.getByLabel("Undo send").selectOption("20");
  await dialog.getByRole("switch", { name: "Load remote images" }).click();
  await dialog.getByRole("switch", { name: "Notifications" }).click();
  await expect.poll(async () => (await calls(page, "set_app_settings")).at(-1)?.args.settings).toEqual({
    theme: "dark", undoSendSeconds: 20, loadRemoteImages: true, notifications: false, launchAtLogin: false, startHidden: false,
  });

  await failNext(page, "set_app_settings", "The disk is full.");
  await dialog.getByRole("switch", { name: "Notifications" }).click();
  await expect(page.getByText("The disk is full.")).toBeVisible();
  await expect(dialog.getByRole("switch", { name: "Notifications" })).not.toBeChecked();

  await page.reload();
  await expect(page.locator(".app")).toBeVisible();
  dialog = await openSettings(page, "General");
  await expect(dialog.getByRole("radio", { name: "Dark" })).toBeChecked();
  await expect(dialog.getByLabel("Undo send")).toHaveValue("20");
  await expect(dialog.getByRole("switch", { name: "Load remote images" })).toBeChecked();
});

test("opening at login, and starting in the background only with it", async ({ page }) => {
  const dialog = await openSettings(page, "General");
  const login = dialog.getByRole("switch", { name: "Open at login" });
  const hidden = dialog.getByRole("switch", { name: "Start in the background" });
  await expect(login).not.toBeChecked();
  await expect(hidden).toBeDisabled();

  await failNext(page, "set_app_settings", "Move the app to Applications first.");
  await login.click();
  await expect(page.getByText("Move the app to Applications first.")).toBeVisible();
  await expect(login).not.toBeChecked();

  await login.click();
  await hidden.click();
  await expect(hidden).toBeChecked();
  await expect.poll(async () => (await calls(page, "set_app_settings")).at(-1)?.args.settings).toMatchObject({ launchAtLogin: true, startHidden: true });
  await login.click();
  await expect(hidden).toBeDisabled();
  await expect(hidden).not.toBeChecked();
});

/** Collects what the copy buttons put on the clipboard. */
async function watchCopies(page: Page) {
  await page.evaluate(() => {
    const copied: string[] = [];
    (window as any).copied = copied;
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (t: string) => void copied.push(t) } });
  });
  return () => page.evaluate(() => (window as any).copied.at(-1) as string);
}

test("MCP: turning the server on, and copying what each app needs", async ({ page }) => {
  const lastCopy = await watchCopies(page);
  let dialog = await openSettings(page, "MCP");
  const server = dialog.getByRole("switch", { name: "MCP server" });
  const state = dialog.locator(".settings-state");
  await expect(server).not.toBeChecked();
  // The first thing on the page, with its state.
  await expect(dialog.getByRole("tabpanel").locator("button").first()).toHaveAttribute("role", "switch");
  await expect(state).toHaveText("Off");
  await expect(dialog.getByText("Turning it off disconnects all apps at once. They are remembered")).toBeVisible();
  await expect(dialog.getByText("A connected app may send the mail it reads to its own AI provider")).toBeVisible();
  await expect(dialog.getByRole("heading", { name: "Connect an app" })).toHaveCount(0);

  await server.click();
  await expect(state).toHaveText("On, listening at 127.0.0.1:47615");
  await expect(dialog.getByText("No app is connected yet.")).toBeVisible();
  expect((await calls(page, "set_mcp_server")).map((c) => c.args)).toEqual([{ enabled: true, port: 47615, publicUrl: null }]);

  await dialog.getByRole("button", { name: "Copy address" }).click();
  await expect(dialog.getByText("Copied")).toBeVisible();
  expect(await lastCopy()).toBe("http://127.0.0.1:47615/mcp");
  await dialog.getByRole("button", { name: "Copy terminal command" }).click();
  expect(await lastCopy()).toMatch(/^claude mcp add --transport http --scope user \w+ http:\/\/127\.0\.0\.1:47615\/mcp$/);
  await dialog.getByRole("radio", { name: /Cursor/ }).click();
  await expect(dialog.getByText("~/.cursor/mcp.json")).toBeVisible();
  await dialog.getByRole("button", { name: "Copy configuration" }).click();
  expect(Object.values(JSON.parse(await lastCopy()).mcpServers)).toEqual([{ url: "http://127.0.0.1:47615/mcp" }]);
  await dialog.getByRole("radio", { name: "Other app" }).click();
  await dialog.getByRole("button", { name: "Copy server address" }).click();
  expect(await lastCopy()).toBe("http://127.0.0.1:47615/mcp");
  await dialog.getByRole("button", { name: /Copy request: Summarise my unread mail/ }).click();
  expect(await lastCopy()).toContain("Summarise my unread mail");

  dialog = await reopen(page, "MCP");
  await expect(server).toBeChecked();
  await failNext(page, "set_mcp_server", "The database is busy.");
  await server.click();
  await expect(dialog.getByRole("alert")).toContainText("The server setting was not saved. The database is busy.");
  await expect(server).toBeChecked();
  await server.click();
  await expect(server).not.toBeChecked();
  await expect(state).toHaveText("Off");
});

test("MCP: turning it off keeps the apps, and the way to open at login", async ({ page }) => {
  await page.goto("/?demo=mcp");
  await expect(page.locator(".app")).toBeVisible();
  const dialog = await openSettings(page, "MCP");
  await dialog.getByRole("switch", { name: "MCP server" }).click();
  await expect(dialog.locator(".settings-state")).toHaveText("Off");
  await expect(dialog.getByRole("button", { name: /Claude Code.*Signs in/ })).toBeVisible();
  await expect(dialog.getByText(/The server only runs while \w+ is open/)).toBeVisible();
  await dialog.getByRole("button", { name: "Open at login" }).click();
  await expect(dialog.getByRole("tab", { name: "General" })).toHaveAttribute("aria-selected", "true");
  await expect(dialog.getByRole("switch", { name: "Open at login" })).toBeFocused();
});

test("MCP: a port in use is explained and can be changed", async ({ page }) => {
  await page.evaluate(() => void window.__missovoDemo.takenPorts.add(47615));
  const dialog = await openSettings(page, "MCP");
  await dialog.getByRole("switch", { name: "MCP server" }).click();
  const trouble = dialog.getByRole("alert").filter({ hasText: "in use" });
  await expect(trouble).toContainText("Port 47615 is in use by another app.");
  await expect(dialog.locator(".settings-state")).toHaveText("On, but not running");
  await trouble.getByRole("button", { name: "Try again" }).click();
  await expect.poll(async () => (await calls(page, "set_mcp_server")).length).toBe(2);
  await expect(trouble).toBeVisible();

  await trouble.getByRole("button", { name: "Change port" }).click();
  const port = dialog.getByLabel("Port");
  await expect(port).toBeFocused();
  await page.keyboard.type("80");
  await expect(port).toHaveValue("80");
  await page.keyboard.press("Enter");
  await expect(dialog.getByText("Enter a number from 1024 to 65535.")).toBeVisible();
  expect(await calls(page, "set_mcp_server")).toHaveLength(2);
  await port.fill("47700");
  await page.keyboard.press("Enter");
  await expect(dialog.locator(".settings-state")).toHaveText("On, listening at 127.0.0.1:47700");
  await expect(trouble).toHaveCount(0);
  await expect(dialog.getByLabel("address", { exact: true })).toHaveText("http://127.0.0.1:47700/mcp");
});

test("MCP: the public address", async ({ page }) => {
  const lastCopy = await watchCopies(page);
  const dialog = await openSettings(page, "MCP");
  await dialog.getByRole("switch", { name: "MCP server" }).click();
  await dialog.getByRole("button", { name: "Advanced" }).click();
  await expect(dialog.getByText(/such as claude\.ai, cannot reach this computer/)).toBeVisible();
  const field = dialog.getByLabel("Public address");
  await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();
  await field.fill("http://mail.example.net");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByText("Enter an address that starts with https://")).toBeVisible();

  // A failed save keeps what was typed.
  await failNext(page, "set_mcp_server", "The database is busy.");
  await field.fill("https://mail.example.net");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toContainText("The address was not saved.");
  await expect(field).toHaveValue("https://mail.example.net");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("button", { name: "Save" })).toBeDisabled();
  expect((await calls(page, "set_mcp_server")).at(-1)!.args).toEqual({ enabled: true, port: 47615, publicUrl: "https://mail.example.net" });
  await dialog.getByRole("radio", { name: "Other app" }).click();
  await dialog.getByRole("button", { name: "Copy public address" }).click();
  expect(await lastCopy()).toBe("https://mail.example.net/mcp");
});

test("MCP: permissions of a connected app", async ({ page }) => {
  await page.goto("/?demo=mcp");
  await expect(page.locator(".app")).toBeVisible();
  const dialog = await openSettings(page, "MCP");
  const row = dialog.getByRole("button", { name: /Grok Build/ }).and(dialog.locator("[aria-expanded]"));
  await expect(row).toContainText("Signs in at www.cursor.com");
  await expect(row).toContainText("Not used yet");
  await expect(dialog.getByRole("button", { name: /Claude Code.*Signs in on this computer.*Last used 4 min ago/ })).toBeVisible();
  await row.click();
  const app = dialog.getByRole("group", { name: "What Grok Build may do" });
  const changes = app.getByRole("switch", { name: "Make changes" });
  const sending = app.getByRole("switch", { name: "Send mail" });

  await sending.click();
  const confirm = page.getByRole("dialog", { name: "to send mail?" });
  await expect(confirm).toContainText("30 seconds");
  await expect(confirm.getByRole("button", { name: "Cancel" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(confirm).toHaveCount(0);
  await expect(sending).not.toBeChecked();
  expect(await calls(page, "update_mcp_app")).toHaveLength(0);

  // Both at once: the second save must include the first.
  await delay(page, "update_mcp_app", 300);
  await changes.click();
  await sending.click();
  await confirm.getByRole("button", { name: "Allow sending" }).click();
  await expect.poll(async () => (await calls(page, "update_mcp_app")).map((c) => c.args)).toEqual([
    { id: "app-2", permissions: { allowChanges: true, allowSend: false, allowManage: false } },
    { id: "app-2", permissions: { allowChanges: true, allowSend: true, allowManage: false } },
  ]);
  await expect(row).toContainText("Read, change, send");
  const stored = () => page.evaluate(async () => {
    const path = "/src/lib/demo.ts";
    return (await (await import(path)).demoHost.call("mcp_apps", {})).find((a: any) => a.id === "app-2").allowSend;
  });
  await expect.poll(stored).toBe(true);

  await failNext(page, "update_mcp_app", "The database is busy.");
  await changes.click();
  await expect(dialog.getByRole("alert")).toContainText("Make changes for Grok Build was not saved. The database is busy.");
  await expect(changes).toBeChecked();

  // Changed behind the page's back.
  await page.evaluate(async () => {
    const path = "/src/lib/demo.ts";
    const { demoHost } = await import(path);
    await demoHost.call("update_mcp_app", { id: "app-2", permissions: { allowChanges: false, allowSend: false, allowManage: true } });
  });
  await expect(app.getByRole("switch", { name: "Manage accounts and settings" })).toBeChecked();
  await expect(sending).not.toBeChecked();
});

test("MCP: disconnecting asks first", async ({ page }) => {
  await page.goto("/?demo=mcp");
  await expect(page.locator(".app")).toBeVisible();
  const dialog = await openSettings(page, "MCP");
  const row = dialog.getByRole("button", { name: /Claude Code.*Signs in/ });
  await row.click();
  const app = dialog.getByRole("group", { name: "What Claude Code may do" });
  await app.getByRole("button", { name: "Disconnect" }).click();
  const confirm = page.getByRole("dialog", { name: "Disconnect" });
  await page.keyboard.press("Escape");
  await expect(confirm).toHaveCount(0);
  await expect(row).toBeVisible();
  expect(await calls(page, "disconnect_mcp_app")).toHaveLength(0);
  await app.getByRole("button", { name: "Disconnect" }).click();
  await confirm.getByRole("button", { name: "Disconnect" }).click();
  await expect(confirm).toHaveCount(0);
  await expect(row).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /Grok Build.*Signs in/ })).toBeVisible();
  expect((await calls(page, "disconnect_mcp_app")).map((c) => c.args)).toEqual([{ id: "app-1" }]);
});

test("MCP: settings that cannot be read", async ({ page }) => {
  await page.route("**/src/lib/demo.ts*", async (route) => {
    const response = await route.fetch();
    const code = (await response.text()).replace(/mcp_server: \(\) => /, `mcp_server: () => !window.__unlocked ? fail("The database is locked.") : `);
    await route.fulfill({ response, body: code });
  });
  await page.reload();
  await expect(page.locator(".app")).toBeVisible();
  const dialog = await openSettings(page, "MCP");
  await expect(dialog.getByRole("alert")).toContainText("The database is locked.");
  await page.evaluate(() => void ((window as any).__unlocked = true));
  await dialog.getByRole("button", { name: "Try again" }).click();
  await expect(dialog.getByRole("switch", { name: "MCP server" })).toBeVisible();
});

test("a connected app can ask for a new password", async ({ page }) => {
  await request(page, { what: "password", accountId: 1 });
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await expect(dialog.getByText("A connected app asked for a new password.")).toBeVisible();
  await expect(dialog.getByLabel("New password")).toBeFocused();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog.getByLabel("New password")).toHaveCount(0);

  // The same request works again after it was closed, and after settings were.
  await request(page, { what: "password", accountId: 1 });
  await expect(dialog.getByLabel("New password")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await openSettings(page);
  await expect(dialog.getByLabel("New password")).toHaveCount(0);

  await request(page, { what: "password", accountId: 1 });
  await dialog.getByLabel("New password").fill("new-one");
  await page.keyboard.press("Enter");
  await expect(dialog.getByLabel("New password")).toHaveCount(0);
  expect((await calls(page, "set_account_password")).map((c) => c.args)).toEqual([{ id: 1, password: "new-one" }]);
});

test("requests do not wipe or take over a form in use", async ({ page }) => {
  await request(page, { what: "password", accountId: 1 });
  const dialog = page.getByRole("dialog", { name: "Settings" });
  const field = dialog.getByLabel("New password");
  await field.fill("half-typed");

  await request(page, { what: "password", accountId: 3 });
  await expect(dialog.getByText("A connected app asked for a new password for mara@harborworks.org.")).toBeVisible();
  await request(page, { what: "oauthClient", provider: "outlook" });
  await expect(dialog.getByText("A connected app asked you to register Microsoft sign-in.")).toBeVisible();
  await expect(field).toHaveValue("half-typed");
  await expect(field).toBeFocused();

  // Being sent to another tab keeps it too.
  await request(page, { what: "settings", tab: "mcp" });
  await expect(dialog.getByRole("heading", { name: "Use your mail in other apps" })).toBeVisible();
  await dialog.getByRole("tab", { name: "Accounts" }).click();
  await expect(field).toHaveValue("half-typed");

  await dialog.getByRole("button", { name: "Open form" }).last().click();
  const client = page.getByRole("dialog", { name: "Microsoft client ID" });
  await expect(client.getByLabel("Client ID")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(field).toHaveValue("half-typed");

  await dialog.getByRole("button", { name: "Open form" }).click();
  await expect(dialog.getByRole("button", { name: /mara@harborworks.org/ })).toHaveAttribute("aria-expanded", "true");
  await expect(field).toHaveValue("");
});

test("a connected app can ask for a client id", async ({ page }) => {
  await request(page, { what: "oauthClient", provider: "gmail" });
  const dialog = page.getByRole("dialog", { name: "Google client ID" });
  await expect(dialog.getByLabel("Client ID")).toHaveValue("demo-client.apps.example");
  await expect(dialog.getByText("One is stored. Leave this empty to keep it.")).toBeVisible();
  await dialog.getByLabel("Client ID").fill("new-id");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  expect((await calls(page, "set_oauth_client")).map((c) => c.args)).toEqual([{ provider: "gmail", clientId: "new-id", clientSecret: null }]);
});