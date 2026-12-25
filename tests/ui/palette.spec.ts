import { expect, test, type Page } from "@playwright/test";

// The store is imported from the dev server, so these tests do not depend on
// the sidebar, the list or the keyboard map.
const store = "/src/lib/app.ts";
const setState = (page: Page, patch: Record<string, unknown>) =>
  page.evaluate(async ([path, next]) => (await import(path as string)).useApp.setState(next), [store, patch] as const);
const state = <T = unknown>(page: Page, key: string) =>
  page.evaluate(async ([path, k]) => (await import(path)).useApp.getState()[k], [store, key]) as Promise<T>;
const calls = (page: Page, name: string) =>
  page.evaluate((n) => window.__opentelexDemo.calls.filter((c) => c.name === n).map((c) => c.args as any), name);
const firstThread = (page: Page) =>
  page.evaluate(async () => {
    const { call } = await import("/src/lib/api.ts" as string);
    return (await call("list_threads", { query: { view: "inbox", limit: 1 } })).items[0] as { id: number; starred: boolean; unread: boolean };
  });

const field = (page: Page) => page.getByRole("combobox", { name: "Search commands and mail" });
const selected = (page: Page) => page.locator(".palette").getByRole("option", { selected: true });

async function open(page: Page) {
  await setState(page, { paletteOpen: true });
  await expect(field(page)).toBeFocused();
}

test.beforeEach(async ({ page }) => {
  await page.goto("/");
  await expect.poll(() => state(page, "ready")).toBe(true);
});

test("arrow keys move, enter runs, and the aria wiring follows", async ({ page }) => {
  await open(page);
  await expect(field(page)).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(`#${await field(page).getAttribute("aria-controls")}`)).toHaveRole("listbox");
  await expect(selected(page)).toHaveCount(1);
  await expect(selected(page)).toContainText("New message");

  await page.keyboard.press("ArrowUp"); // wraps to the end
  await expect(selected(page)).toContainText("Theme");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(selected(page)).toContainText("Go to Today");
  expect(await field(page).getAttribute("aria-activedescendant")).toBe(await selected(page).getAttribute("id"));

  await page.keyboard.press("Tab");
  await expect(field(page)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(field(page)).toHaveCount(0);
  expect(await state(page, "screen")).toBe("today");
});

test("escape closes and gives focus back, and so does a click outside", async ({ page }) => {
  await page.evaluate(() => {
    const input = document.createElement("input");
    input.id = "before";
    document.body.append(input);
    input.focus();
  });
  await open(page);
  await page.keyboard.press("Escape");
  await expect(field(page)).toHaveCount(0);
  await expect(page.locator("#before")).toBeFocused();

  await open(page);
  // Playwright's WebKit now and then delivers a raw click at coordinates far off the page.
  await expect(async () => {
    await page.mouse.click(20, 850);
    await expect(field(page)).toHaveCount(0, { timeout: 500 });
  }).toPass();
  await expect(page.locator("#before")).toBeFocused();
});

test("finds commands by word starts, initials and other names", async ({ page }) => {
  await open(page);
  for (const [query, label] of [
    ["draf", "Go to drafts"], ["gtsn", "Go to snoozed"], ["junk", "Go to spam"], ["preferences", "Settings"],
    ["setings", "Settings"], ["norrsken go", "Go to Norrsken"], ["dark", "Theme: dark"],
  ]) {
    await field(page).fill(query);
    await expect(selected(page), query).toContainText(label);
  }
  await field(page).fill("zzqx");
  await expect(page.locator(".palette").getByRole("option")).toHaveCount(1); // only "Search all mail"
  await expect(page.getByText("No mail matches this.")).toBeVisible();
});

test("the keyboard shortcut opens and closes it", async ({ page }) => {
  await page.keyboard.press("Meta+k");
  await expect(field(page)).toBeFocused();
  await page.keyboard.press("Meta+k");
  await expect(field(page)).toHaveCount(0);
});

