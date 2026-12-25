import { expect, test, type Page } from "@playwright/test";
import type { DemoHooks } from "../../src/lib/demo";
import type { UiOpen } from "../../src/lib/types";
import { pageErrors } from "./errors";

declare global {
  interface Window { __opentelexDemo: DemoHooks }
}

const rows = (page: Page) => page.getByRole("listbox", { name: "Conversations" }).getByRole("option");
const row = (page: Page, text: string) => rows(page).filter({ hasText: text });
const calls = (page: Page, name: string) =>
  page.evaluate((n) => window.__opentelexDemo.calls.filter((c) => c.name === n).map((c) => c.args as Record<string, unknown>), name);
const scroller = (page: Page) => page.locator(".threads-scroll");
const undo = (page: Page) => page.getByRole("button", { name: "Undo" });
const search = (page: Page) => page.getByRole("combobox", { name: "Search mail" });
const nav = (page: Page) => page.getByRole("navigation", { name: "Mailboxes" });
const HOME = "Homepage concept, round two";
const AGENDA = "Agenda for the January board meeting";
const PAPER = "Paper samples are ready";

test.beforeEach(async ({ page }) => {
  const errors: string[] = [];
  pageErrors(page, errors);
  await page.goto("/");
  await expect(rows(page).first()).toBeVisible();
  // Attached here so every test also proves the page did not throw.
  (page as Page & { errors?: string[] }).errors = errors;
});
test.afterEach(({ page }) => {
  expect((page as Page & { errors?: string[] }).errors).toEqual([]);
});

test("opens a thread and loads older mail on scroll", async ({ page }) => {
  await row(page, HOME).click();
  await expect(row(page, HOME)).toHaveAttribute("aria-selected", "true");
  await expect(page.locator(".pane-main")).toContainText("We showed both to the board");

  await expect.poll(async () => {
    await scroller(page).evaluate((el) => el.scrollTo(0, el.scrollHeight));
    return (await calls(page, "list_threads")).some((c) => (c.query as { cursor: string | null }).cursor);
  }).toBe(true);
  // The page that was asked for arrives a moment later, so keep going to the end.
  await expect.poll(async () => {
    await scroller(page).evaluate((el) => el.scrollTo(0, el.scrollHeight));
    return row(page, "Wall measurements").count();
  }).toBe(1);
  // Virtualised: far fewer rows in the page than in the list.
  expect(await rows(page).count()).toBeLessThan(40);
});

test("a failed page of older mail offers a retry instead of looping", async ({ page }) => {
  await page.evaluate(() => window.__opentelexDemo.failNext("list_threads", "The mail store is busy."));
  await expect.poll(async () => {
    await scroller(page).evaluate((el) => el.scrollTo(0, el.scrollHeight));
    return page.getByText("The mail store is busy.").count();
  }).toBeGreaterThan(0);
  const before = (await calls(page, "list_threads")).length;
  await page.waitForTimeout(300);
  expect((await calls(page, "list_threads")).length).toBe(before);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByText("The mail store is busy.")).toBeHidden();
  // The retried page arrives a moment later, so keep going to the end.
  await expect.poll(async () => {
    await scroller(page).evaluate((el) => el.scrollTo(0, el.scrollHeight));
    return row(page, "Wall measurements").count();
  }).toBe(1);
});

test("keyboard: move, archive, undo", async ({ page }) => {
  await page.keyboard.press("j");
  await expect(row(page, HOME)).toHaveAttribute("data-open", "true");
  await page.keyboard.press("j");
  await expect(row(page, AGENDA)).toHaveAttribute("data-open", "true");

  await page.keyboard.press("e");
  await expect(row(page, AGENDA)).toHaveCount(0);
  await expect(row(page, PAPER)).toHaveAttribute("data-open", "true");
  await undo(page).click();
  await expect(row(page, AGENDA)).toHaveAttribute("data-open", "true");
  const actions = await calls(page, "thread_action");
  expect(actions.map((a) => (a.action as { kind: string }).kind).filter((k) => k !== "read")).toEqual(["archive", "restore"]);

  await page.keyboard.press("#");
  await expect(row(page, AGENDA)).toHaveCount(0);
  await page.keyboard.press("Meta+z");
  await expect(row(page, AGENDA)).toBeVisible();
});

