import { expect, type Page } from "@playwright/test";
import {
  CONSENT_BEFORE_PREPARER,
  download,
  EXPRESS,
  installStatus,
  libraryGames,
  passScenario,
  readyScenario,
  releaseOffer,
  releaseView,
  showcase,
  SIGNAL,
  sourceFound,
  workshopMissing,
  allAlarms,
  ORPHAN,
  PASS,
} from "./fixtures";
import type { Scenario } from "./mock";
import { nav, openGame, region, shots } from "./stand";

// The page of a game: `GameDetails.tsx` with `GameLicense.tsx` (paid
// licence), `NetworkGameInstall.tsx` (the phases of an installation and the
// offer of an update), `GameAssetNotice.tsx`, `GameLabels.tsx` and
// `ReleasePanel.tsx`.

const panel = (page: Page) => region(page, "Подготовка игры");
const phase = (text: string) => async (page: Page) => {
  await openGame(page, "Туманный перевал");
  await expect(panel(page).locator(".install-phase")).toHaveText(text);
};

const base: Scenario = { catalog: showcase };
const signalInstalled: Scenario = {
  catalog: showcase,
  sharing: {
    installedGames: [SIGNAL],
    libraryGames: [libraryGames.signal],
  },
};
/** A paid game is bought after its files are downloaded. */
const paid = (extra: Scenario = {}, downloaded = true): Scenario => ({
  catalog: showcase,
  license: { [EXPRESS]: false },
  sharing: downloaded
    ? { installedGames: [EXPRESS], libraryGames: [libraryGames.express] }
    : {},
  ...extra,
});
const offer = (page: Page) => page.getByLabel("Обновление игры");
/** The licence block has no name of its own: it is read on the game page. */
const licence = (page: Page) => page.locator(".game-page");

