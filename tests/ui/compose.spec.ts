import { expect, test, type Page } from "@playwright/test";
import type { Draft } from "../../src/lib/types";
import { pageErrors } from "./errors";

const SIGNATURE = "Mara Lindqvist\nLindqvist Studio, Gothenburg";
type SavedDraft = { draft: Draft };

/** Opens an editor through the store, as the sidebar, the reader and the palette do. */
async function compose(page: Page, init: Partial<Draft> = {}) {
  await page.evaluate(async (draft) => {
    const path = "/src/lib/app.ts";
    const { useApp } = await import(path);
    useApp.getState().compose(draft);
  }, init);
}

async function go(page: Page, screen: "drafts" | "outbox") {
  await page.evaluate(async (to) => {
    const path = "/src/lib/app.ts";
    const { useApp } = await import(path);
    useApp.getState().go(to);
  }, screen);
}

const calls = <T>(page: Page, name: string) =>
  page.evaluate((n) => window.__opentelexDemo.calls.filter((c) => c.name === n).map((c) => c.args), name) as Promise<T[]>;

/** Runs a command the way another app would, without the editor knowing. */
const outside = <T>(page: Page, name: string, args: unknown) =>
  page.evaluate(async ([n, a]) => {
    const path = "/src/lib/demo.ts";
    const { demoHost } = await import(path);
    return demoHost.call(n, a);
  }, [name, args] as const) as Promise<T>;

const stored = (page: Page) => outside<Draft[]>(page, "list_drafts", {});
const mailChanged = (page: Page) =>
  page.evaluate(() => window.__opentelexDemo.deliver({ subject: "Something new", text: "Hello" }));

const editors = (page: Page) => page.locator(".composer");
const to = (page: Page) => page.getByRole("combobox", { name: "To", exact: true });
const subject = (page: Page) => page.getByRole("textbox", { name: "Subject" });
const body = (page: Page) => page.getByRole("textbox", { name: "Message", exact: true });
const send = (page: Page) => page.getByRole("button", { name: "Send", exact: true });
const chips = (page: Page) => page.locator(".compose-recipients .chip-main");

async function paste(page: Page, text: string) {
  await to(page).evaluate((el, value) => {
    const data = new DataTransfer();
    data.setData("text/plain", value);
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  }, text);
}

let errors: string[] = [];
test.beforeEach(async ({ page }) => {
  errors = [];
  pageErrors(page, errors);
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
});
test.afterEach(() => expect(errors).toEqual([]));

test("a new message starts in To, with room above the signature", async ({ page }) => {
  await compose(page);
  await expect(to(page)).toBeFocused();
  await expect(body(page)).toHaveValue(`\n\n${SIGNATURE}`);
});

test("tab goes from To to the next field, past the Cc and Bcc buttons", async ({ page }) => {
  await compose(page);
  await page.keyboard.type("maya@example.com,");
  // Not a key press: the app's web view stops at buttons, but this one skips them by itself and would hide a mistake.
  const tab = () => to(page).dispatchEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
  await tab();
  await expect(subject(page)).toBeFocused();

  await page.getByRole("button", { name: "Add Cc" }).click();
  await expect(page.getByRole("combobox", { name: "Cc", exact: true })).toBeFocused();
  await to(page).focus();
  await tab();
  await expect(page.getByRole("combobox", { name: "Cc", exact: true })).toBeFocused();
});

test("a reply that brings its signature gets no second one, and leaves nothing behind untouched", async ({ page }) => {
  const reply = `\n\n${SIGNATURE}\n\nOn Monday, Maya wrote:\n> Hello`;
  await compose(page, { to: [{ name: "", email: "maya@example.com" }], subject: "Re: Hello", body: reply, attachments: ["/tmp/a.pdf"] });
  await expect(body(page)).toHaveValue(reply);
  await expect(body(page)).toBeFocused();
  await page.getByRole("button", { name: "Save and close" }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await calls(page, "save_draft")).toHaveLength(0);
});

