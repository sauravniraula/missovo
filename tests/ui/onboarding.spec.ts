import { expect, test, type Page } from "@playwright/test";
import type { UiOpen } from "../../src/lib/types";

type Call = { name: string; args: any };
const calls = (page: Page, name: string): Promise<Call[]> =>
  page.evaluate((n) => window.__opentelexDemo.calls.filter((c) => c.name === n) as Call[], name);
const failNext = (page: Page, name: string, message: string) =>
  page.evaluate(([n, m]) => window.__opentelexDemo.failNext(n as never, m), [name, message]);
const delay = (page: Page, name: string, ms: number) =>
  page.evaluate(([n, d]) => window.__opentelexDemo.delay(n as never, d as number), [name, ms] as const);

/** What the core does when a connected app wants something shown. */
const request = (page: Page, payload: UiOpen) => page.evaluate((p) => window.__opentelexDemo.emit("ui:open", p), payload);

/** The first-run window. */
async function openFirst(page: Page) {
  await page.goto("/?demo=empty");
  await expect(page.getByRole("heading", { name: "Opentelex" })).toBeVisible();
}
/** The dialog, opened from settings. */
async function openDialog(page: Page) {
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
  await page.keyboard.press("Meta+,");
  await page.getByRole("tab", { name: "Accounts" }).click();
  await page.getByRole("button", { name: "Add account" }).click();
  const dialog = page.getByRole("dialog", { name: "Add account" });
  await expect(dialog.getByLabel("Email address")).toBeFocused();
  return dialog;
}
async function enterAddress(page: Page, email: string) {
  await page.getByLabel("Email address").fill(email);
  await page.getByRole("button", { name: "Continue" }).click();
}

test("password account, first run", async ({ page }) => {
  await openFirst(page);
  await expect(page.getByLabel("Email address")).toBeFocused();
  await page.getByLabel("Your name").fill("Ada Berg");
  await enterAddress(page, "ada@fastmail.com");

  await expect(page.getByLabel("App password")).toBeFocused();
  await expect(page.getByText("Fastmail needs an app password.")).toBeVisible();
  await page.getByRole("button", { name: "Open help page" }).click();
  expect(await page.evaluate(() => window.__opentelexDemo.opened)).toEqual(["https://app.fastmail.com/settings/security"]);

  await page.getByLabel("App password").fill("hunter2-secret");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "ada@fastmail.com was added" })).toBeVisible();

  const [{ args }] = await calls(page, "add_account");
  expect(args.input).toMatchObject({ email: "ada@fastmail.com", displayName: "Ada Berg", password: "hunter2-secret" });
  expect(args.input.server.imap).toEqual({ host: "imap.fastmail.com", port: 993, security: "tls" });
  expect(await page.content()).not.toContain("hunter2-secret");

  await page.getByRole("button", { name: "Add another account" }).click();
  await expect(page.getByLabel("Email address")).toHaveValue("");
  await enterAddress(page, "ADA@fastmail.com");
  await expect(page.getByText("ada@fastmail.com is already set up")).toBeVisible();
});

test("the closing step leads to the mailbox", async ({ page }) => {
  await openFirst(page);
  await enterAddress(page, "ada@example.org");
  await page.getByLabel("Password").fill("pw");
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: "Start reading" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".app")).toBeVisible();
});

test("a rejection names the server and keeps what was typed", async ({ page }) => {
  await openFirst(page);
  await enterAddress(page, "ada@example.org");
  await page.getByLabel("Password").fill("typed-password");
  await page.getByRole("button", { name: "Advanced: server settings" }).click();
  const outgoing = page.getByRole("group", { name: "Outgoing mail (SMTP)" });
  await outgoing.getByLabel("Server").fill("mail.example.org");
  await outgoing.getByLabel("Security").selectOption("starttls");
  await expect(outgoing.getByLabel("Port")).toHaveValue("587");

  await failNext(page, "add_account", "Outgoing mail (SMTP): The server rejected this password.");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  const alert = page.getByRole("alert");
  await expect(alert).toContainText("Problem with the outgoing mail server, mail.example.org");
  await expect(alert).toContainText("The server rejected this password.");
  await expect(page.getByLabel("Password")).toHaveValue("typed-password");
  await expect(page.getByLabel("Password")).toBeFocused();
  await expect(outgoing.getByLabel("Server")).toHaveValue("mail.example.org");

  // The password is in the field only, not in the markup.
  expect(await page.content()).not.toContain("typed-password");

  // Going back and forth keeps the edited settings.
  await page.getByRole("button", { name: "Back" }).click();
  await expect(page.getByLabel("Email address")).toHaveValue("ada@example.org");
  await page.getByRole("button", { name: "Continue" }).click();
  await page.getByLabel("Password").fill("typed-password");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "ada@example.org was added" })).toBeVisible();
  const last = (await calls(page, "add_account")).at(-1)!;
  expect(last.args.input.server.smtp).toEqual({ host: "mail.example.org", port: 587, security: "starttls" });
});