test("undo puts mail back where it came from, not always in the inbox", async ({ page }) => {
  await nav(page).getByRole("button", { name: "Archive" }).click();
  await expect(page.getByRole("heading", { name: "Archive" })).toBeVisible();
  const subject = await rows(page).first().locator(".row-subject").innerText();
  await rows(page).first().click();
  await page.keyboard.press("#");
  await expect(row(page, subject)).toHaveCount(0);
  await undo(page).click();
  await expect(row(page, subject)).toBeVisible();
  const last = (await calls(page, "thread_action")).at(-1)!;
  expect(last.action).toEqual({ kind: "restore" });
});

test("keyboard: star, unread, and holding j opens only where it stops", async ({ page }) => {
  await row(page, PAPER).click();
  await expect(row(page, PAPER)).not.toHaveAttribute("data-unread");
  await page.keyboard.press("s");
  await expect(row(page, PAPER).getByRole("button", { name: "Remove star" })).toBeVisible();
  await page.keyboard.press("u");
  await expect(row(page, PAPER)).toHaveAttribute("data-unread", "true");

  // In one go, as a held key would: real presses can be slow on a busy machine.
  await page.evaluate(() => {
    for (let i = 0; i < 6; i++) document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "j", bubbles: true, cancelable: true }));
  });
  await expect(row(page, "Specimen book")).toHaveAttribute("data-open", "true");
  const opened = new Set((await calls(page, "get_thread")).map((c) => c.id));
  expect(opened.size).toBe(2);
  // Skipped over, so still unread.
  await expect(row(page, "Christmas at the cabin")).toHaveAttribute("data-unread", "true");
});

test("shortcuts stay quiet while typing", async ({ page }) => {
  await row(page, HOME).click();
  await page.keyboard.press("/");
  await expect(search(page)).toBeFocused();
  await page.keyboard.type("e#sc");
  await expect(search(page)).toHaveValue("e#sc");
  const kinds = (await calls(page, "thread_action")).map((a) => (a.action as { kind: string }).kind);
  expect(kinds.filter((k) => k !== "read")).toEqual([]);
});

test("a rejected action rolls back and says why", async ({ page }) => {
  // The page itself records when the row leaves and returns, so a slow machine cannot miss it.
  await page.evaluate((subject) => {
    window.__opentelexDemo.failNext("thread_action", "The server refused to move this message.");
    window.__opentelexDemo.delay("thread_action", 300);
    const shown = () => !!document.querySelector(".threads-body")?.textContent?.includes(subject);
    const log = [shown()];
    new MutationObserver(() => shown() !== log[log.length - 1] && log.push(shown())).observe(document.body, { childList: true, subtree: true });
    (window as unknown as { rowLog: boolean[] }).rowLog = log;
  }, PAPER);
  // The buttons show under the pointer. When WebKit loses track of it, only moving it again helps.
  await expect(async () => {
    await page.mouse.move(5, 5);
    await row(page, PAPER).hover();
    await row(page, PAPER).getByRole("button", { name: "Archive" }).click({ timeout: 3000 });
  }).toPass();
  await expect(page.getByRole("alert")).toContainText("The server refused to move this message.");
  await expect(row(page, PAPER)).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { rowLog: boolean[] }).rowLog)).toEqual([true, false, true]);
  await expect(undo(page)).toHaveCount(0);
});

test("selects with cmd and shift, then acts on all of them", async ({ page }) => {
  await row(page, HOME).click();
  await row(page, PAPER).click({ modifiers: ["Meta"] });
  await expect(page.getByRole("toolbar", { name: "Selected conversations" })).toContainText("2 selected");
  await row(page, "Issue 214").click({ modifiers: ["Shift"] });
  await expect(page.getByRole("toolbar", { name: "Selected conversations" })).toContainText("4 selected");
  await page.getByRole("toolbar", { name: "Selected conversations" }).getByRole("button", { name: "Archive" }).click();
  await expect(page.getByText("4 conversations archived")).toBeVisible();
  await expect(row(page, PAPER)).toHaveCount(0);
  await expect(row(page, AGENDA)).toBeVisible();
  const last = (await calls(page, "thread_action")).findLast((a) => (a.action as { kind: string }).kind === "archive")!;
  expect(last.ids).toHaveLength(4);
  await undo(page).click();
  await expect(row(page, PAPER)).toBeVisible();
  await expect(row(page, HOME)).toBeVisible();
});

