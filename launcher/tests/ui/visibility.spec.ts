import { test, expect, type Page } from "@playwright/test";
import { callsOf, installMock } from "../screens/mock";

// m-03: a window hidden to the tray reads nothing by itself. Main says it is
// hidden or shown with the same script as `tray.rs` (`src/visibility.ts`);
// `sharing_status` is read every 0,8 s while the window is in sight.

const tell = (page: Page, shown: boolean) =>
  page.evaluate((shown) => {
    (window as unknown as { dodgedShown: boolean }).dodgedShown = shown;
    window.dispatchEvent(new Event("dodged-visibility"));
  }, shown);

const reads = async (page: Page) =>
  (await callsOf(page, "sharing_status")).length;

test("a window hidden to the tray polls nothing; shown, it reads at once", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  await expect.poll(() => reads(page)).toBeGreaterThan(1);
  await tell(page, false);
  // A read already on its way may still land.
  await page.waitForTimeout(300);
  const hidden = await reads(page);
  await page.waitForTimeout(2500);
  expect(await reads(page)).toBe(hidden);
  await tell(page, true);
  await expect.poll(() => reads(page), { timeout: 400 }).toBeGreaterThan(hidden);
});

test("a start in the background waits for the window without polling", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  // Main tells a loaded page whether the window is in sight (`tray::told`).
  await tell(page, false);
  await page.waitForTimeout(300);
  const hidden = await reads(page);
  expect(hidden).toBeLessThanOrEqual(1);
  await page.waitForTimeout(2000);
  expect(await reads(page)).toBe(hidden);
  await tell(page, true);
  await expect
    .poll(() => reads(page), { timeout: 400 })
    .toBe(hidden + 1);
});