test("a pasted list becomes chips and wrong addresses block sending", async ({ page }) => {
  await compose(page, { subject: "Plans", body: "Hello" });
  await paste(page, 'Maya Chen <maya@example.com>, "Reid, Tom" <tom@example.com>; ana@example.com\nLindqvist, Per <per@example.com>\nnot-an-address, MAYA@example.com');
  await expect(chips(page)).toHaveText(["Maya Chen", "Reid, Tom", "ana@example.com", "Lindqvist, Per", "not-an-address"]);
  await expect(page.getByRole("button", { name: "not-an-address, not a valid address" })).toBeVisible();

  await send(page).click();
  await expect(page.getByRole("alert")).toContainText("not-an-address is not a valid address");
  expect(await calls(page, "send_draft")).toHaveLength(0);

  await page.getByRole("button", { name: "Remove not-an-address" }).click();
  await expect(page.getByRole("alert")).toHaveCount(0);
  await send(page).click();
  await expect(editors(page)).toHaveCount(0);
  const [{ draft }] = (await calls<SavedDraft>(page, "save_draft")).slice(-1);
  expect(draft.to).toEqual([
    { name: "Maya Chen", email: "maya@example.com" }, { name: "Reid, Tom", email: "tom@example.com" },
    { name: "", email: "ana@example.com" }, { name: "Lindqvist, Per", email: "per@example.com" },
  ]);
});