test("moves mail to a folder from the context menu", async ({ page }) => {
  await row(page, PAPER).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Move to folder" }).click();
  await page.getByRole("menuitem", { name: "Norrsken" }).click();
  await expect(page.getByText("Moved to Norrsken")).toBeVisible();
  await page.getByRole("button", { name: "Folders of mara@lindqvist.studio" }).click();
  await nav(page).getByRole("button", { name: "Norrsken" }).click();
  await expect(row(page, PAPER)).toBeVisible();
});

test("the sent folder is called Sent, whatever the provider calls it", async ({ page }) => {
  await page.getByRole("button", { name: "Folders of mara.lindqvist@gmail.com" }).click();
  const folders = page.getByRole("group", { name: "Folders of mara.lindqvist@gmail.com" });
  await expect(folders.getByRole("button", { name: "Sent Mail" })).toHaveCount(0);
  await folders.getByRole("button", { name: "Sent", exact: true }).click();
  await expect(page.getByRole("region", { name: "Sent", exact: true })).toBeVisible();
});

test("snoozes and shows it under Snoozed", async ({ page }) => {
  await row(page, PAPER).hover();
  await row(page, PAPER).getByRole("button", { name: "Snooze" }).click();
  await expect(page.getByLabel("Custom date and time")).toBeVisible();
  await page.getByRole("menuitem", { name: /Next week/ }).click();
  await expect(row(page, PAPER)).toHaveCount(0);
  await expect(page.getByText(/Snoozed until Mon/)).toBeVisible();
  await nav(page).getByRole("button", { name: "Snoozed" }).click();
  await expect(row(page, PAPER)).toBeVisible();
});

test("search: operators, suggestions, and back to the same list", async ({ page }) => {
  await nav(page).getByRole("button", { name: "mara@lindqvist.studio", exact: true }).or(nav(page).getByTitle("mara@lindqvist.studio")).first().click();
  await page.getByRole("tab", { name: "Important" }).click();
  await expect(row(page, HOME)).toBeVisible();

  await search(page).click();
  await page.keyboard.type("from:jon");
  const jonas = page.getByRole("option", { name: /Jonas Ek/ }).first();
  await expect(jonas).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(search(page)).toHaveValue("from:jonas.ek@norrsken-energy.se ");
  await page.keyboard.type("is:unread");
  await expect(rows(page)).toHaveCount(1);
  await expect(row(page, HOME)).toBeVisible();
  const last = (await calls(page, "list_threads")).at(-1)!.query;
  expect(last).toMatchObject({ view: "all", accountId: 1, search: "from:jonas.ek@norrsken-energy.se is:unread" });

  await page.getByRole("button", { name: "Clear search" }).click();
  await expect(page.getByRole("tab", { name: "Important" })).toHaveAttribute("aria-selected", "true");

  await search(page).fill("zebra crossing");
  await expect(page.getByText("No results")).toBeVisible();
});

test("category tabs filter, and are gone when nothing is categorised", async ({ page }) => {
  await page.getByRole("tab", { name: "Promotions" }).click();
  await expect(row(page, "Winter sale starts now")).toBeVisible();
  await expect(row(page, HOME)).toHaveCount(0);
  await nav(page).getByRole("button", { name: "Starred" }).click();
  await expect(page.getByRole("tab")).toHaveCount(0);

  await page.goto("/?demo=plain");
  await expect(row(page, HOME)).toBeVisible();
  await page.waitForTimeout(300);
  await expect(page.getByRole("tab")).toHaveCount(0);
});

test("unread filter keeps the thread being read", async ({ page }) => {
  await page.getByRole("button", { name: "Show unread only" }).click();
  await expect(row(page, "Lunch on Thursday?")).toHaveCount(0);
  await row(page, AGENDA).click();
  await expect(row(page, AGENDA)).not.toHaveAttribute("data-unread");
  await page.evaluate(() => void window.__opentelexDemo.deliver({ subject: "Fresh mail", text: "Hello" }));
  await expect(row(page, "Fresh mail")).toBeVisible();
  await expect(row(page, AGENDA)).toBeVisible();
  await row(page, PAPER).click();
  await expect(row(page, AGENDA)).toHaveCount(0);
});

