import { expect, type Page } from "@playwright/test";
import {
  EXPRESS,
  launcherUpdate,
  launcherVersion,
  launcherVersions,
  profile,
  showcase,
  SIGNAL,
} from "./fixtures";
import type { Scenario } from "./mock";
import { shots } from "./stand";

// The shell around every page: `App.tsx` (side menu, top bar, error banner,
// footer), `Titlebar.tsx`, `EarnPanel.tsx` (`EarnButton`) and the footer
// line of `LauncherUpdate.tsx`. Shots are the window as it is, without
// growing it to the page.

const home = async (page: Page) => {
  await expect(page.locator(".game-tile").first()).toBeVisible();
};
const footer = (text: string) => async (page: Page) => {
  await home(page);
  const line = page.locator(".launcher-update-line");
  await expect(line).toContainText(text);
  await line.scrollIntoViewIfNeeded();
};
const base: Scenario = { catalog: showcase };
const ready = launcherUpdate(
  "ready",
  "Версия «лаунчер №4, релиз №2» готова к перезапуску · без подписи Authenticode",
);

shots("14-shell", [
  {
    name: "14-shell-01-window",
    viewport: true,
    scenario: base,
    steps: home,
  },
  {
    name: "14-shell-02-profile-and-sharing",
    viewport: true,
    scenario: {
      ...base,
      profile,
      preferences: { favorites: [SIGNAL, EXPRESS], sharing: true },
      sharing: { requested: true, active: true, mode: "public", peers: 8 },
    },
    steps: async (page) => {
      await home(page);
      await expect(
        page.getByRole("button", { name: "Открыть аккаунт" }),
      ).toContainText(profile.nickname);
    },
  },
  {
    name: "14-shell-03-sharing-waiting",
    viewport: true,
    scenario: {
      ...base,
      preferences: { favorites: [], sharing: true },
      sharing: {
        requested: true,
        active: false,
        backendReady: false,
        mode: "unknown",
        reachability: "unknown",
      },
    },
    steps: async (page) => {
      await home(page);
      await expect(
        page.getByRole("switch", { name: "Раздавать", exact: true }),
      ).toContainText("Ожидание сети");
    },
  },
  {
    name: "14-shell-04-error-banner",
    viewport: true,
    scenario: {
      ...base,
      view: {
        error:
          "Папка библиотеки недоступна: C:\\Users\\player\\AppData\\Local\\DODGED\\library. Проверьте диск и перезапустите лаунчер.",
      },
    },
    steps: async (page) => {
      await home(page);
      await expect(page.getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "14-shell-05-footer-ready",
    viewport: true,
    scenario: { ...base, update: ready },
    steps: footer("готова к перезапуску"),
  },
  {
    name: "14-shell-06-footer-restart-refused",
    viewport: true,
    scenario: {
      ...base,
      update: ready,
      fail: {
        launcher_restart:
          "запись лаунчера заморожена: перезапуск в новую версию отменён",
      },
    },
    steps: async (page) => {
      await footer("готова к перезапуску")(page);
      await page
        .locator(".launcher-update-line")
        .getByRole("button", { name: "Перезапустить" })
        .click();
      await expect(page.locator(".launcher-update-line")).toContainText(
        "запись лаунчера заморожена",
      );
    },
  },
  {
    name: "14-shell-07-footer-offered",
    viewport: true,
    scenario: {
      ...base,
      update: launcherUpdate(
        "offered",
        "Есть новая версия лаунчера: откройте страницу «Лаунчер»",
      ),
      versions: launcherVersions({
        versions: [launcherVersion()],
      }),
    },
    steps: footer("Есть новая версия"),
  },
  {
    name: "14-shell-09-keyboard-focus",
    viewport: true,
    keepFocus: true,
    scenario: base,
    steps: async (page) => {
      await home(page);
      // The fourth stop of the keyboard: a page of the side menu.
      for (let stop = 0; stop < 4; stop += 1) await page.keyboard.press("Tab");
    },
  },
  {
    name: "14-shell-10-forced-colors",
    viewport: true,
    forcedColors: true,
    scenario: base,
    steps: home,
  },
  {
    name: "14-shell-11-titlebar-error",
    viewport: true,
    scenario: {
      ...base,
      fail: { "plugin:window|minimize": "window is not available" },
    },
    steps: async (page) => {
      await home(page);
      await page
        .getByRole("button", { name: "Свернуть окно", exact: true })
        .click();
      await expect(
        page.locator(".window-drag-area").getByRole("alert"),
      ).toBeVisible();
    },
  },
  {
    name: "14-shell-12-window-800x620",
    viewport: true,
    size: { width: 800, height: 620 },
    scenario: base,
    steps: home,
  },
  {
    name: "14-shell-13-window-1920x1080",
    viewport: true,
    size: { width: 1920, height: 1080 },
    scenario: base,
    steps: home,
  },
  {
    name: "14-shell-14-window-390",
    viewport: true,
    size: { width: 390, height: 844 },
    scenario: base,
    steps: home,
  },
  {
    name: "14-shell-15-browser-preview",
    viewport: true,
    // Without the backend there are no games: the showcase never loads, so
    // its skeleton stays and no status line is shown.
    scenario: { desktop: false },
    steps: async (page) => {
      await expect(
        page.locator('section.shelf[aria-busy="true"]'),
      ).toBeVisible();
      await expect(page.locator(".catalog-status")).toHaveCount(0);
    },
  },
  {
    name: "14-shell-16-titlebar-maximized",
    viewport: true,
    scenario: base,
    steps: async (page) => {
      await home(page);
      await page
        .getByRole("button", { name: "Развернуть окно", exact: true })
        .click();
      await expect(
        page.getByRole("button", { name: "Восстановить окно", exact: true }),
      ).toBeVisible();
    },
  },
]);
