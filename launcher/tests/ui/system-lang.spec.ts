import { test, expect } from "@playwright/test";
import { installMock } from "../screens/mock";

// Without a saved `dodged-lang`, the launcher picks the system locale
// (`ru*` -> ru, `zh*` -> zh, `en*` or any other locale -> en).

for (const [locale, expected] of [
  ["en-US", "en"],
  ["zh-CN", "zh"],
  ["de-DE", "en"],
  ["ru-RU", "ru"],
] as const) {
  test.describe(`system locale ${locale}`, () => {
    test.use({ locale });

    test(`initializes interface language to ${expected}`, async ({ page }) => {
      await installMock(page);
      await page.goto("/");
      await expect(page.locator("html")).toHaveAttribute("lang", expected);
    });
  });
}

test.describe("manual override over system locale", () => {
  test.use({ locale: "en-US" });

  test("saved dodged-lang wins over navigator.language", async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem("dodged-lang", "zh"));
    await installMock(page);
    await page.goto("/");
    await expect(page.locator("html")).toHaveAttribute("lang", "zh");
  });
});
