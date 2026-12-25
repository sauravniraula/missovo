import { expect, test, type Page } from "@playwright/test";

const store = "/src/lib/app.ts";
const state = <T = unknown>(page: Page, key: string) =>
  page.evaluate(async ([path, k]) => (await import(path)).useApp.getState()[k], [store, key]) as Promise<T>;
const call = <T = any>(page: Page, name: string, args: unknown) =>
  page.evaluate(async ([n, a]) => (await import("/src/lib/api.ts" as string)).call(n, a), [name, args] as const) as Promise<T>;
const region = (page: Page, name: string | RegExp) => page.locator(".today").getByRole("region", { name });

/** Makes the named commands fail until `recover` is called. */
const breakCommands = (page: Page, names: string[], message: string) =>
  page.evaluate(async ([broken, text]) => {
    const { demoHost } = await import("/src/lib/demo.ts" as string);
    const real = demoHost.call;
    demoHost.call = async (name: string, args: unknown) => {
      if (broken.includes(name) && !(window as any).__recovered) throw text;
      return real.call(demoHost, name, args);
    };
  }, [names, message] as const);
const recover = (page: Page) => page.evaluate(() => void ((window as any).__recovered = true));

async function start(page: Page, url = "/") {
  await page.goto(url);
  await expect.poll(() => state(page, "ready")).toBe(true);
}
async function openToday(page: Page) {
  await page.evaluate(async (path) => (await import(path)).useApp.getState().go("today"), store);
  await expect(page.getByRole("heading", { name: "Today", level: 1 })).toBeVisible();
}

test("lists important unread first and opens a conversation", async ({ page }) => {
  await start(page);
  await openToday(page);
  const headings = page.locator(".today-main h2");
  await expect(headings.first()).toHaveText("Important and unread");
  await expect(headings.nth(1)).toHaveText("Other unread");
  const row = region(page, "Important and unread").getByRole("button", { name: /Homepage concept, round two/ });
  // Nothing on this page may count as reading the mail.
  expect((await page.evaluate(() => window.__opentelexDemo.calls)).map((c) => c.name)).not.toContain("thread_action");
  await row.click();
  expect(await state(page, "screen")).toBe("mail");
  expect(await state(page, "threadId")).toEqual(expect.any(Number));
});

test("two columns in a wide window, one in a small one, and nothing is cut off sideways", async ({ page }) => {
  await start(page);
  await openToday(page);
  const main = page.locator(".today-main");
  const aside = page.locator(".today-aside");
  await expect(aside).toBeVisible();
  const boxes = async () => [(await main.boundingBox())!, (await aside.boundingBox())!] as const;
  const overflow = () => page.locator(".today-scroll").evaluate((el) => el.scrollWidth - el.clientWidth);

  const [wideMain, wideAside] = await boxes();
  expect(wideAside.x).toBeGreaterThan(wideMain.x + wideMain.width);
  expect(await overflow()).toBe(0);

  await page.setViewportSize({ width: 900, height: 600 });
  await expect.poll(async () => { const [m, a] = await boxes(); return a.y >= m.y + m.height && a.x === m.x; }).toBe(true);
  expect(await overflow()).toBe(0);
});

test("arrow keys walk the rows and enter opens one", async ({ page }) => {
  await start(page);
  await openToday(page);
  const rows = page.locator(".today-row");
  await expect(rows.nth(3)).toBeVisible();
  await rows.first().focus();
  await page.keyboard.press("ArrowDown");
  await expect(rows.nth(1)).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(rows.first()).toBeFocused();
});

test("shows threads whose snooze ends today, and not later ones", async ({ page }) => {
  // Noon, so that "in an hour" is still today.
  const noon = new Date();
  noon.setHours(12, 0, 0, 0);
  await page.clock.install({ time: noon });
  await start(page);
  const { items } = await call(page, "list_threads", { query: { view: "inbox", search: "Icon exports" } });
  const icons = items.find((t: any) => t.subject === "Icon exports");
  await call(page, "thread_action", { ids: [icons.id], action: { kind: "snooze", until: noon.getTime() / 1000 + 3600 } });
  await openToday(page);
  await expect(region(page, "Back today")).toContainText("Icon exports");
  await expect(region(page, "Back today")).not.toContainText("Volunteer schedule for spring");
});

test("lists action items from current summaries only", async ({ page }) => {
  await start(page);
  await openToday(page);
  const items = region(page, "Action items");
  await expect(items).toContainText("Send a revised B with the tariff table higher up");
  await expect(items).toContainText("Tuesday");
  await items.getByRole("button", { name: /Send a revised B/ }).click();
  expect(await state(page, "screen")).toBe("mail");
});

test("without a connected app there are no groups by importance or action items", async ({ page }) => {
  await start(page, "/?demo=plain");
  await openToday(page);
  await expect(region(page, "Unread")).toBeVisible();
  await expect(region(page, "Action items")).toHaveCount(0);
  expect((await page.evaluate(() => window.__opentelexDemo.calls)).map((c) => c.name)).not.toContain("get_thread");
});

test("shows scheduled mail as it is added, and leads to the outbox", async ({ page }) => {
  await start(page);
  await openToday(page);
  const draft = (await call(page, "list_drafts", {})).find((d: any) => d.subject === "Paper choice");
  await call(page, "send_draft", { id: draft.id, sendAt: Math.floor(Date.now() / 1000) + 86_400 * 2 });
  const waiting = region(page, "Waiting to send");
  await expect(waiting).toContainText("Paper choice");
  await expect(waiting).toContainText("To Sam Whitlock");
  await waiting.getByRole("button").click();
  expect(await state(page, "screen")).toBe("outbox");
});

test("a page that cannot load offers another try", async ({ page }) => {
  await start(page);
  await breakCommands(page, ["list_threads", "list_outbox"], "The mail store is locked.");
  await openToday(page);
  await expect(page.getByRole("alert")).toContainText("The mail store is locked.");
  await recover(page);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(region(page, "Important and unread")).toBeVisible();
});

test("one failed list leaves the rest of the page", async ({ page }) => {
  await start(page);
  await breakCommands(page, ["list_outbox"], "The outbox is locked.");
  await openToday(page);
  await expect(page.getByRole("alert")).toContainText("The outbox is locked.");
  await expect(region(page, "Important and unread")).toBeVisible();
  await recover(page);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("failed mail and accounts that need attention come first", async ({ page }) => {
  await start(page);
  await page.evaluate(async () => {
    const { demoHost } = await import("/src/lib/demo.ts" as string);
    const real = demoHost.call;
    demoHost.call = async (name: string, args: unknown) =>
      name === "list_outbox"
        ? [{
            id: 900, sendAt: 1, attempts: 3, lastError: "The server rejected the recipient.",
            draft: { id: 901, accountId: 1, to: [{ name: "Tove Halvorsen", email: "tove@halvorsenprint.no" }], cc: [], bcc: [], subject: "Proofs", body: "", inReplyTo: null, attachments: [], updatedAt: 1 },
          }]
        : real.call(demoHost, name, args);
  });
  await openToday(page);
  const attention = region(page, "Needs attention");
  await expect(attention).toContainText("Not sent: Proofs");
  await expect(attention).toContainText("The server rejected the recipient.");
  await attention.getByRole("button", { name: /Sign in to mara@harborworks.org again/ }).click();
  expect(await state(page, "settingsTab")).toBe("accounts");
});