test("failed detection leads to manual settings", async ({ page }) => {
  await openFirst(page);
  await enterAddress(page, "not an address");
  await expect(page.getByText("Enter a full email address")).toBeVisible();

  await failNext(page, "detect_settings", "You appear to be offline.");
  await enterAddress(page, "ada@localhost.test");
  await expect(page.getByText("Could not find the settings for localhost.test. You appear to be offline.")).toBeVisible();
  await page.getByRole("button", { name: "Set up manually" }).click();

  const incoming = page.getByRole("group", { name: "Incoming mail (IMAP)" });
  await expect(incoming.getByLabel("Server")).toHaveValue("imap.localhost.test");
  await expect(incoming.getByLabel("Security").locator("option")).toHaveText(["TLS", "STARTTLS"]);

  // No encryption is offered for this computer only, and withdrawn again.
  await incoming.getByLabel("Server").fill("127.0.0.1");
  await incoming.getByLabel("Security").selectOption("none");
  await incoming.getByLabel("Server").fill("mail.example.org");
  await expect(incoming.getByLabel("Security")).toHaveValue("tls");
  await incoming.getByLabel("Server").fill("127.0.0.1");
  await incoming.getByLabel("Security").selectOption("none");
  await incoming.getByLabel("Port").fill("99999");
  await page.getByLabel("Password").fill("pw");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByText("1 to 65535")).toBeVisible();
  expect(await calls(page, "add_account")).toHaveLength(0);

  await incoming.getByLabel("Port").fill("1143");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "ada@localhost.test was added" })).toBeVisible();
  const [{ args }] = await calls(page, "add_account");
  expect(args.input.server.imap).toEqual({ host: "127.0.0.1", port: 1143, security: "none" });
});

test("Gmail signs in through the browser, with nothing to register", async ({ page }) => {
  await openFirst(page);
  await enterAddress(page, "ada@gmail.com");
  await expect(page.getByRole("button", { name: "Sign in with Google" })).toBeFocused();
  await expect(page.getByText(/client (id|secret)/i)).toHaveCount(0);
  await delay(page, "add_account_oauth", 700);
  await page.getByRole("button", { name: "Sign in with Google" }).click();
  await expect(page.getByRole("heading", { name: "Finish signing in in your browser" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "ada@gmail.com was added" })).toBeVisible();
  expect((await calls(page, "add_account_oauth"))[0].args).toMatchObject({ provider: "gmail", email: "ada@gmail.com" });
});

test("Google sign-in starts from the first step, without an address", async ({ page }) => {
  await openFirst(page);
  const google = page.getByRole("button", { name: "Sign in with Google" });
  await failNext(page, "add_account_oauth", "The sign-in was cancelled in the browser.");
  await google.click();
  await expect(page.getByRole("alert")).toContainText("The sign-in was cancelled in the browser.");
  await google.click();
  await expect(page.getByRole("heading", { name: "ada.berg@gmail.com was added" })).toBeVisible();
  expect((await calls(page, "add_account_oauth")).map((c) => c.args.email)).toEqual(["", ""]);
});

test("waiting for Google without an address leads back to the first step", async ({ page }) => {
  const dialog = await openDialog(page);
  await delay(page, "add_account_oauth", 1200);
  await dialog.getByRole("button", { name: "Sign in with Google" }).click();
  await expect(dialog.getByText("Sign in on Google's page, then come back here.")).toBeVisible();
  await dialog.getByRole("button", { name: "Stop waiting" }).click();
  await expect(dialog.getByLabel("Email address")).toBeFocused();
  // Finishing in the browser anyway still adds the account.
  await expect(page.getByText("ada.berg@gmail.com was added")).toBeVisible();
});

