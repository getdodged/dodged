import { expect, type Page } from "@playwright/test";
import type { Scenario } from "./mock";
import { expand, shots } from "./stand";

// First entry and account setup: `App.tsx` (entry shell) and `Wallet.tsx`.
// The only seed phrase on these screens is the public BIP39 test vector.

const none: Scenario = {
  wallet: { exists: false, authenticated: false, backupConfirmed: false },
};
const unsaved: Scenario = {
  wallet: { exists: true, authenticated: true, backupConfirmed: false },
};

const choose = (page: Page, name: string) =>
  page.getByRole("button", { name, exact: true }).last().click();
const seed = (page: Page) => page.getByRole("list", { name: "Seed-фраза" });

async function reveal(page: Page) {
  await page.getByRole("button", { name: "Показать seed-фразу" }).click();
  await expect(seed(page).locator("li")).toHaveCount(12);
}
async function quiz(page: Page, words: [string, string, string]) {
  await reveal(page);
  await page
    .getByRole("button", { name: "Я записал фразу · Проверить" })
    .click();
  for (const [index, position] of [2, 6, 12].entries())
    await page
      .getByLabel(`Слово №${position}`, { exact: true })
      .fill(words[index]);
}

shots("01-entry", [
  {
    name: "01-entry-01-checking",
    entry: true,
    scenario: { ...none, hang: ["wallet_status"] },
    steps: async (page) => {
      await expect(page.getByRole("status")).toBeVisible();
    },
  },
  {
    name: "01-entry-02-choice",
    entry: true,
    mobile: true,
    scenario: none,
    steps: async (page) => {
      await expect(
        page.getByRole("button", {
          name: "Импортировать аккаунт",
          exact: true,
        }),
      ).toBeVisible();
    },
  },
  {
    name: "01-entry-03-create",
    entry: true,
    scenario: none,
    steps: async (page) => {
      await choose(page, "Создать аккаунт");
      await expect(seed(page).locator("li")).toHaveCount(12);
    },
  },
  {
    name: "01-entry-04-create-advanced",
    entry: true,
    scenario: none,
    steps: async (page) => {
      await choose(page, "Импортировать аккаунт");
      await expand(page, "Расширенные настройки");
      await expect(page.getByLabel("Версия контракта")).toBeVisible();
    },
  },
  {
    name: "01-entry-05-create-busy",
    entry: true,
    scenario: { ...none, hang: ["wallet_create"] },
    steps: async (page) => {
      await choose(page, "Создать аккаунт");
      await expect(
        page.getByRole("button", { name: "Создать аккаунт" }),
      ).toBeDisabled();
    },
  },
  {
    name: "01-entry-06-import",
    entry: true,
    mobile: true,
    scenario: none,
    steps: async (page) => {
      await choose(page, "Импортировать аккаунт");
      await page
        .getByRole("button", { name: "Вставить фразу", exact: true })
        .click();
      await expect(page.locator("textarea")).toHaveValue(/^abandon .* about$/);
      await expand(page, "Расширенные настройки");
      await expect(page.getByLabel("Формат фразы")).toBeVisible();
    },
  },
  {
    name: "01-entry-07-import-error",
    entry: true,
    scenario: {
      ...none,
      fail: {
        wallet_import:
          "Фраза не подходит: проверьте порядок слов и формат в расширенных настройках.",
      },
    },
    steps: async (page) => {
      await choose(page, "Импортировать аккаунт");
      await page
        .getByRole("button", { name: "Вставить фразу", exact: true })
        .click();
      await page
        .getByRole("button", { name: "Импортировать", exact: true })
        .click();
      await expect(page.getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "01-entry-08-backup-prompt",
    entry: true,
    scenario: unsaved,
    steps: async (page) => {
      await expect(
        page.getByRole("heading", { name: "Сохраните 12 слов по порядку" }),
      ).toBeVisible();
    },
  },
  {
    name: "01-entry-09-backup-seed",
    entry: true,
    mobile: true,
    scenario: unsaved,
    steps: reveal,
  },
  {
    name: "01-entry-10-backup-quiz",
    entry: true,
    scenario: unsaved,
    steps: async (page) => {
      await quiz(page, ["abandon", "abandon", ""]);
    },
  },
  {
    name: "01-entry-11-backup-quiz-error",
    entry: true,
    scenario: unsaved,
    steps: async (page) => {
      await quiz(page, ["wrong", "abandon", "about"]);
      await page
        .getByRole("button", { name: "Подтвердить резервную копию" })
        .click();
      await expect(page.getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "01-entry-12-backup-done",
    entry: true,
    scenario: unsaved,
    steps: async (page) => {
      await quiz(page, ["abandon", "abandon", "about"]);
      await page
        .getByRole("button", { name: "Подтвердить резервную копию" })
        .click();
      await expect(
        page.getByRole("heading", { name: "Главная" }),
      ).toBeVisible();
    },
  },
  {
    name: "01-entry-15-open-failed",
    entry: true,
    scenario: {
      fail: {
        wallet_status:
          "Не удалось расшифровать файл аккаунта под этой учётной записью Windows.",
      },
    },
    steps: async (page) => {
      await expect(
        page.getByRole("heading", { name: "Не удалось открыть аккаунт" }),
      ).toBeVisible();
    },
  },
  {
    name: "01-entry-16-unavailable",
    entry: true,
    scenario: {
      wallet: { exists: true, authenticated: false },
    },
    steps: async (page) => {
      await expect(
        page.getByRole("heading", { name: "Аккаунт недоступен", level: 2 }),
      ).toBeVisible();
    },
  },
  {
    name: "01-entry-17-game-running",
    entry: true,
    scenario: { ...none, sharing: { gameProcessAlive: true } },
    steps: async (page) => {
      await expect(
        page.getByRole("heading", { name: "Закройте игру" }),
      ).toBeVisible();
    },
  },
]);
