import type { Page } from "@playwright/test";

/**
 * Collects what the page throws. Playwright checks its own clicks with a listener inside the page
 * (`expectHitTarget`), and in WebKit that listener sometimes throws "The provided value is
 * non-finite". Only errors from there are left out.
 */
export function pageErrors(page: Page, into: string[] = []): string[] {
  page.on("pageerror", (error) => {
    if (error.stack?.includes("at expectHitTarget (")) return;
    into.push(String(error));
  });
  return into;
}