test("new mail does not move the list or drop the selection", async ({ page }) => {
  await rows(page).nth(2).click();
  await scroller(page).evaluate((el) => el.scrollTo(0, 1000));
  const target = row(page, "Your night train to Berlin").or(row(page, "Climbing on Sunday")).first();
  await expect(target).toBeVisible();
  const subject = await target.locator(".row-subject").innerText();
  const before = (await row(page, subject).boundingBox())!.y;
  await page.evaluate(() => void window.__opentelexDemo.deliver({ subject: "Fresh mail", text: "Hello" }));
  await expect(nav(page).getByRole("button", { name: /All inboxes/ })).toContainText(/1[01]/);
  await page.waitForTimeout(200);
  expect(Math.abs((await row(page, subject).boundingBox())!.y - before)).toBeLessThanOrEqual(1);
  await scroller(page).evaluate((el) => el.scrollTo(0, 0));
  await expect(row(page, "Fresh mail")).toBeVisible();
  await expect(row(page, PAPER)).toHaveAttribute("data-open", "true");
});

test("a list that fails to load can be retried", async ({ page }) => {
  await page.evaluate(() => window.__opentelexDemo.failNext("list_threads", "The mail store is busy."));
  await nav(page).getByRole("button", { name: "Sent" }).click();
  await expect(page.getByRole("alert")).toContainText("The mail store is busy.");
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(row(page, "Contract for the icon set")).toBeVisible();
});