test("contacts complete and chips work from the keyboard", async ({ page }) => {
  await compose(page);
  await to(page).pressSequentially("frey");
  await expect(page.getByRole("listbox", { name: "Contacts" }).getByRole("option").first()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Enter");
  await expect(chips(page)).toHaveCount(1);
  await expect(chips(page)).toContainText("Freya");
  await expect(to(page)).toHaveValue("");

  // An address typed in full is taken as typed. A comma ends it.
  await to(page).pressSequentially("someone@example.com,");
  await expect(chips(page)).toHaveCount(2);
  await page.keyboard.press("Backspace");
  await expect(chips(page).nth(1)).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(chips(page).nth(0)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  await expect(to(page)).toHaveValue("someone@example.com");
  await to(page).fill("");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace");
  await expect(chips(page)).toHaveCount(0);

  await page.getByRole("button", { name: "Add Bcc" }).click();
  await expect(page.getByRole("combobox", { name: "Bcc" })).toBeFocused();
});

test("Enter before the lookup answers still picks the contact", async ({ page }) => {
  await page.evaluate(() => window.__opentelexDemo.delay("search_contacts", 400));
  await compose(page);
  await to(page).pressSequentially("frey");
  await page.keyboard.press("Enter");
  await expect(chips(page)).toContainText("Freya");
});

test("a slow save neither creates a second draft nor loses newer text", async ({ page }) => {
  await page.clock.install();
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
  await page.evaluate(() => window.__opentelexDemo.delay("save_draft", 3000));
  await compose(page);
  await page.clock.pauseAt(Date.now() + 60_000);
  await subject(page).fill("Slow");
  await body(page).focus();
  await page.keyboard.type("one");
  await page.clock.runFor(801);
  expect(await calls(page, "save_draft")).toHaveLength(1);
  await page.keyboard.type(" two");
  // The second autosave falls due while the first is still under way.
  await page.clock.runFor(1000);
  await page.keyboard.type(" three");
  expect(await calls(page, "save_draft")).toHaveLength(1);
  await expect(body(page)).toHaveValue(`one two three\n\n${SIGNATURE}`);
  await page.getByRole("button", { name: "Save and close" }).click();
  await page.clock.resume();
  await page.clock.fastForward(4000);
  await expect(editors(page)).toHaveCount(0, { timeout: 15_000 });

  const saves = (await calls<SavedDraft>(page, "save_draft")).map((c) => c.draft);
  expect(saves.filter((d) => d.id === 0)).toHaveLength(1);
  const mine = (await stored(page)).filter((d) => d.subject === "Slow");
  expect(mine.map((d) => d.body)).toEqual([`one two three\n\n${SIGNATURE}`]);
});

test("quitting stores what was typed last, or says that it could not", async ({ page }) => {
  await page.clock.install();
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
  const quit = () => page.evaluate(() => window.__opentelexDemo.emit("app:quit", undefined));
  const answers = async () => (await calls<{ saved: boolean }>(page, "finish_quit")).map((a) => a.saved);
  await quit();
  await page.clock.runFor(100);
  await expect.poll(answers).toEqual([true]);

  await compose(page);
  await page.clock.pauseAt(Date.now() + 60_000);
  await subject(page).fill("Last words");
  // Well before the autosave.
  await quit();
  await expect.poll(async () => {
    await page.clock.runFor(10);
    return answers();
  }).toEqual([true, true]);
  // Not `stored`, which would wait for the paused clock.
  expect((await calls<SavedDraft>(page, "save_draft")).map((c) => c.draft.subject)).toEqual(["Last words"]);

  await page.evaluate(() => window.__opentelexDemo.failNext("save_draft", "The disk is full."));
  await subject(page).fill("Last words, really");
  await quit();
  await expect.poll(async () => {
    await page.clock.runFor(10);
    return answers();
  }).toEqual([true, true, false]);
  await expect(page.getByText("A draft could not be saved, so Opentelex is still open.")).toBeVisible();
});

test("autosave waits for a pause, then says so", async ({ page }) => {
  await page.clock.install();
  await page.goto("/");
  await expect(page.locator(".app")).toBeVisible();
  await compose(page);
  await page.clock.pauseAt(Date.now() + 60_000);
  for (const letter of "Quiet") {
    await subject(page).press(letter);
    await page.clock.runFor(500);
  }
  expect(await calls(page, "save_draft")).toHaveLength(0);
  await page.clock.runFor(301);
  expect(await calls(page, "save_draft")).toHaveLength(1);
  await page.clock.runFor(100);
  await expect(page.locator(".composer-status")).toHaveText("Saved");
});

test("a save that fails is reported and tried again", async ({ page }) => {
  await page.evaluate(() => window.__opentelexDemo.failNext("save_draft", "The disk is full."));
  await compose(page);
  await subject(page).fill("Keep me");
  await expect(page.getByRole("alert")).toHaveText("Not saved. The disk is full.");
  await expect(page.locator(".composer-status")).toHaveText("Saved", { timeout: 8000 });
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("closing drops an empty draft and keeps a started one", async ({ page }) => {
  const before = (await stored(page)).length;
  await compose(page);
  await page.getByRole("button", { name: "Save and close" }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await calls(page, "save_draft")).toHaveLength(0);

  // Written, saved, emptied again: nothing is left behind.
  await compose(page);
  await subject(page).fill("x");
  await expect(page.locator(".composer-status")).toHaveText("Saved");
  await subject(page).fill("");
  await page.getByRole("button", { name: "Save and close" }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await stored(page)).toHaveLength(before);

  await compose(page);
  await body(page).focus();
  await page.keyboard.type("Some thoughts");
  await page.getByRole("button", { name: "Discard draft" }).click();
  await page.getByRole("dialog", { name: "Discard this draft?" }).getByRole("button", { name: "Keep editing" }).click();
  await page.getByRole("button", { name: "Save and close" }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await stored(page)).toHaveLength(before + 1);

  await compose(page);
  await body(page).focus();
  await page.keyboard.type("Never mind");
  await page.getByRole("button", { name: "Discard draft" }).click();
  await page.getByRole("button", { name: "Discard", exact: true }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await stored(page)).toHaveLength(before + 1);
});

test("sending twice sends once, and undo brings everything back", async ({ page }) => {
  const text = "Hello Maya,\n\n  indented line\n\nBest\n";
  await compose(page, {
    accountId: 2, subject: "Contract, final", body: text, attachments: ["/tmp/contract.pdf"],
    to: [{ name: "Maya Chen", email: "maya@example.com" }], cc: [{ name: "", email: "tom@example.com" }], bcc: [{ name: "Ana", email: "ana@example.com" }],
  });
  const whole = await body(page).inputValue();
  await page.getByRole("button", { name: "Make larger" }).click();
  await send(page).dblclick();
  await expect(editors(page)).toHaveCount(0);
  await page.waitForTimeout(200);
  expect(await calls(page, "send_draft")).toHaveLength(1);

  const toast = page.locator(".toast");
  await expect(toast).toContainText("Sending to Maya Chen and 2 others");
  await expect(toast.locator(".toast-count")).toHaveText(/\d+ s/);
  await toast.getByRole("button", { name: "Undo" }).click();

  await expect(editors(page)).toHaveAttribute("data-size", "large");
  await expect(body(page)).toHaveValue(whole);
  await expect(subject(page)).toHaveValue("Contract, final");
  await expect(chips(page)).toHaveText(["Maya Chen", "tom@example.com", "Ana"]);
  await expect(page.getByLabel("From", { exact: true })).toHaveValue("2");
  await expect(page.getByRole("list", { name: "Attachments" })).toContainText("contract.pdf");
  expect(await outside(page, "list_outbox", {})).not.toContainEqual(expect.objectContaining({ draft: expect.objectContaining({ subject: "Contract, final" }) }));
});

test("a failed send keeps the text and can be repeated", async ({ page }) => {
  await compose(page, { subject: "Hi", body: "Hello", to: [{ name: "", email: "maya@example.com" }] });
  await page.evaluate(() => window.__opentelexDemo.failNext("send_draft", "The outbox could not be written."));
  await body(page).press("Meta+Enter");
  await expect(page.getByRole("alert")).toHaveText("Not sent. The outbox could not be written.");
  await expect(body(page)).toHaveValue(`Hello\n\n${SIGNATURE}`);
  await expect(body(page)).toBeEditable();
  await body(page).press("Meta+Enter");
  await expect(editors(page)).toHaveCount(0);
  expect(await calls(page, "send_draft")).toHaveLength(2);
});

test("send later offers times and a custom one", async ({ page }) => {
  const mail = { subject: "Later", body: "Hello", to: [{ name: "", email: "maya@example.com" }] };
  const sendAt = async () => (await calls<{ sendAt: number }>(page, "send_draft")).at(-1)!.sendAt;
  await compose(page, mail);
  await page.getByRole("button", { name: "Send later" }).click();
  await page.getByRole("menuitem", { name: "In 1 hour" }).click();
  await expect(page.locator(".toast")).toContainText("Scheduled for");
  expect(Math.abs((await sendAt()) - Date.now() / 1000 - 3600)).toBeLessThan(10);
  await page.locator(".toast").getByRole("button", { name: "Undo" }).click();
  await expect(subject(page)).toHaveValue("Later");

  await page.getByRole("button", { name: "Send later" }).click();
  await page.getByRole("menuitem", { name: "Tomorrow morning" }).click();
  await expect(editors(page)).toHaveCount(0);
  const now = new Date();
  expect(await sendAt()).toBe(new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 8).getTime() / 1000);

  await compose(page, mail);
  await page.getByRole("button", { name: "Send later" }).click();
  const custom = page.getByLabel("Custom date and time");
  await custom.fill("2020-01-01T09:00");
  await expect(page.getByRole("button", { name: "Schedule" })).toBeDisabled();
  const year = now.getFullYear() + 1;
  await custom.fill(`${year}-06-15T09:30`);
  await page.getByRole("button", { name: "Schedule" }).click();
  await expect(editors(page)).toHaveCount(0);
  expect(await sendAt()).toBe(new Date(year, 5, 15, 9, 30).getTime() / 1000);
});

test("gaps, an empty subject and a missing attachment are asked about once", async ({ page }) => {
  await compose(page, {
    to: [{ name: "", email: "maya@example.com" }],
    body: "Hi, the report is attached. We meet on [date] at [place], see [1] and [the site](https://example.com).\n\nOn Monday, Maya wrote:\n> bring [something]",
  });
  await expect(page.locator(".compose-body mark")).toHaveText(["[date]", "[place]"]);
  await send(page).click();
  const dialog = page.getByRole("dialog", { name: "Send this message?" });
  await expect(dialog.getByRole("listitem")).toHaveText([
    "2 gaps are still to be filled in: [date], [place].", "The subject is empty.",
    "The text mentions an attachment, but nothing is attached.",
  ]);
  await dialog.getByRole("button", { name: "Keep editing" }).click();
  await expect(body(page)).toBeFocused();
  // The first gap is selected, so typing fills it in.
  await page.keyboard.type("Tuesday");
  await expect(body(page)).toHaveValue(/We meet on Tuesday at \[place\]/);
  await expect(page.locator(".compose-body mark")).toHaveText(["[place]"]);

  await page.getByRole("button", { name: "Attach files" }).click();
  await expect(page.getByRole("list", { name: "Attachments" })).toContainText("cover-final.pdf");
  await subject(page).fill("Report");
  await send(page).click();
  await expect(dialog.getByRole("listitem")).toHaveText(["A gap is still to be filled in: [place]."]);
  expect(await calls(page, "send_draft")).toHaveLength(0);
  await dialog.getByRole("button", { name: "Send anyway" }).click();
  await expect(editors(page)).toHaveCount(0);
});

test("changing the account swaps an untouched signature as one undo step", async ({ page }) => {
  await compose(page, { body: "\n\nOn Monday, Maya wrote:\n> Hello" });
  const first = `\n\n${SIGNATURE}\n\nOn Monday, Maya wrote:\n> Hello`;
  await expect(body(page)).toHaveValue(first);
  await body(page).focus();
  await body(page).evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(0, 0));
  await page.keyboard.type("Hi");
  await page.getByLabel("From", { exact: true }).selectOption("2");
  await expect(body(page)).toHaveValue("Hi\n\nMara\n\nOn Monday, Maya wrote:\n> Hello");
  await body(page).focus();
  // Headless WebKit joins undo steps that stay apart in the app's web view, so
  // the "Hi" may go in the same step here.
  await page.keyboard.press("Meta+z");
  await expect(body(page)).toHaveValue(new RegExp(`^(Hi)?${first}$`));
  await page.keyboard.press("Meta+Shift+z");
  await expect(body(page)).toHaveValue("Hi\n\nMara\n\nOn Monday, Maya wrote:\n> Hello");

  await body(page).fill("Hi\n\nMara L.");
  await page.getByLabel("From", { exact: true }).selectOption("1");
  await expect(body(page)).toHaveValue("Hi\n\nMara L.");
});

test("two editors keep to themselves, side by side at 900 pixels", async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 600 });
  await compose(page, { subject: "First" });
  await compose(page, { subject: "Second" });
  const first = page.getByRole("dialog", { name: "First" });
  const second = page.getByRole("dialog", { name: "Second" });
  await first.getByRole("textbox", { name: "Message" }).fill("one");
  await second.getByRole("textbox", { name: "Message" }).fill("two");
  for (const editor of [first, second]) {
    const box = (await editor.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(900);
    expect(box.y).toBeGreaterThanOrEqual(0);
    await expect(editor.locator(".composer-status")).toHaveText("Saved");
  }
  const mine = (await stored(page)).filter((d) => ["First", "Second"].includes(d.subject));
  expect(mine.map((d) => `${d.subject} ${d.body}`).sort()).toEqual(["First one", "Second two"]);

  // A third takes the place of the least recently used one.
  await compose(page, { subject: "Third" });
  await expect(page.locator('.composer[data-size="open"]')).toHaveCount(1);
  await page.getByRole("button", { name: "First", exact: true }).click();
  await expect(first.getByRole("textbox", { name: "Message" })).toBeVisible();
  await expect(page.getByRole("dialog", { name: "Third" })).toHaveAttribute("data-size", "min");
});