shots("04-game", [
  // --- A network game before and after its installation ---
  {
    name: "04-game-03-ton-free",
    scenario: base,
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(
        page.getByRole("button", { name: "Установить", exact: true }),
      ).toBeEnabled();
    },
  },
  {
    name: "04-game-04-ton-installing",
    scenario: {
      ...base,
      sharing: { downloads: [download(1, SIGNAL, { verifiedBytes: 1024 })] },
      // The progress of the download stands under the button (§11).
      install: {
        [SIGNAL]: installStatus({
          kind: "unknown",
          phase: "downloading",
          sources: [],
          assetNotice: null,
          message: "Скачиваем файлы игры",
          download: {
            files: 2,
            verifiedBytes: 293_601_280,
            totalBytes: 734_003_200,
            checking: false,
            waitingForPeers: false,
          },
        }),
      },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(
        page.getByRole("button", { name: "Пауза" }),
      ).toBeEnabled();
    },
  },
  {
    name: "04-game-05-ton-price-unknown",
    scenario: {
      catalog: {
        ...showcase,
        games: [
          { ...showcase.games[0], price: null },
          ...showcase.games.slice(1),
        ],
      },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(page.locator(".game-price")).toHaveText("Цена уточняется");
    },
  },
  {
    name: "04-game-06-ton-error",
    scenario: {
      ...base,
      install: {
        [SIGNAL]: installStatus({
          kind: "unknown",
          phase: "error",
          sources: [],
          assetNotice: null,
          message:
            "Не удалось проверить описание игры. Удалите игру и загрузите её заново. manifest: хеш не совпал с записью",
        }),
      },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(page.locator(".game-uninstall")).toBeVisible();
    },
  },
  {
    name: "04-game-07-installed-launch-off",
    scenario: signalInstalled,
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(
        page.getByRole("button", { name: "Запуск отключён" }),
      ).toBeDisabled();
    },
  },
  {
    name: "04-game-08-update-unfinished",
    scenario: {
      ...signalInstalled,
      sharing: { ...signalInstalled.sharing, updatingGames: [SIGNAL] },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(
        page.getByRole("button", { name: "Продолжить обновление" }),
      ).toBeVisible();
    },
  },
  {
    name: "04-game-09-updating",
    scenario: {
      ...signalInstalled,
      sharing: {
        ...signalInstalled.sharing,
        updatingGames: [SIGNAL],
        downloads: [download(1, SIGNAL, { verifiedBytes: 293_601_280 })],
      },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(page.locator(".game-page [role=status]")).toContainText(
        "Обновляется 40 %",
      );
    },
  },
  {
    name: "04-game-10-update-failed",
    scenario: {
      ...signalInstalled,
      sharing: {
        ...signalInstalled.sharing,
        updatingGames: [SIGNAL],
        downloads: [
          download(1, SIGNAL, {
            state: "failed",
            error: "Раздающие не найдены",
          }),
        ],
      },
    },
    steps: async (page) => {
      await openGame(page, "Сигнал");
      await expect(
        page.getByRole("button", { name: "Повторить обновление" }),
      ).toBeVisible();
    },
  },
  // --- A paid licence ---
  {
    name: "04-game-11-paid-checking",
    scenario: paid({ hang: ["game_license"] }),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await expect(licence(page)).toContainText("Проверяем лицензию…");
    },
  },
  {
    name: "04-game-12-paid-unlicensed",
    mobile: true,
    scenario: paid(),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await expect(
        page.getByRole("button", { name: "Купить игру" }),
      ).toBeEnabled();
    },
  },
  {
    name: "04-game-13-paid-buying",
    scenario: paid({ hang: ["game_buy"] }),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await page.getByRole("button", { name: "Купить игру" }).click();
      await expect(
        page.getByRole("button", { name: "Ожидаем подтверждения…" }),
      ).toBeDisabled();
    },
  },
  {
    name: "04-game-14-paid-sent",
    scenario: paid(),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await page.getByRole("button", { name: "Купить игру" }).click();
      await expect(licence(page)).toContainText("Покупка отправлена");
    },
  },
  {
    name: "04-game-15-paid-licensed",
    scenario: paid({ license: { [EXPRESS]: true } }),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await expect(licence(page)).toContainText("подтверждена");
    },
  },
  {
    name: "04-game-16-paid-unavailable",
    scenario: paid({
      fail: {
        game_license:
          "TON недоступен: свежее доказательство не получено. Проверьте сеть.",
      },
    }),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await expect(licence(page).getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "04-game-17-paid-refused",
    scenario: paid({
      fail: {
        game_buy: "Оплата отменена: она не подтверждена в окне лаунчера.",
      },
    }),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await page.getByRole("button", { name: "Купить игру" }).click();
      await expect(licence(page).getByRole("alert")).toBeVisible();
    },
  },
  // --- Installation of a game with originals, phase by phase ---
  {
    name: "04-game-18-downloading",
    scenario: passScenario({
      phase: "downloading",
      message: "Ищем раздающих файлы игры",
      download: {
        files: 2,
        verifiedBytes: 293_601_280,
        totalBytes: 734_003_200,
        checking: false,
        waitingForPeers: true,
      },
    }),
    steps: phase("Загрузка"),
  },
  {
    name: "04-game-19-sources",
    scenario: passScenario({ phase: "sources" }),
    steps: phase("Нужны исходные файлы"),
  },
  {
    name: "04-game-20-sources-workshop",
    scenario: passScenario({
      phase: "sources",
      sources: [sourceFound, workshopMissing],
    }),
    steps: phase("Нужны исходные файлы"),
  },
  {
    name: "04-game-21-sources-checking",
    scenario: passScenario(
      { phase: "sources", message: "Ищем и проверяем оригинальные файлы…" },
      false,
      { hang: ["game_find_sources"] },
    ),
    steps: async (page) => {
      await phase("Нужны исходные файлы")(page);
      await panel(page).getByRole("button", { name: "Найти в Steam" }).click();
      await expect(panel(page).getByRole("progressbar")).toBeVisible();
    },
  },
  {
    name: "04-game-22-ready-to-prepare",
    mobile: true,
    scenario: passScenario({
      phase: "readyToPrepare",
      sources: [sourceFound],
      message: CONSENT_BEFORE_PREPARER,
    }),
    steps: phase("Готово к установке"),
  },
  {
    name: "04-game-23-consent-refused",
    scenario: passScenario(
      {
        phase: "readyToPrepare",
        sources: [sourceFound],
        message: CONSENT_BEFORE_PREPARER,
      },
      false,
      {
        fail: { game_prepare: "Отменено: права игры не подтверждены." },
      },
    ),
    steps: async (page) => {
      await phase("Готово к установке")(page);
      await panel(page)
        .getByRole("button", { name: "Установить" })
        .click();
      await expect(panel(page).getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "04-game-24-held",
    scenario: passScenario({
      phase: "held",
      sources: [sourceFound],
      message: "Проверяем релиз в TON…",
    }),
    steps: phase("Релиз на проверке"),
  },
  {
    name: "04-game-25-preparing",
    mobile: true,
    scenario: passScenario({
      phase: "preparing",
      sources: [sourceFound],
      message: "Подготавливаем файлы игры…",
      gameMessage: "Конвертация звуков: sounds/ambient/forest_night_03.ogg",
      elapsedSeconds: 125,
      progress: {
        phase: "preparing",
        label: "Звуки",
        completed: 40,
        total: 162,
        fromGame: true,
      },
    }),
    steps: phase("Установка"),
  },
  {
    name: "04-game-26-preparing-uncounted",
    scenario: passScenario({
      phase: "preparing",
      sources: [sourceFound],
      message: null,
      elapsedSeconds: 7,
      progress: {
        phase: "verifying",
        label: "Проверка результата",
        completed: 0,
        total: null,
      },
    }),
    steps: phase("Проверка файлов"),
  },
  {
    name: "04-game-27-prepare-error",
    scenario: passScenario({
      phase: "error",
      sources: [sourceFound],
      message:
        "Не удалось подготовить файлы: программа подготовки завершилась с кодом 3.",
      gameMessage: "ERROR: texture atlas 14 is missing in the original files",
      progress: {
        phase: "preparing",
        label: "Подготовка игровых данных",
        completed: 12,
        total: 162,
      },
    }),
    steps: phase("Ошибка установки"),
  },
  {
    name: "04-game-28-ready",
    scenario: passScenario(
      { phase: "ready", canPlay: true, sources: [sourceFound] },
      true,
    ),
    steps: phase("Готово"),
  },
  {
    name: "04-game-29-launching",
    scenario: passScenario(
      {
        phase: "launching",
        running: true,
        sources: [sourceFound],
        message: "Проверяем файлы и запускаем игру…",
      },
      true,
    ),
    steps: phase("Запуск…"),
  },
  {
    name: "04-game-30-running",
    scenario: passScenario(
      {
        phase: "running",
        running: true,
        cpuPercent: 37,
        sources: [sourceFound],
      },
      true,
      { sharing: { gameProcessAlive: true } },
    ),
    steps: phase("Запущена"),
  },
  {
    name: "04-game-31-launch-error",
    scenario: passScenario(
      {
        phase: "launchError",
        canPlay: true,
        sources: [sourceFound],
        message: "Игра завершилась с ошибкой: exit code: 0xc0000005",
        gameMessage:
          "Лаунчер: обновите лаунчер и введите seed-фразу в это окно, чтобы продолжить",
      },
      true,
    ),
    steps: phase("Ошибка запуска"),
  },
  {
    name: "04-game-32-update-playable",
    scenario: passScenario(
      {
        phase: "sources",
        canPlay: true,
        hasUpdate: true,
        sources: [sourceFound, workshopMissing],
      },
      true,
    ),
    steps: phase("Нужны исходные файлы"),
  },
  // --- Notices around the installation ---
  {
    name: "04-game-33-asset-notice",
    scenario: passScenario({ phase: "sources" }),
    target: (page) => region(page, "Источники ресурсов"),
    steps: phase("Нужны исходные файлы"),
  },
  {
    name: "04-game-34-labels",
    scenario: base,
    target: (page) => region(page, "Метки кураторов"),
    steps: async (page) => {
      await openGame(page, "Сигнал: переиздание");
      await expect(region(page, "Метки кураторов")).toContainText(
        "Копия игры №11",
      );
      await expect(region(page, "Метки кураторов")).toContainText(
        "Flagged — Куратор Север",
      );
    },
  },
  {
    name: "04-game-36-with-updates",
    mobile: true,
    scenario: passScenario(
      {
        phase: "ready",
        canPlay: true,
        sources: [sourceFound],
        hasUpdate: true,
      },
      true,
      {
        release: {
          [PASS]: releaseView({ alarms: allAlarms.slice(0, 2) }),
        },
      },
    ),
    steps: async (page) => {
      await phase("Готово")(page);
      await expect(region(page, "Обновления игры")).toBeVisible();
    },
  },
  // --- A game only the install journal remembers ---
  {
    name: "04-game-37-library-only",
    scenario: { sharing: { installedGames: [ORPHAN] } },
    steps: async (page) => {
      await nav(page, "Библиотека");
      await openGame(page, `Игра ${ORPHAN.slice(0, 8)}…`);
      await expect(page.locator(".game-uninstall")).toBeVisible();
    },
  },
  // --- An update is only offered: «Обновить» or «Не сейчас» ---
  {
    name: "04-game-38-update-offer",
    mobile: true,
    scenario: readyScenario({ update: releaseOffer() }),
    steps: async (page) => {
      await phase("Готово")(page);
      await expect(offer(page)).toContainText("Релиз №3");
      await expect(
        offer(page).getByRole("button", { name: "Не сейчас" }),
      ).toBeVisible();
    },
  },
  {
    name: "04-game-39-update-offer-declined",
    scenario: readyScenario({ update: releaseOffer({ declined: true }) }),
    target: panel,
    steps: async (page) => {
      await phase("Готово")(page);
      await expect(
        offer(page).getByRole("button", { name: "Обновить", exact: true }),
      ).toBeVisible();
    },
  },
  {
    name: "04-game-41-update-offer-frozen",
    scenario: readyScenario({
      update: releaseOffer({ gate: { state: "frozen" } }),
    }),
    target: panel,
    steps: async (page) => {
      await phase("Готово")(page);
      await expect(offer(page)).toContainText("запись заморожена");
    },
  },
  {
    name: "04-game-42-paid-before-download",
    scenario: paid({}, false),
    steps: async (page) => {
      await openGame(page, "Полуночный экспресс");
      await expect(
        page.getByRole("button", { name: "Купить игру" }),
      ).toBeVisible();
    },
  },
]);
