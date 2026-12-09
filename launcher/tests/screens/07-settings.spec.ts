import { expect, type Page } from "@playwright/test";
import {
  friendly,
  income,
  launcherUpdate,
  launcherVersion,
  launcherVersions,
  showcase,
} from "./fixtures";
import type { Scenario } from "./mock";
import { card, nav, shots } from "./stand";

// «Настройки»: `SettingsPage.tsx` with `PaymentSettings.tsx`; the
// launcher's own versions have their own screen, 08-launcher.

const open = async (page: Page) => {
  await nav(page, "Настройки");
  await expect(card(page, "Расположение файлов")).toBeVisible();
};

/** Every setting changed from its default. */
const tuned: Scenario = {
  catalog: showcase,
  preferences: {
    favorites: [],
    sharing: true,
    downloadBytesPerSecond: 10 * 1024 * 1024,
    uploadBytesPerSecond: 10 * 1024 * 1024,
  },
  sharing: { requested: true, active: true, mode: "public", peers: 6 },
  payment: { seederWallet: friendly("tips") },
  income,
  update: launcherUpdate(
    "offered",
    "Есть новая версия лаунчера: откройте страницу «Лаунчер»",
  ),
  versions: launcherVersions({
    versions: [launcherVersion()],
  }),
};

shots("07-settings", [
  {
    name: "07-settings-01-default",
    mobile: true,
    scenario: { catalog: showcase },
    steps: open,
  },
  {
    name: "07-settings-02-tuned",
    scenario: tuned,
    steps: async (page) => {
      await open(page);
      await expect(page.getByLabel("Кошелёк раздающего")).toHaveValue(
        /Fixture/,
      );
    },
  },
  {
    name: "07-settings-03-files",
    scenario: { catalog: showcase },
    target: (page) => card(page, "Расположение файлов"),
    steps: open,
  },
  {
    name: "07-settings-04-network",
    scenario: tuned,
    target: (page) => card(page, "Сеть"),
    steps: async (page) => {
      await open(page);
      await expect(
        page.getByRole("switch", { name: "Раздавать игры" }),
      ).toHaveAttribute("aria-checked", "true");
    },
  },
  {
    name: "07-settings-05-payment",
    scenario: tuned,
    target: (page) => card(page, "Оплата"),
    steps: async (page) => {
      await open(page);
      await expect(card(page, "Оплата")).toContainText("Игра №13");
    },
  },
  {
    name: "07-settings-06-payment-error",
    scenario: {
      catalog: showcase,
      fail: {
        set_seeder_wallet:
          "Адрес не подходит: это контракт магазина, а не кошелёк.",
      },
    },
    target: (page) => card(page, "Оплата"),
    steps: async (page) => {
      await open(page);
      await page.getByLabel("Кошелёк раздающего").fill(friendly("store"));
      await card(page, "Оплата")
        .getByRole("button", { name: "Сохранить" })
        .click();
      await expect(card(page, "Оплата").getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "07-settings-09-about",
    scenario: { catalog: showcase },
    target: (page) => card(page, "О ранней сборке"),
    steps: open,
  },
  {
    name: "07-settings-10-action-error",
    viewport: true,
    scenario: {
      catalog: showcase,
      fail: { app_open_folder: "Не удалось открыть папку: путь недоступен." },
    },
    steps: async (page) => {
      await open(page);
      await card(page, "Расположение файлов")
        .getByRole("button", { name: "Открыть" })
        .first()
        .click();
      await expect(page.getByRole("alert")).toBeVisible();
    },
  },
]);
