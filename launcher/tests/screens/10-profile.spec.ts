import { expect, type Page } from "@playwright/test";
import {
  libraryGames,
  PASS,
  profile,
  servers,
  SIGNAL,
} from "./fixtures";
import type { Scenario } from "./mock";
import { nav, region, shots } from "./stand";

// The game profile beside the wallet card and the server browser under them
// on «Аккаунт»: `PlayerProfileAndServers.tsx`. Both blocks are cut out of the
// account page. The avatar itself picks a file; «Сохранить» stands only
// while there is a change.

const profileBlock = (page: Page) => region(page, /Игровой профиль/);
const browser = (page: Page) => region(page, /Браузер серверов/);
const open = async (page: Page) => {
  await nav(page, "Аккаунт");
  await expect(browser(page)).toBeVisible();
};

const withGame: Scenario = {
  profile,
  servers,
  sharing: { installedGames: [PASS], libraryGames: [libraryGames.pass] },
};

shots("10-profile", [
  {
    name: "10-profile-01-empty",
    target: profileBlock,
    steps: open,
  },
  {
    name: "10-profile-02-filled",
    mobile: true,
    scenario: withGame,
    target: profileBlock,
    steps: async (page) => {
      await open(page);
      await expect(profileBlock(page).locator("input").first()).toHaveValue(
        profile.nickname,
      );
    },
  },
  {
    name: "10-profile-03-saved",
    scenario: withGame,
    target: profileBlock,
    steps: async (page) => {
      await open(page);
      await expect(
        profileBlock(page).getByRole("button", { name: "Сохранить" }),
      ).toHaveCount(0);
      await profileBlock(page).getByPlaceholder("Ваш никнейм").fill("Пилот");
      await profileBlock(page)
        .getByRole("button", { name: "Сохранить", exact: true })
        .click();
      await expect(profileBlock(page)).toContainText("Профиль сохранён");
    },
  },
  {
    name: "10-profile-04-nickname-error",
    scenario: withGame,
    target: profileBlock,
    steps: async (page) => {
      await open(page);
      await profileBlock(page)
        .getByPlaceholder("Ваш никнейм")
        .fill("Никнейм длиннее тридцати двух символов подряд");
      await expect(
        profileBlock(page).getByRole("button", {
          name: "Сохранить",
          exact: true,
        }),
      ).toBeDisabled();
    },
  },
  {
    name: "10-profile-05-save-error",
    scenario: {
      ...withGame,
      fail: {
        set_profile:
          "Не удалось подписать профиль: срок доверенности ключа устройства истёк.",
      },
    },
    target: profileBlock,
    steps: async (page) => {
      await open(page);
      await expect(
        profileBlock(page).getByRole("button", { name: "Сохранить" }),
      ).toHaveCount(0);
      await profileBlock(page).getByPlaceholder("Ваш никнейм").fill("Пилот");
      await profileBlock(page)
        .getByRole("button", { name: "Сохранить", exact: true })
        .click();
      await expect(profileBlock(page)).toContainText("Не удалось подписать");
    },
  },
  {
    name: "10-profile-06-servers-no-games",
    target: browser,
    steps: async (page) => {
      await open(page);
      await expect(
        browser(page).getByLabel("Игра", { exact: true }),
      ).toBeDisabled();
    },
  },
  {
    name: "10-profile-07-servers-searching",
    scenario: { ...withGame, hang: ["servers_query"] },
    target: browser,
    steps: async (page) => {
      await open(page);
      await expect(browser(page)).toContainText("Ищем доступные серверы…");
    },
  },
  {
    name: "10-profile-08-servers-empty",
    scenario: { ...withGame, servers: [] },
    target: browser,
    steps: async (page) => {
      await open(page);
      await expect(browser(page).getByLabel("Игра", { exact: true })).toHaveText(
        "Все игры",
      );
      await expect(browser(page)).toContainText("Доступных серверов пока нет");
    },
  },
  {
    name: "10-profile-09-servers-list",
    mobile: true,
    scenario: withGame,
    target: browser,
    steps: async (page) => {
      await open(page);
      await expect(
        browser(page).getByRole("heading", { name: servers[1].name }),
      ).toBeVisible();
    },
  },
  {
    name: "10-profile-10-servers-error",
    scenario: {
      ...withGame,
      fail: { servers_query: "Сеть недоступна: DHT не ответила." },
    },
    target: browser,
    steps: async (page) => {
      await open(page);
      await expect(browser(page).getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "10-profile-11-server-joined",
    scenario: withGame,
    target: browser,
    steps: async (page) => {
      await open(page);
      await browser(page)
        .getByRole("button", { name: "Подключиться" })
        .first()
        .click();
      await expect(browser(page)).toContainText("Игра запускается");
    },
  },
  {
    name: "10-profile-12-server-join-error",
    scenario: {
      ...withGame,
      fail: {
        game_launch:
          "Для входа на сервер нужна подтверждённая лицензия этого аккаунта.",
      },
    },
    target: browser,
    steps: async (page) => {
      await open(page);
      await browser(page)
        .getByRole("button", { name: "Подключиться" })
        .first()
        .click();
      await expect(browser(page)).toContainText(
        "нужна подтверждённая лицензия",
      );
    },
  },
  {
    name: "10-profile-13-vip",
    scenario: {
      sharing: {
        installedGames: [SIGNAL, PASS],
        libraryGames: [
          libraryGames.signal,
          libraryGames.express,
          libraryGames.pass,
        ],
      },
      rate: 1.2337,
      support: {},
    },
    target: (page) => page.getByRole("dialog"),
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: /^VIP/ }).click();
      await expect(page.getByRole("dialog")).toContainText("не оформлен");
    },
  },
  {
    name: "10-profile-14-vip-active",
    scenario: {
      sharing: {
        installedGames: [SIGNAL, PASS],
        libraryGames: [libraryGames.signal, libraryGames.pass],
      },
      rate: 1.2337,
      support: {
        played: [
          { gameKey: SIGNAL, seconds: 9_000 },
          { gameKey: PASS, seconds: 2_700 },
        ],
        until: 2_000_000_000,
        end: 2_000_000_000,
        pot: "5000000000",
      },
    },
    target: (page) => page.getByRole("dialog"),
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: /^VIP/ }).click();
      await expect(page.getByRole("dialog")).toContainText("активен до");
      await expect(page.getByRole("dialog")).toContainText("К распределению");
    },
  },
]);
