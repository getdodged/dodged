import { expect, type Page } from "@playwright/test";
import { libraryGames, PASS, profile, servers } from "./fixtures";
import { patchMock, type Scenario } from "./mock";
import { nav, shots } from "./stand";

// «Аккаунт»: `Wallet.tsx` (the address, the balance, the export of the seed
// phrase in the wallet card, the profile beside it) with `AddressQr.tsx`.
// The phrase on the screen is the public BIP39 test vector; the address is a
// fixture.

const wallet = (page: Page) => page.locator(".wallet-card");
const open = async (page: Page) => {
  await nav(page, "Аккаунт");
  await expect(wallet(page)).toBeVisible();
};
const refresh = async (page: Page) => {
  await open(page);
  await expect(page.locator(".wallet-amount")).toContainText("1,234");
  await expect(page.locator(".wallet-amount")).not.toContainText("—");
};

const whole: Scenario = {
  profile,
  servers,
  sharing: { installedGames: [PASS], libraryGames: [libraryGames.pass] },
};

shots("09-wallet", [
  {
    name: "09-wallet-01-account",
    mobile: true,
    scenario: whole,
    steps: async (page) => {
      await open(page);
      await expect(
        page.getByRole("heading", { name: servers[0].name }),
      ).toBeVisible();
    },
  },
  {
    name: "09-wallet-02-no-balance",
    target: wallet,
    steps: open,
  },
  {
    name: "09-wallet-03-balance",
    target: wallet,
    steps: refresh,
  },
  {
    name: "09-wallet-05-balance-stale",
    steps: async (page) => {
      await refresh(page);
      await patchMock(page, {
        fail: { wallet_balance: "RPC не ответил за 10 с. Повторите позже." },
      });
      await page.evaluate(() =>
        window.dispatchEvent(new Event("dodged-refresh")),
      );
      await expect(page.getByText(/показан прежний баланс/)).toBeVisible();
    },
  },
  {
    name: "09-wallet-06-copied",
    scenario: { clipboard: "ok" },
    target: wallet,
    steps: async (page) => {
      await open(page);
      await wallet(page)
        .getByRole("button", { name: "Скопировать адрес аккаунта" })
        .click();
      await expect(wallet(page).getByRole("status")).toHaveText("Скопировано");
    },
  },
  {
    name: "09-wallet-09-seed-shown",
    mobile: true,
    viewport: true,
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: "Экспорт seed-фразы" }).click();
      await expect(page.locator("dialog.seed-dialog")).toBeVisible();
      await expect(
        page.getByRole("list", { name: "Seed-фраза" }).locator("li"),
      ).toHaveCount(12);
    },
  },
  {
    name: "09-wallet-10-export-refused",
    viewport: true,
    scenario: {
      fail: {
        wallet_export:
          "Действие отменено: оно не подтверждено в окне лаунчера.",
      },
    },
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: "Экспорт seed-фразы" }).click();
      await expect(page.getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "09-wallet-11-game-running",
    scenario: { sharing: { gameProcessAlive: true } },
    target: wallet,
    steps: async (page) => {
      await open(page);
      await expect(
        page.getByRole("heading", { name: "Закройте игру" }),
      ).toBeVisible();
    },
  },
  {
    name: "09-wallet-12-ton24-v4r2",
    viewport: true,
    scenario: {
      wallet: { version: "v4r2", mnemonicScheme: "ton", wordCount: 24 },
    },
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: "Экспорт seed-фразы" }).click();
      // The phrase and its format are in the export dialog, not the card.
      const dialog = page.locator("dialog.seed-dialog");
      await expect(dialog).toContainText("TON mnemonic");
      await expect(dialog).toContainText("V4R2");
    },
  },
  {
    name: "09-wallet-13-loading",
    viewport: true,
    steps: async (page) => {
      // The shell is open; the page's own read of the account never answers.
      await patchMock(page, { hang: ["wallet_status", "wallet_open_profile"] });
      await nav(page, "Аккаунт");
      await expect(page.getByText("Открываем аккаунт…")).toBeVisible();
    },
  },
]);
