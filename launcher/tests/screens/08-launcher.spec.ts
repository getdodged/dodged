import { expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import {
  LAUNCHER_RUNNING,
  launcherBuild,
  launcherDiff,
  launcherHistory,
  launcherUpdate,
  launcherVersion,
  launcherVersions,
} from "./fixtures";
import type { Scenario } from "./mock";
import { nav, shots } from "./stand";

// The page «Лаунчер»: `LauncherPage.tsx` («Работает сейчас», the history,
// the open-source tree), `LauncherHistory.tsx` (the steps), `LauncherStep.tsx`
// with `DiffView.tsx` and `BuildPanel.tsx` (an open step: the diff,
// «Что проверить», the dependencies and the reproducible build check).
// Without a history the versions the rule knows are the steps of the page.

const open = async (page: Page) => {
  await nav(page, "Лаунчер");
  await expect(page.getByRole("region", { name: "Исходники" })).toBeVisible();
};
const state = (
  name: string,
  update: api.LauncherUpdate,
  versions: Partial<api.LauncherVersions> = {},
  steps?: (page: Page) => Promise<void>,
  extra: Scenario = {},
) => ({
  name,
  scenario: {
    update,
    versions: launcherVersions(versions),
    ...extra,
  },
  steps: async (page: Page) => {
    await open(page);
    await steps?.(page);
  },
});

const LABEL = "лаунчер №4, релиз №2";
const nothing = launcherUpdate("nothing", "Новых версий лаунчера нет");
const offeredUpdate = launcherUpdate(
  "offered",
  "Есть новая версия лаунчера: откройте страницу «Лаунчер»",
);
const waiting = launcherVersion({
  offer: { state: "wait", left: 43_200 },
  conditions: {
    hold: 86_400,
    left: 43_200,
    keysOk: true,
    supportOk: true,
    sources: true,
    built: null,
  },
  text: "Осталось ждать 12 ч 00 мин после публикации",
});
const noSources = launcherVersion({
  offer: { state: "noSources" },
  conditions: {
    hold: 86_400,
    left: 10_800,
    keysOk: true,
    supportOk: null,
    sources: false,
    built: null,
  },
  text: "Ждём исходники",
});
const keysChanged = launcherVersion({
  offer: { state: "keysChanged" },
  conditions: {
    hold: 86_400,
    left: 0,
    keysOk: false,
    supportOk: true,
    sources: true,
    built: null,
  },
  text: "Ключи записи не совпадают с этой сборкой",
});
const offered = launcherVersion();
const installedVersion = launcherVersion({
  installed: true,
  manifest: LAUNCHER_RUNNING,
});

/** The history with the rule's answer about its proposal. */
const withHistory: Scenario = { history: launcherHistory, diff: launcherDiff };
const openStep = async (page: Page, tab?: string) => {
  await page
    .getByRole("button", { name: /^Открыть шаг/ })
    .first()
    .click();
  await expect(page.locator(".diff-file").first()).toBeVisible();
  if (tab) await page.getByRole("tab", { name: tab }).click();
};

shots("08-launcher", [
  state(
    "08-launcher-01-checking",
    launcherUpdate("checking", "Проверяем обновления лаунчера в TON…"),
    { checkedAt: null },
  ),
  state("08-launcher-02-nothing", nothing),
  state(
    "08-launcher-03-frozen",
    launcherUpdate(
      "pending",
      "Запись заморожена: версия не предлагается · лаунчер №4",
    ),
    {
      versions: [
        launcherVersion({
          offer: { state: "frozen" },
          text: "Запись заморожена: версия не предлагается",
        }),
      ],
    },
  ),
  state(
    "08-launcher-04-keys-changed",
    launcherUpdate(
      "pending",
      "Ключи записи не совпадают с этой сборкой · лаунчер №4",
    ),
    { versions: [keysChanged] },
  ),
  state(
    "08-launcher-05-waiting",
    launcherUpdate(
      "pending",
      "Осталось ждать 12 ч 00 мин после публикации · лаунчер №4",
    ),
    { versions: [waiting] },
  ),
  state(
    "08-launcher-06-no-sources",
    launcherUpdate("pending", "Ждём исходники · лаунчер №4"),
    { versions: [noSources] },
  ),
  state("08-launcher-07-offered", offeredUpdate, { versions: [offered] }),
  state(
    "08-launcher-08-history",
    nothing,
    { versions: [waiting] },
    async (page) => {
      await page.locator(".repo-others > summary").click();
    },
    withHistory,
  ),
  state(
    "08-launcher-09-install-refused",
    offeredUpdate,
    { versions: [offered] },
    async (page) => {
      await page.getByRole("button", { name: "Установить эту версию" }).click();
      await expect(
        page.getByRole("region", { name: "Исходники" }).getByRole("alert"),
      ).toBeVisible();
    },
    {
      ...withHistory,
      fail: {
        launcher_install:
          "Установка отменена: она не подтверждена в окне DODGED.",
      },
    },
  ),
  state(
    "08-launcher-10-not-installable",
    launcherUpdate("nothing", "Новых версий лаунчера нет", {
      installable: false,
      installed: null,
      running: null,
    }),
    {
      versions: [
        launcherVersion({
          offer: { state: "older" },
          text: "Релиз не новее работающей версии",
          problem: "Исходники релиза не получены: раздающих нет.",
        }),
      ],
    },
  ),
  state(
    "08-launcher-11-downloading",
    launcherUpdate("downloading", `Загружаем и проверяем версию: ${LABEL}…`),
    { versions: [launcherVersion()] },
  ),
  state(
    "08-launcher-12-ready",
    launcherUpdate(
      "ready",
      `Версия «${LABEL}» готова к перезапуску · без подписи Authenticode`,
      { previous: "версия из установщика" },
    ),
    { versions: [launcherVersion({ staged: true })] },
  ),
  state(
    "08-launcher-13-restart-refused",
    launcherUpdate(
      "ready",
      `Версия «${LABEL}» готова к перезапуску · без подписи Authenticode`,
      { previous: "версия из установщика" },
    ),
    { versions: [launcherVersion({ staged: true })] },
    async (page) => {
      const card = page.getByRole("region", { name: "Работает сейчас" });
      await card.getByRole("button", { name: "Перезапустить" }).click();
      await expect(card.getByRole("alert")).toBeVisible();
    },
    {
      fail: {
        launcher_restart:
          "запись лаунчера заморожена: перезапуск в новую версию отменён",
      },
    },
  ),
  state(
    "08-launcher-14-error",
    launcherUpdate(
      "error",
      "Ошибка обновления лаунчера: TON недоступен: свежее доказательство не получено",
    ),
    { checkedAt: 1_799_990_000 },
  ),
  state(
    "08-launcher-15-step-changes",
    nothing,
    { versions: [waiting] },
    (page) => openStep(page),
    withHistory,
  ),
  state(
    "08-launcher-16-step-flags",
    nothing,
    { versions: [waiting] },
    (page) => openStep(page, "Что проверить"),
    withHistory,
  ),
  state(
    "08-launcher-17-step-dependencies",
    nothing,
    { versions: [waiting] },
    (page) => openStep(page, "Зависимости"),
    withHistory,
  ),
  state(
    "08-launcher-18-step-build",
    nothing,
    { versions: [waiting] },
    (page) => openStep(page, "Сборка"),
    withHistory,
  ),
  state(
    "08-launcher-19-step-build-mismatch",
    nothing,
    { versions: [waiting] },
    async (page) => {
      await openStep(page, "Сборка");
      await page.getByRole("button", { name: "Сверить мою сборку…" }).click();
      await expect(page.locator(".build-files")).toBeVisible();
    },
    { ...withHistory, returns: { launcher_compare_build: launcherBuild } },
  ),
  {
    ...state(
      "08-launcher-20-step-narrow",
      nothing,
      { versions: [waiting] },
      (page) => openStep(page),
      withHistory,
    ),
    size: { width: 800, height: 900 },
  },
  state(
    "08-launcher-21-publisher-changed",
    launcherUpdate("nothing", "Новых версий лаунчера нет", {
      installed: LABEL,
      publisherChanged: 1_799_990_000,
    }),
    { versions: [installedVersion] },
  ),
]);