test("Escape minimises, and the mail shortcuts stay out of the editor", async ({ page }) => {
  await compose(page, { subject: "Note", to: [{ name: "", email: "maya@example.com" }] });
  await chips(page).first().focus();
  await page.keyboard.press("Meta+a");
  await page.keyboard.press("e");
  expect(await calls(page, "thread_action")).toHaveLength(0);
  await body(page).focus();
  await page.keyboard.press("Escape");
  await expect(editors(page)).toHaveAttribute("data-size", "min");
  await expect(page.getByRole("button", { name: "Note", exact: true })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(body(page)).toBeFocused();
});

test("a draft changed elsewhere is never overwritten without asking", async ({ page }) => {
  const draft = await outside<Draft>(page, "save_draft", {
    draft: { id: 0, accountId: 1, to: [], cc: [], bcc: [], subject: "Shared", body: "Original", inReplyTo: null, attachments: [], updatedAt: 0 },
  });
  await compose(page, draft);
  await body(page).fill("Mine");
  await expect(page.locator(".composer-status")).toHaveText("Saved");

  // Changed elsewhere while there is unsaved typing here, before any event says so.
  await outside(page, "save_draft", { draft: { ...draft, body: "Theirs", updatedAt: 0 } });
  await body(page).fill("Mine, longer");
  await expect(page.getByRole("alert")).toContainText("changed outside this window");
  await expect(body(page)).toHaveValue("Mine, longer");
  expect((await stored(page)).find((d) => d.id === draft.id)!.body).toBe("Theirs");
  await page.getByRole("button", { name: "Keep mine" }).click();
  await expect.poll(async () => (await stored(page)).find((d) => d.id === draft.id)!.body).toBe("Mine, longer");

  // Changed while nothing is unsaved: noticed on mail:changed.
  await outside(page, "save_draft", { draft: { ...draft, subject: "Shared 2", body: "Theirs again", updatedAt: 0 } });
  await mailChanged(page);
  await page.getByRole("button", { name: "Use the other version" }).click();
  await expect(body(page)).toHaveValue("Theirs again");
  await expect(subject(page)).toHaveValue("Shared 2");

  await outside(page, "delete_draft", { id: draft.id });
  await mailChanged(page);
  await expect(page.getByRole("alert")).toContainText("deleted or sent");
  await page.getByRole("button", { name: "Save as a new draft" }).click();
  await expect.poll(async () => (await stored(page)).filter((d) => d.body === "Theirs again").length).toBe(1);
  await expect(editors(page)).toHaveCount(1);
});

test("an email link opens an editor here, filled in only as far as is safe", async ({ page }) => {
  await page.evaluate(async () => {
    const path = "/src/lib/app.ts";
    const { useApp } = await import(path);
    useApp.getState().openLink("mailto:maya@example.com?subject=Order%2042&body=Hello&bcc=spy@evil.example&attach=/etc/passwd");
  });
  await expect(subject(page)).toHaveValue("Order 42");
  await expect(chips(page)).toHaveCount(1);
  expect(await body(page).inputValue()).toMatch(/^Hello/);
  await expect(page.getByText("evil.example")).toHaveCount(0);
  expect(await page.evaluate(() => window.__opentelexDemo.opened)).toEqual([]);
});

test("sending never uses a version that was not on screen", async ({ page }) => {
  const draft = await outside<Draft>(page, "save_draft", {
    draft: { id: 0, accountId: 1, to: [{ name: "", email: "maya@example.com" }], cc: [], bcc: [], subject: "Shared", body: "Original", inReplyTo: null, attachments: [], updatedAt: 0 },
  });
  await compose(page, draft);
  await page.waitForTimeout(200);
  await outside(page, "save_draft", { draft: { ...draft, body: "Swapped" } });
  await send(page).click();
  await expect(page.getByRole("alert")).toContainText("changed outside this window");
  expect(await calls(page, "send_draft")).toHaveLength(0);
});

test("the text grows with its content and the cursor stays in view", async ({ page }) => {
  await compose(page, { to: [{ name: "", email: "maya@example.com" }], subject: "Long" });
  await body(page).focus();
  for (let i = 0; i < 40; i++) await page.keyboard.press("Enter");
  await page.keyboard.type("here");
  const area = (await body(page).evaluate((el) => ({ scroll: el.scrollHeight, height: el.clientHeight })));
  expect(area.scroll).toBeLessThanOrEqual(area.height);
  expect(await page.locator(".compose-scroll").evaluate((el) => el.scrollTop)).toBeGreaterThan(100);
});

test("drafts open, refresh from outside, and deleting can be undone", async ({ page }) => {
  await go(page, "drafts");
  const rows = page.locator(".mailbox-list .line");
  await expect(rows.first()).toBeVisible();
  const count = await rows.count();
  await outside(page, "save_draft", {
    draft: { id: 0, accountId: 1, to: [], cc: [], bcc: [], subject: "From another app", body: "Meet on [date]", inReplyTo: null, attachments: [], updatedAt: 0 },
  });
  await mailChanged(page);
  await expect(rows).toHaveCount(count + 1);

  const row = rows.filter({ hasText: "From another app" });
  await row.locator(".line-open").click();
  await row.locator(".line-open").click();
  await expect(editors(page)).toHaveCount(1);
  await expect(body(page)).toHaveValue("Meet on [date]");

  await row.getByRole("button", { name: "Delete draft" }).click();
  await expect(rows).toHaveCount(count);
  await expect(editors(page)).toHaveCount(0);
  await page.locator(".toast").getByRole("button", { name: "Undo" }).click();
  await expect(rows).toHaveCount(count + 1);
});

test("a draft formatted elsewhere says so until its text is changed", async ({ page }) => {
  const draft = await outside<Draft>(page, "save_draft", {
    draft: { id: 0, accountId: 1, to: [], cc: [], bcc: [], subject: "From my phone", body: "Bold words", inReplyTo: null, attachments: [], updatedAt: 0, formatted: true },
  });
  await compose(page, draft);
  const note = page.getByText("makes it plain text");
  await expect(note).toBeVisible();

  // Looking at it, or changing only the subject, leaves the formatting alone.
  await subject(page).fill("From my phone, later");
  await expect.poll(async () => (await stored(page)).find((d) => d.id === draft.id)!.subject).toBe("From my phone, later");
  await expect(note).toBeVisible();

  await body(page).fill("Plain words");
  await expect(note).toBeHidden();
  expect((await stored(page)).find((d) => d.id === draft.id)!.formatted).toBe(false);
});

test("the outbox shows what waits, and offers edit and send now", async ({ page }) => {
  for (const name of ["One", "Two"]) {
    const { id } = await outside<Draft>(page, "save_draft", {
      draft: { id: 0, accountId: 1, to: [{ name: "", email: "maya@example.com" }], cc: [], bcc: [], subject: name, body: "Hello", inReplyTo: null, attachments: [], updatedAt: 0 },
    });
    await outside(page, "send_draft", { id, sendAt: Math.floor(Date.now() / 1000) + 7200 });
  }
  await go(page, "outbox");
  const row = (name: string) => page.locator(".mailbox-list .line").filter({ hasText: name });
  await expect(row("One")).toContainText("Sends ");
  await row("One").getByRole("button", { name: "Send now" }).click();
  await expect(row("One")).toHaveCount(0);
  const sent = (await calls<{ sendAt: number }>(page, "send_draft")).at(-1)!;
  expect(Math.abs(sent.sendAt - Date.now() / 1000)).toBeLessThan(5);

  await row("Two").getByRole("button", { name: "Edit" }).click();
  await expect(subject(page)).toHaveValue("Two");
  await expect(row("Two")).toHaveCount(0);
});