test("an account with a rejected password can be fixed in place", async ({ page }) => {
  // The sidebar only marks the account. Its own list says what is wrong.
  const mark = nav(page).getByRole("img", { name: "Not getting new mail" });
  const notice = page.locator(".account-notice");
  await expect(mark).toHaveCount(1);
  await expect(nav(page)).not.toContainText("The server no longer accepts this password.");
  await expect(notice).toHaveCount(0);
  await nav(page).getByTitle("mara@lindqvist.studio").click();
  await expect(page.getByRole("heading", { name: "Inbox" })).toBeVisible();
  await expect(notice).toHaveCount(0);
  await nav(page).getByTitle("mara@harborworks.org").click();
  await expect(notice).toContainText("Not getting new mail");
  await expect(notice).toContainText("The server no longer accepts this password.");
  await notice.getByRole("button", { name: "Enter password" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel(/Password for/).fill("wrong");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toContainText("The server rejected this password.");
  await dialog.getByLabel(/Password for/).fill("right");
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(notice).toHaveCount(0);
  await expect(mark).toHaveCount(0);
});

test("a background sync does not close the password dialog", async ({ page }) => {
  await nav(page).getByTitle("mara@harborworks.org").click();
  await page.getByRole("button", { name: "Enter password" }).click();
  const field = page.getByRole("dialog").getByLabel(/Password for/);
  await field.fill("half-typed");
  await page.evaluate(async () => {
    const path = "/src/lib/app.ts";
    const { useApp } = (await import(path)) as typeof import("../../src/lib/app");
    useApp.setState((s) => ({ accounts: s.accounts.map((a) => (a.id === 3 ? { ...a, status: "syncing" as const } : a)) }));
  });
  await expect(page.locator(".account-notice")).toHaveCount(0);
  await expect(field).toHaveValue("half-typed");
});

test("Outbox shows only while something waits in it", async ({ page }) => {
  const outbox = nav(page).getByRole("button", { name: /Outbox/ });
  await expect(outbox).toHaveCount(0);
  const id = await page.evaluate(async () => {
    const path = "/src/lib/api.ts";
    const { call } = (await import(path)) as typeof import("../../src/lib/api");
    const draft = (await call("list_drafts", {})).find((d) => d.to.length)!;
    return (await call("send_draft", { id: draft.id, sendAt: Math.floor(Date.now() / 1000) + 3600 })).id;
  });
  await outbox.click();
  await expect(outbox).toHaveAttribute("aria-current", "page");
  await page.evaluate(async (item) => {
    const path = "/src/lib/api.ts";
    const { call } = (await import(path)) as typeof import("../../src/lib/api");
    await call("cancel_send", { id: item });
  }, id);
  await expect(outbox).toHaveCount(0);
  await expect(rows(page).first()).toBeVisible();
});

test("links that lie about their domain ask first, others are limited to safe schemes", async ({ page }) => {
  const open = (url: string, text?: string) =>
    page.evaluate(async ([u, t]) => {
      const path = "/src/lib/app.ts";
      const { useApp } = (await import(path)) as typeof import("../../src/lib/app");
      useApp.getState().openLink(u!, t);
    }, [url, text]);
  const opened = () => page.evaluate(() => window.__opentelexDemo.opened);

  await open("https://links.example.com/a", "example.com");
  await expect.poll(opened).toEqual(["https://links.example.com/a"]);

  for (const text of ["https://www.harborbank.com/security", "Visit harbor\u200bbank.com now"]) {
    await open("https://harborbank.com.evil.example/x", text);
    await expect(page.getByRole("dialog")).toContainText("harborbank.com.evil.example");
    await expect(page.getByRole("button", { name: "Don't open" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }
  await open("javascript:alert(1)");
  await open("file:///etc/passwd");
  await expect(page.getByRole("alert").first()).toContainText("can't be opened");
  expect(await opened()).toHaveLength(1);

  await open("https://login.evil.example/", "harborbank.com");
  await page.getByRole("button", { name: "Open login.evil.example" }).click();
  await expect.poll(opened).toHaveLength(2);
});

test("pane widths are remembered and fit a small window", async ({ page }) => {
  const width = () => page.locator(".pane-list").evaluate((el) => el.getBoundingClientRect().width);
  const handle = (await page.getByRole("separator", { name: "Resize mail list" }).boundingBox())!;
  await page.mouse.move(handle.x, 300);
  await page.mouse.down();
  await page.mouse.move(handle.x + 60, 300, { steps: 4 });
  await page.mouse.up();
  const wide = await width();
  expect(wide).toBeGreaterThan(430);
  await page.reload();
  await expect(rows(page).first()).toBeVisible();
  expect(await width()).toBe(wide);

  await page.setViewportSize({ width: 900, height: 600 });
  await expect.poll(width).toBeLessThan(wide);
  expect(await page.locator(".pane-main").evaluate((el) => el.getBoundingClientRect().width)).toBeGreaterThanOrEqual(376);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(900);
});

test("cheat sheet opens with ? and closes with Escape", async ({ page }) => {
  await page.keyboard.press("?");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toBeVisible();
  await page.keyboard.press("e");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await calls(page, "thread_action")).toEqual([]);
});

test("follows the system theme, and a chosen theme survives a reload", async ({ page }) => {
  const theme = () => page.locator("html").getAttribute("data-theme");
  expect(await theme()).toBe("light");
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(theme).toBe("dark");
  await page.evaluate(async () => {
    const path = "/src/lib/app.ts";
    const { useApp } = (await import(path)) as typeof import("../../src/lib/app");
    await useApp.getState().saveAppSettings({ ...useApp.getState().appSettings, theme: "light" });
  });
  await page.reload();
  await expect(rows(page).first()).toBeVisible();
  expect(await theme()).toBe("light");
});

test("a thread opened by a connected app stays unread until the user touches it", async ({ page }) => {
  const unread = page.locator(".row[data-unread]").last();
  const id = Number((await unread.getAttribute("id"))!.replace("thread-", ""));
  const reads = async () => (await calls(page, "thread_action")).filter((c) => (c.action as { kind: string }).kind === "read");
  await page.evaluate((threadId) => window.__opentelexDemo.emit("ui:open", { what: "thread", threadId }), id);
  await expect(page.locator(".pane-main .r-msg").first()).toBeVisible();
  await page.waitForTimeout(300);
  expect(await reads()).toEqual([]);
  await page.mouse.wheel(0, 40);
  await expect.poll(reads).toEqual([{ ids: [id], action: { kind: "read" } }]);
});

test("undo puts a thread back in the folder it came from, from any list", async ({ page }) => {
  await row(page, PAPER).click();
  await page.keyboard.press("s");
  await nav(page).getByRole("button", { name: "Starred" }).click();
  await row(page, PAPER).click();
  await page.keyboard.press("#");
  await undo(page).click();
  await expect.poll(async () => (await calls(page, "thread_action")).at(-1)?.action).toEqual({ kind: "restore" });
});

test("shows what a connected app asks for, without closing an open editor", async ({ page }) => {
  const ask = (payload: UiOpen) => page.evaluate((p) => window.__opentelexDemo.emit("ui:open", p), payload);
  const subject = page.getByRole("textbox", { name: "Subject" });
  const id = Number((await row(page, PAPER).getAttribute("id"))!.replace("thread-", ""));

  await page.keyboard.press("c");
  await subject.fill("Half written");
  await ask({ what: "thread", threadId: id });
  await expect(row(page, PAPER)).toHaveAttribute("aria-selected", "true");
  await ask({ what: "view", query: { view: "starred" } });
  await expect(page.getByRole("heading", { name: "Starred" })).toBeVisible();
  await ask({ what: "draft", draftId: 999999 });
  await expect(page.getByText("That draft no longer exists.")).toBeVisible();
  await expect(subject).toHaveValue("Half written");
  await ask({ what: "settings", tab: "mcp" });
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
  await expect(subject).toHaveValue("Half written");
});
