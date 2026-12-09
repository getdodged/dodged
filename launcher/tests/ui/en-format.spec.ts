import { test, expect } from "@playwright/test";
import {
  card,
  curators,
  hex,
  income,
  managedRecord,
  ownRecords,
  releaseView,
  showcase,
} from "../screens/fixtures";
import { installMock } from "../screens/mock";
import { nav } from "../screens/stand";

// The interface in English writes numbers and names as English does: the
// decimal sign of the language in GRAM as in dollars, and every word of a
// button through the dictionary.

const PICK = "0a".repeat(32);

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("dodged-lang", "en"));
});

// M-16: a new price of a record priced in $ is named in $ only; its
// fallback in GRAM is no «≈» of the rate and is said only in the window.
test("a pending price in $ reads «$5.00», no fallback beside it", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [card(PICK, 10, "Выбранная", { curators: ["Куратор А"] })],
    },
    release: {
      [PICK]: releaseView({
        gameId: 10,
        alarms: [
          {
            kind: "pendingPrice",
            price: "5488236102",
            priceUsd: "5000000",
            startsAt: 1_794_300_000,
          },
        ],
      }),
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Details: Выбранная" }).click();
  const alarm = page.locator(".release-panel");
  await expect(alarm).toContainText("The publisher set a new price");
  await expect(alarm.locator(".price")).toHaveText(/^\$5\.00$/);
  await expect(alarm).not.toContainText("5.488");
  await expect(alarm.locator(".price .gram-mark")).toHaveCount(0);
});

// m-02: a price in GRAM takes the same decimal sign (`amount`).
test("a pending price in GRAM reads «1.5»", async ({ page }) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [card(PICK, 10, "Выбранная", { curators: ["Куратор А"] })],
    },
    release: {
      [PICK]: releaseView({
        gameId: 10,
        alarms: [
          { kind: "pendingPrice", price: "1500000000", startsAt: 1_794_300_000 },
        ],
      }),
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Details: Выбранная" }).click();
  const price = page.locator(".release-panel .price");
  await expect(price).toContainText("1.5");
  await expect(price).not.toContainText(",");
});

// m-02: «Сообщение отправлено» names the hash in the language of the window.
test("the line «Message sent» copies the «message hash»", async ({ page }) => {
  await installMock(page, {
    mine: ownRecords,
    managed: managedRecord,
    clipboard: "ok",
  });
  await page.goto("/");
  await nav(page, "Home");
  await page
    .getByRole("button", { name: "Publish a game", exact: true })
    .click();
  const manager = page.getByRole("region", { name: "Record management" });
  await manager.getByRole("button", { name: /^Fixture · game/ }).click();
  await manager
    .getByRole("group", { name: "Sale" })
    .getByRole("button", { name: "Sign with the DODGED wallet" })
    .click();
  const sent = manager.locator(".notice", { hasText: "Message sent" });
  await expect(sent).toContainText(hex(46));
  await expect(
    sent.getByRole("button", { name: "Copy message hash" }),
  ).toBeVisible();
  await expect(sent).not.toContainText("хеш");
});

// m-02: the sums of «Поблагодарить» are dollars of the one formatter.
test("the sums of thanks read «$1.00», «$5.00», «$20.00»", async ({ page }) => {
  await installMock(page, { catalog: { ...showcase, curators } });
  await page.goto("/");
  const bar = page.getByRole("region", { name: "Curators" });
  await bar.locator("summary").click();
  const row = bar.locator("li", { hasText: "Куратор Север" });
  await row.getByRole("button", { name: "Say thanks" }).click();
  const sums = row.getByRole("group", { name: "Say thanks" });
  await expect(sums.getByRole("button").nth(0)).toHaveText("$1.00");
  await expect(sums.getByRole("button").nth(1)).toHaveText("$5.00");
  await expect(sums.getByRole("button").nth(2)).toHaveText("$20.00");
});

// The sums of «Доход» are nanoGRAM to the end: written by `amount()` once,
// their worth in dollars is of the number, not of a text read back.
test("the income sums read «4.5» and «≈ $9.00» at $2 a GRAM", async ({
  page,
}) => {
  await installMock(page, { income, rate: 2 });
  await page.goto("/");
  await nav(page, "Account");
  const stats = page.getByLabel("Income summary");
  const received = stats.locator(".metric").first();
  await expect(received.locator(".price-value")).toHaveText("4.5");
  await expect(received.locator(".price-usd")).toHaveText("≈ $9.00");
});
