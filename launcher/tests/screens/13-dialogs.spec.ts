import { expect, type Page } from "@playwright/test";
import { libraryGames, showcase, SIGNAL } from "./fixtures";
import type { Scenario } from "./mock";
import { openGame, shots } from "./stand";

// Dialogs over the shell: `EarnPanel.tsx` («Раздача») and
// `RemoveGameDialog.tsx`. Each shot is the
// window as the player sees it. Seed-phrase export opens a modal dialog on the
// account page (09-wallet); payments and clipboard consents are native windows
// of main and are not drawn by the interface.

const installed: Scenario = {
  catalog: showcase,
  sharing: { installedGames: [SIGNAL], libraryGames: [libraryGames.signal] },
};
const askRemoval = async (page: Page) => {
  await openGame(page, "Сигнал");
  await page.locator(".game-uninstall").click();
  await expect(page.getByRole("dialog")).toBeVisible();
};
const openEarn = async (page: Page) => {
  await page.getByRole("button", { name: "Условия раздачи" }).click();
  await expect(page.getByRole("dialog", { name: "Раздача" })).toBeVisible();
};

shots("13-dialogs", [
  {
    name: "13-dialogs-02-earn-off",
    viewport: true,
    scenario: {
      catalog: showcase,
      sharing: {
        backendReady: false,
        mode: "unknown",
        reachability: "unknown",
      },
    },
    steps: openEarn,
  },
  {
    name: "13-dialogs-03-earn-active",
    viewport: true,
    scenario: {
      catalog: showcase,
      preferences: { favorites: [], sharing: true },
      sharing: {
        requested: true,
        active: true,
        mode: "public",
        reachability: "upnp",
        peers: 12,
      },
    },
    steps: openEarn,
  },
  {
    name: "13-dialogs-04-earn-error",
    viewport: true,
    scenario: {
      catalog: showcase,
      preferences: { favorites: [], sharing: true },
      sharing: {
        requested: true,
        active: false,
        mode: "invisible",
        reachability: "closed",
        error: "Сетевая роль завершилась: перезапуск запланирован.",
      },
    },
    steps: openEarn,
  },
  {
    name: "13-dialogs-05-remove-game",
    viewport: true,
    mobile: true,
    scenario: installed,
    steps: askRemoval,
  },
  {
    name: "13-dialogs-06-remove-game-busy",
    viewport: true,
    scenario: { ...installed, hang: ["game_uninstall"] },
    steps: async (page) => {
      await askRemoval(page);
      await page.locator(".danger-button").click();
      await expect(
        page.getByRole("dialog").getByRole("button", { name: "Удаляем…" }),
      ).toBeDisabled();
    },
  },
  {
    name: "13-dialogs-07-remove-game-error",
    viewport: true,
    scenario: {
      ...installed,
      fail: {
        game_uninstall:
          "Не удалось удалить файлы: папка игры открыта в другой программе.",
      },
    },
    steps: async (page) => {
      await askRemoval(page);
      await page.locator(".danger-button").click();
      await expect(page.getByRole("dialog").getByRole("alert")).toBeVisible();
    },
  },
]);
