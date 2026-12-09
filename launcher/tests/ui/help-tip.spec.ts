import { expect, test } from "@playwright/test";
import { board, showcase } from "../screens/fixtures";
import { installMock } from "../screens/mock";

test("Curator Board help tip explains paid slots and disappears permanently after two presses", async ({
  page,
}) => {
  await installMock(page, { catalog: { ...showcase, board } });
  await page.goto("/");

  const tipBtn = page.getByRole("button", {
    name: "Справка: Доска кураторов",
  });
  await expect(tipBtn).toBeVisible();

  // Press 1: opens explanation popover.
  await tipBtn.click();
  const popover = page.locator(".help-tip-pop");
  await expect(popover).toBeVisible();
  await expect(popover).toContainText("Место платное ради защиты от спама");

  // Press 2: closes popover and hides «?» permanently.
  await tipBtn.click();
  await expect(popover).toHaveCount(0);
  await expect(tipBtn).toHaveCount(0);

  // Stays hidden after reload.
  await page.reload();
  await expect(
    page.getByRole("button", { name: "Справка: Доска кураторов" }),
  ).toHaveCount(0);
});

test("Help tip stays available after first dismiss via Escape and disappears after second read", async ({
  page,
}) => {
  await installMock(page, { catalog: { ...showcase, board } });
  await page.goto("/");

  const tipBtn = page.getByRole("button", {
    name: "Справка: Отборочные",
  });
  await expect(tipBtn).toBeVisible();

  // First open + close with Escape -> button remains for one more read.
  await tipBtn.click();
  const popover = page.locator(".help-tip-pop");
  await expect(popover).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(popover).toHaveCount(0);
  await expect(tipBtn).toBeVisible();

  // Second open -> read again -> close with Escape -> button disappears.
  await tipBtn.click();
  await expect(popover).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(popover).toHaveCount(0);
  await expect(tipBtn).toHaveCount(0);
});
