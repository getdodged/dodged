import { expect, test } from "@playwright/test";
import { installMock } from "../screens/mock";

// The theme switch of the settings (`src/theme.ts`, `src/Dock.tsx`): dark by
// default, the choice is kept in localStorage and set on <html> at start.

test("the theme is dark by default, switches to light and is kept", async ({
  page,
}) => {
  await installMock(page, {});
  await page.goto("/");
  const html = page.locator("html");
  await expect(html).toHaveAttribute("data-theme", "dark");

  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Настройки", exact: true })
    .click();
  const theme = page.getByRole("group", { name: "Тема" });
  await expect(theme.getByRole("button", { name: "Тёмная" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await theme.getByRole("button", { name: "Светлая" }).click();
  await expect(html).toHaveAttribute("data-theme", "light");
  expect(await page.evaluate(() => localStorage.getItem("dodged-theme"))).toBe(
    "light",
  );

  // A reload starts in the saved theme at once.
  await page.reload();
  await expect(html).toHaveAttribute("data-theme", "light");
});