test("Outlook and iCloud are not offered, and their addresses are turned down", async ({ page }) => {
  await openFirst(page);
  await expect(page.getByRole("button", { name: "Gmail", exact: true })).toBeVisible();
  for (const [name, address] of [["Outlook", "ada@outlook.com"], ["iCloud", "ada@icloud.com"]]) {
    await expect(page.getByRole("button", { name })).toHaveCount(0);
    await enterAddress(page, address);
    await expect(page.getByText(`${name} accounts are not supported yet.`)).toBeVisible();
    await expect(page.getByLabel("Email address")).toHaveValue(address);
  }
});

test("a build without Google sign-in offers the app password", async ({ page }) => {
  await page.goto("/?demo=empty,no-oauth");
  await enterAddress(page, "ada@gmail.com");
  await expect(page.getByLabel("App password")).toBeVisible();
  await expect(page.getByRole("button", { name: "Sign in with Google" })).toHaveCount(0);
});

test("the browser wait can be left, and failures can be retried", async ({ page }) => {
  const dialog = await openDialog(page);
  await enterAddress(page, "second@gmail.com");
  await failNext(page, "add_account_oauth", "The sign-in was cancelled in the browser.");
  await dialog.getByRole("button", { name: "Sign in with Google" }).click();
  await expect(dialog.getByRole("alert")).toContainText("The sign-in was cancelled in the browser.");

  await delay(page, "add_account_oauth", 1200);
  await dialog.getByRole("button", { name: "Try again" }).click();
  await dialog.getByRole("button", { name: "Stop waiting" }).click();
  await expect(dialog.getByRole("button", { name: "Sign in with Google" })).toBeFocused();
  await dialog.getByRole("button", { name: "Use an app password" }).click();
  await expect(dialog.getByLabel("App password")).toBeVisible();

  // Finishing in the browser anyway still adds the account, and says so.
  await expect(page.getByText("second@gmail.com was added")).toBeVisible();
  await expect(dialog.getByLabel("App password")).toBeVisible();
});

test("a connected app fills in the form, the user confirms", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
  await request(page, { what: "addAccount", email: "team@fastmail.com", displayName: "The Team" });
  const dialog = page.getByRole("dialog", { name: "Add account" });
  await expect(dialog.getByText("A connected app asked to add this account.")).toBeVisible();
  await expect(dialog.getByLabel("Email address")).toHaveValue("team@fastmail.com");
  await expect(dialog.getByLabel("Your name")).toHaveValue("The Team");
  expect(await calls(page, "detect_settings")).toHaveLength(0);

  // Closing forgets the request.
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await openDialog(page);
  await expect(dialog.getByLabel("Email address")).toHaveValue("");

  // An empty form takes the next one at once.
  await request(page, { what: "addAccount", email: "team@fastmail.com", displayName: "The Team" });
  await expect(dialog.getByLabel("Email address")).toHaveValue("team@fastmail.com");
  await dialog.getByRole("button", { name: "Continue" }).click();
  await dialog.getByLabel("App password").fill("pw");
  await dialog.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(dialog.getByRole("heading", { name: "team@fastmail.com was added" })).toBeVisible();
});

test("a request does not wipe what is being typed", async ({ page }) => {
  await openFirst(page);
  await page.getByLabel("Email address").fill("ada@exam");
  await request(page, { what: "addAccount", email: "other@fastmail.com", displayName: "" });
  const offer = page.getByText("A connected app asked to add other@fastmail.com.");
  await expect(offer).toBeVisible();
  await expect(page.getByLabel("Email address")).toHaveValue("ada@exam");
  await expect(page.getByLabel("Email address")).toBeFocused();

  await enterAddress(page, "ada@example.org");
  await page.getByLabel("Password").fill("half-typed");
  // The offer is still there after the first account is in.
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "ada@example.org was added" })).toBeVisible();
  await page.getByRole("button", { name: "Use this address" }).click();
  await expect(page.getByLabel("Email address")).toHaveValue("other@fastmail.com");
});

test("a provider tile fills in the domain", async ({ page }) => {
  await openFirst(page);
  const tile = (name: string) => page.getByRole("button", { name, exact: true });
  await tile("Yahoo").click();
  await page.keyboard.type("ada");
  await expect(page.getByLabel("Email address")).toHaveValue("ada@yahoo.com");
  await expect(tile("Yahoo")).toHaveAttribute("aria-pressed", "true");
  await tile("Fastmail").click();
  await expect(page.getByLabel("Email address")).toHaveValue("ada@fastmail.com");
  await tile("Other").click();
  await page.keyboard.type("@example.org");
  await expect(page.getByLabel("Email address")).toHaveValue("ada@example.org");
  await expect(tile("Other")).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByLabel("Password")).toBeVisible();
});
