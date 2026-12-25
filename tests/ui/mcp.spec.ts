import { expect, test, type Page } from "@playwright/test";

type Ask = Parameters<typeof window.__opentelexDemo.askToConnect>[0];
const ask = (page: Page, request: Ask = {}) => page.evaluate((r) => window.__opentelexDemo.askToConnect(r), request);
const answers = (page: Page) =>
  page.evaluate(() => window.__opentelexDemo.calls.filter((c) => c.name === "answer_mcp_request").map((c) => c.args as any));

const connect = (page: Page) => page.getByRole("dialog", { name: "An app wants to read your mail" });
const allow = (page: Page) => connect(page).getByRole("button", { name: "Allow", exact: true });
const refuse = (page: Page) => connect(page).getByRole("button", { name: "Don't allow" });
/** With a paused clock. The demo answers through timers, and how many it needs depends on what was still loading. */
const appears = (page: Page) =>
  expect(async () => {
    await page.clock.runFor(50);
    await expect(connect(page)).toBeVisible({ timeout: 1000 });
  }).toPass();
const NOTHING = { allowChanges: false, allowSend: false, allowManage: false };

test.beforeEach(async ({ page }) => {
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
});

test("allowing an app, with permissions the user picks", async ({ page }) => {
  const id = await ask(page, { name: "Claude Code", code: "0391", allowChanges: true, allowSend: true });
  const dialog = connect(page);
  await expect(dialog).toContainText("It calls itself");
  await expect(dialog).toContainText("Claude Code");
  await expect(dialog).toContainText("This computer");
  await expect(dialog).toContainText("0391");
  await expect(dialog).toContainText("Always included");
  await expect(dialog.locator(".mcp-warning")).toHaveCount(0);

  // Everything starts off, whatever the app asked for.
  await expect(dialog.getByRole("switch")).toHaveCount(3);
  for (const one of await dialog.getByRole("switch").all()) await expect(one).not.toBeChecked();
  await expect(dialog.getByText("It asked for this.")).toHaveCount(2);

  await expect(allow(page)).toBeEnabled();
  await dialog.getByRole("switch", { name: "Make changes" }).click();
  await dialog.getByRole("switch", { name: "Send mail" }).click();
  const confirm = page.getByRole("dialog", { name: "to send mail?" });
  await expect(confirm).toContainText("Each message waits 30 seconds in the outbox");
  await page.keyboard.press("Escape");
  await expect(dialog.getByRole("switch", { name: "Send mail" })).not.toBeChecked();
  await expect(dialog.getByRole("switch", { name: "Make changes" })).toBeChecked();

  await expect(allow(page)).toBeEnabled();
  await dialog.getByRole("switch", { name: "Send mail" }).click();
  await confirm.getByRole("button", { name: "Allow sending" }).click();
  // A double click on the confirmation must not reach the button behind it.
  await expect(allow(page)).toBeDisabled();
  await expect(dialog.getByRole("switch", { name: "Send mail" })).toBeChecked();
  expect(await answers(page)).toEqual([]);
  await allow(page).click();
  await expect(dialog).toHaveCount(0);
  expect(await answers(page)).toEqual([{ id, permissions: { allowChanges: true, allowSend: true, allowManage: false } }]);

  await page.getByRole("button", { name: "Show", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Settings" }).getByRole("button", { name: /Claude Code.*Read, change, send/ })).toBeVisible();
  await expect(page.getByText("has ended")).toHaveCount(0);
});

test("refusing, by button and with Escape", async ({ page }) => {
  const first = await ask(page);
  await refuse(page).click();
  await expect(connect(page)).toHaveCount(0);
  const second = await ask(page);
  await expect(allow(page)).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(connect(page)).toHaveCount(0);
  expect(await answers(page)).toEqual([{ id: first, permissions: null }, { id: second, permissions: null }]);
  await expect(page.getByText("has ended")).toHaveCount(0);
});

test("stray keys and early clicks do not allow", async ({ page }) => {
  await page.clock.install();
  await page.clock.pauseAt(Date.now() + 5000);
  await ask(page);
  await appears(page);
  // No control has the focus.
  expect(await page.evaluate(() => document.activeElement?.tagName)).toBe("H2");
  for (const key of ["Enter", "Space", "Escape"]) await page.keyboard.press(key);

  await expect(allow(page)).toBeDisabled();
  await allow(page).click({ force: true });
  await connect(page).getByRole("switch", { name: "Make changes" }).click();
  await page.clock.runFor(800);
  await expect(allow(page)).toBeDisabled();
  await page.clock.runFor(200);
  await expect(allow(page)).toBeEnabled();
  await expect(connect(page).getByRole("switch", { name: "Make changes" })).not.toBeChecked();
  for (const key of ["Enter", "Space"]) await page.keyboard.press(key);

  // The click that brings the window forward starts the second again.
  await page.evaluate(() => void window.dispatchEvent(new Event("focus")));
  await expect(allow(page)).toBeDisabled();
  await page.clock.runFor(1000);
  await expect(allow(page)).toBeEnabled();

  // Outside the dialog.
  await page.mouse.click(20, 400);
  await page.clock.runFor(100);
  await expect(connect(page)).toBeVisible();
  expect(await answers(page)).toEqual([]);

  // On purpose, from the keyboard.
  await refuse(page).focus();
  await page.keyboard.press("Tab");
  await expect(allow(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await page.clock.runFor(100);
  await expect(connect(page)).toHaveCount(0);
  expect((await answers(page)).map((a: any) => a.permissions)).toEqual([NOTHING]);
});

test("a hostile name and address", async ({ page }) => {
  const zalgo = `Z${"\u0335\u0321\u0322".repeat(20)}`;
  await ask(page, { name: `<img src=x onerror="window.pwned=1">\u202Eevil\u0000\n`, returnsTo: "accounts.example.com.sign-in.attacker.example" });
  const name = connect(page).locator(".mcp-name");
  await expect(name).toHaveText(`<img src=x onerror="window.pwned=1">[U+202E]evil[U+0000]…`);
  await expect(connect(page).locator("img")).toHaveCount(0);
  await expect(connect(page).locator(".mcp-warning")).toContainText("Access goes to accounts.example.com.sign-in.attacker.example, not to an app on this computer.");
  await refuse(page).click();

  await ask(page, { name: "Wide ".repeat(2000) });
  await expect(name).toHaveText(/…$/);
  expect((await name.innerText()).length).toBeLessThanOrEqual(61);
  await refuse(page).click();

  await ask(page, { name: zalgo });
  await expect(name).toContainText("[U+0322]");
  await refuse(page).click();
  await ask(page, { name: "\u200B\u3164\u2066" });
  await expect(name).toHaveText("[U+200B][U+3164][U+2066]");
  await refuse(page).click();
  await ask(page, { name: "   " });
  await expect(name).toHaveText("No name given");
  await refuse(page).click();
  await ask(page, { name: "W".repeat(400), returnsTo: `${"a".repeat(60)}.`.repeat(4) + "example" });
  await expect(name).toHaveText(/^W+…$/);
  const box = (await connect(page).boundingBox())!;
  for (const part of await connect(page).locator(".mcp-name, .mcp-who dd, .mcp-warning, .mcp-foot").all()) {
    const inner = (await part.boundingBox())!;
    expect(inner.x + inner.width).toBeLessThanOrEqual(box.x + box.width);
  }
  expect(await page.evaluate(() => (window as any).pwned)).toBeUndefined();
});

test("a request that expires or vanishes closes by itself", async ({ page }) => {
  await ask(page, { name: "Slow app", seconds: 4 });
  await expect(connect(page)).toContainText(/Ends in 0:0\d/);
  await expect(connect(page)).toHaveCount(0);
  await expect(page.getByText("The request from “Slow app” has ended.")).toBeVisible();

  const id = await ask(page, { name: "Gone app" });
  await expect(connect(page)).toBeVisible();
  await page.evaluate((r) => window.__opentelexDemo.dropRequest(r), id);
  await expect(connect(page)).toHaveCount(0);
  await expect(page.getByText("The request from “Gone app” has ended.")).toBeVisible();
  expect(await answers(page)).toEqual([]);
});

test("a request that expires while the core is out of touch", async ({ page }) => {
  await page.clock.install();
  await page.clock.pauseAt(Date.now() + 5000);
  await ask(page, { name: "Slow app", seconds: 30 });
  await appears(page);
  // The core never reports it.
  await page.evaluate(() => void window.__opentelexDemo.delay("mcp_requests", 1e9));
  await page.clock.runFor(31_000);
  await expect(connect(page)).toHaveCount(0);
});

test("several requests come one after another", async ({ page }) => {
  await ask(page, { name: "First app", code: "1111", seconds: 300 });
  await expect(connect(page)).toContainText("First app");
  await expect(allow(page)).toBeEnabled();
  await connect(page).getByRole("switch", { name: "Make changes" }).click();
  // It would come first by time left, but does not push the open one aside.
  await ask(page, { name: "Second app", code: "2222", seconds: 200 });
  await expect(connect(page)).toContainText("1 more waiting");
  await expect(connect(page)).toContainText("1111");
  await expect(connect(page).getByRole("switch", { name: "Make changes" })).toBeChecked();
  await allow(page).click();

  await expect(connect(page)).toContainText("2222");
  await expect(connect(page).getByRole("switch", { name: "Make changes" })).not.toBeChecked();
  await expect(allow(page)).toBeDisabled();
  await allow(page).click();
  await expect(connect(page)).toHaveCount(0);
  expect((await answers(page)).map((a: any) => a.permissions)).toEqual([{ ...NOTHING, allowChanges: true }, NOTHING]);
});

test("a failed answer is shown and can be repeated", async ({ page }) => {
  await ask(page);
  await page.evaluate(() => window.__opentelexDemo.failNext("answer_mcp_request", "The database is busy."));
  await allow(page).click();
  await expect(connect(page).getByRole("alert")).toHaveText("The database is busy.");
  await allow(page).click();
  await expect(connect(page)).toHaveCount(0);
  await expect(page.getByText("Connected “Claude Code”.")).toBeVisible();
});

test("an open editor keeps its text and gets the focus back", async ({ page }) => {
  await page.keyboard.press("c");
  const editor = page.getByRole("dialog").or(page.locator(".compose")).first();
  await expect(editor).toBeVisible();
  const subject = page.getByRole("textbox", { name: "Subject" });
  const body = page.locator("textarea").first();
  await subject.fill("Half a subject");
  await body.click();
  await page.keyboard.type("One two");
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowLeft");

  await ask(page);
  await expect(connect(page)).toBeVisible();
  await page.keyboard.type("lost\n");
  await expect(allow(page)).toBeEnabled();
  await page.keyboard.press("Enter");
  await expect(connect(page)).toBeVisible();
  await refuse(page).click();
  await expect(connect(page)).toHaveCount(0);
  await expect(body).toBeFocused();
  await page.keyboard.type("and ");
  await expect(body).toHaveValue(/One and two/);
  await expect(body).not.toHaveValue(/lost/);
  await expect(subject).toHaveValue("Half a subject");
});

test("it stays over whatever opens later, and shortcuts are quiet", async ({ page }) => {
  await page.getByRole("option").first().click();
  await ask(page);
  await expect(connect(page)).toBeVisible();
  await page.keyboard.press("e");
  await page.keyboard.press("c");
  await page.keyboard.press("Meta+k");
  await page.evaluate(() => window.__opentelexDemo.emit("ui:open", { what: "settings", tab: "general" }));
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(page.locator(".settings")).toBeVisible();
  // Not reachable while the question is open.
  expect(await page.evaluate(() => !!document.activeElement?.closest(".mcp-dialog"))).toBe(true);
  const hit = await page.evaluate(() => {
    const box = document.querySelector(".settings-side")!.getBoundingClientRect();
    return !!document.elementFromPoint(box.x + 20, box.y + 20)?.closest(".settings");
  });
  expect(hit).toBe(false);
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press("Tab");
    expect(await page.evaluate(() => !!document.activeElement?.closest(".mcp-dialog"))).toBe(true);
  }

  await refuse(page).click();
  await expect(connect(page)).toHaveCount(0);
  await expect(settings).toBeVisible();
  expect(await page.evaluate(() => !!document.activeElement?.closest(".settings"))).toBe(true);
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
  const archived = await page.evaluate(() => window.__opentelexDemo.calls.filter((c) => (c.args as any).action?.kind === "archive"));
  expect(archived).toEqual([]);
  await expect(page.locator("textarea")).toHaveCount(0);
});

test("asked during first setup, before there is an account", async ({ page }) => {
  await page.goto("/?demo=empty");
  await expect(page.locator(".first-run")).toBeVisible();
  await ask(page);
  await expect(connect(page)).toBeVisible();
});