for (const [width, height, top] of [[1440, 900, 120], [900, 600, 84]]) {
  test(`stays near the top and inside a ${width} by ${height} window`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await open(page);
    await field(page).fill("mar");
    await expect(page.locator(".palette-from").first()).toBeVisible();
    const box = (await page.locator(".palette").boundingBox())!;
    expect(Math.round(box.y)).toBe(top);
    expect(box.y + box.height).toBeLessThanOrEqual(height);
    expect(Math.abs(box.x + box.width / 2 - width / 2)).toBeLessThan(1);
    expect(await page.locator(".palette-list").evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
  });
}

test("changes the theme", async ({ page }) => {
  await open(page);
  await field(page).fill("theme dark");
  await page.keyboard.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  expect((await calls(page, "set_app_settings"))[0].settings.theme).toBe("dark");
});

test("acts on the open conversation only when there is one", async ({ page }) => {
  await open(page);
  await expect(page.locator(".palette").getByRole("option", { name: "Archive" })).toHaveCount(0);
  await page.keyboard.press("Escape");

  const thread = await firstThread(page);
  await setState(page, { screen: "mail", threadId: thread.id });
  await page.evaluate(() => {
    window.addEventListener("opentelex:key", (e) => ((window as any).__key = (e as CustomEvent).detail));
  });
  await open(page);
  await expect(page.locator(".palette").getByRole("option", { name: thread.starred ? /^Remove star/ : /^Star/ })).toBeVisible();
  await field(page).fill("reply all");
  await page.keyboard.press("Enter");
  await expect.poll(() => page.evaluate(() => (window as any).__key)).toBe("replyAll");

  await open(page);
  await field(page).fill("archive");
  await expect(selected(page)).toContainText("Archive");
  await page.keyboard.press("Enter");
  await expect.poll(() => calls(page, "thread_action")).toContainEqual({ ids: [thread.id], action: { kind: "archive" } });
});

test("a search as you type sends one request and opens a conversation", async ({ page }) => {
  await open(page);
  const searches = async () => (await calls(page, "list_threads")).filter((c) => c.query.search);
  // Typed inside the page, so a slow test machine cannot stretch the pauses past the debounce.
  await page.evaluate(async () => {
    for (const letter of "exhibition") {
      document.execCommand("insertText", false, letter);
      await new Promise((done) => setTimeout(done, 15));
    }
  });
  const row = page.locator(".palette").getByRole("option", { name: /Berg Quote for the exhibition signs/ });
  await expect(row).toBeVisible();
  expect((await searches()).map((c) => c.query.search)).toEqual(["exhibition"]);
  await row.click();
  await expect(field(page)).toHaveCount(0);
  expect(await state(page, "screen")).toBe("mail");
  expect(await state(page, "threadId")).toEqual(expect.any(Number));
});

test("a late answer to an older search is dropped", async ({ page }) => {
  await open(page);
  await page.evaluate(() => window.__opentelexDemo.delay("list_threads", 900));
  await field(page).fill("coffee");
  await expect.poll(async () => (await calls(page, "list_threads")).some((c) => c.query.search === "coffee")).toBe(true);
  await page.evaluate(() => window.__opentelexDemo.delay("list_threads", 10));
  await field(page).fill("museum");
  const museum = page.locator(".palette").getByRole("option", { name: /Restock of your postcards/ });
  await expect(museum).toBeVisible();
  await page.waitForTimeout(1100); // the coffee answer has arrived by now
  await expect(museum).toBeVisible();
  await expect(page.locator(".palette").getByRole("option", { name: /Coffee for the open day/ })).toHaveCount(0);
});

test("a failed search says so, and commands keep working", async ({ page }) => {
  await open(page);
  await page.evaluate(() => window.__opentelexDemo.failNext("list_threads", "The index is being rebuilt."));
  await field(page).fill("drafts");
  await expect(page.locator(".palette-error")).toHaveText("Mail could not be searched. The index is being rebuilt.");
  await page.keyboard.press("Enter");
  await expect.poll(() => state(page, "screen")).toBe("drafts");
});

test("enter on the search row opens the full list", async ({ page }) => {
  await open(page);
  await field(page).fill("handwriting");
  await expect(selected(page)).toContainText("Search all mail for handwriting");
  await page.keyboard.press("Enter");
  await expect.poll(() => state(page, "query")).toEqual({ view: "all", search: "handwriting" });
});
