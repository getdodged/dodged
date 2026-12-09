import { expect, type Page } from "@playwright/test";
import { income } from "./fixtures";
import { nav, shots } from "./stand";

// «Доход»: `Income.tsx`, a tracker card of «Аккаунт» under the servers —
// the three sums, the latest payouts one line each (date, game, role, sum)
// and the split of every payment as a thin bar. The address is in the
// wallet card, not here.

const open = async (page: Page) => {
  await nav(page, "Аккаунт");
  const section = page.locator(".income-page");
  await section.scrollIntoViewIfNeeded();
  await expect(section).toBeVisible();
};

shots("11-income", [
  {
    name: "11-income-01-default",
    mobile: true,
    steps: async (page) => {
      await open(page);
      const card = page.locator(".income-page");
      await expect(card).toContainText("Выплат пока не было");
      await expect(
        card.getByRole("list", { name: "Из каждой оплаты" }),
      ).toBeVisible();
      await expect(card.locator(".hash")).toHaveCount(0);
      // Nothing of the card runs past its edge at any width.
      expect(await card.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(
        true,
      );
    },
  },
  {
    // No address: the account page has no section «Доход» to show.
    name: "11-income-03-no-address",
    scenario: { wallet: { address: "" } },
    steps: async (page) => {
      await nav(page, "Аккаунт");
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      await expect(page.locator(".income-page")).toHaveCount(0);
    },
  },
  {
    name: "11-income-04-payouts",
    mobile: true,
    scenario: { income },
    steps: async (page) => {
      await open(page);
      const page_ = page.locator(".income-page");
      await expect(page_).not.toContainText("Выплат пока не было");
      // The sums of every group: 4,25 + 0,25 received, 1,75 in 30 days, 0,25 to curator lists.
      const stats = page.getByLabel("Сводка дохода");
      await expect(stats).toContainText("4,5");
      await expect(stats).toContainText("1,75");
      await expect(stats).toContainText("0,25");
      const rows = page.getByRole("list", { name: "Начисления" });
      await expect(rows.locator("li")).toHaveCount(3);
      await expect(rows.locator("li").first()).toContainText("Раздача");
      await expect(rows.locator("li").last()).toContainText("Куратор");
    },
  },
]);
