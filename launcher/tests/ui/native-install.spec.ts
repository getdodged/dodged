import { test, expect, type Page } from "@playwright/test";
import type { AssetNotice, GameStatus, ReleaseOffer } from "../../src/api";

/** Fixture game 9 by its GameKey. */
const KEY9 = "09".repeat(32);

type Fixture = {
  states: Record<number, GameStatus>;
  calls: Array<{ command: string; args: Record<string, unknown> }>;
  failPrepare: boolean;
  cancelPicker: boolean;
  cancelledSource: boolean;
  pause: string | null;
  resume: (() => void) | null;
  licensePaid: boolean;
  licenseUnavailable: boolean;
  failStatus: string | null;
};

async function setup(
  page: Page,
  overrides: Partial<GameStatus> = {},
  options: {
    catalogNotice?: AssetNotice;
    uninstalled?: boolean;
    offline?: boolean;
    autoPrepare?: boolean;
    paid?: boolean;
    statusFails?: string;
  } = {},
) {
  await page.addInitScript(
    ({ overrides, options }) => {
      // A fixture game number as its GameKey (64 hex digits).
      const key = (n: number) => n.toString(16).padStart(2, "0").repeat(32);
      // And back: the fixture state of a GameKey argument.
      const id = (gameKey: unknown) =>
        parseInt(String(gameKey).slice(0, 2), 16);
      const game = (gameId: number, title: string) => ({
        gameKey: key(gameId),
        gameId,
        title,
        genres: ["Fixture"],
        price: options.paid ? "50000000" : "0",
        preview: null,
        page: null,
        assetNotice: gameId === 9 ? (options.catalogNotice ?? null) : null,
      });
      const games = [game(9, "Native fixture"), game(10, "Other fixture")];
      const initial: GameStatus = {
        kind: "native",
        phase: "sources",
        message: null,
        hasUpdate: false,
        canPlay: false,
        running: false,
        sources: [
          {
            id: "orig",
            product: "Orig",
            appId: 480,
            root: null,
            variant: null,
          },
        ],
        ...overrides,
      };
      const fixture: Fixture = {
        states: {
          9: initial,
          10: {
            ...initial,
            kind: "unknown",
            phase: "ready",
            sources: [],
          },
        },
        calls: [],
        failPrepare: false,
        cancelPicker: false,
        cancelledSource: false,
        pause: null,
        resume: null,
        licensePaid: false,
        licenseUnavailable: false,
        failStatus: options.statusFails ?? null,
      };
      let installedIds = options.uninstalled ? [] : [key(9), key(10)];
      let libraryList = options.uninstalled ? [] : [...games];
      const sharing = () => ({
        requested: false,
        active: false,
        backendReady: true,
        mode: "invisible",
        reachability: "open",
        peers: 0,
        error: null,
        downloads: [],
        installedGames: installedIds,
        installingGames: [],
        libraryGames: libraryList,
        updatingGames: [],
        availableUpdates: installedIds.filter(
          (installed) => fixture.states[id(installed)]?.update,
        ),
      });
      Object.assign(window, {
        isTauri: true,
        nativeFixture: fixture,
        __TAURI_INTERNALS__: {
          metadata: {
            currentWindow: { label: "main" },
            currentWebview: { label: "main" },
          },
          invoke: async (
            command: string,
            args: Record<string, unknown> = {},
          ) => {
            fixture.calls.push({ command, args });
            const state = fixture.states[id(args.gameKey)];
            const prior = state && structuredClone(state);
            if (
              command === "game_choose_source" ||
              command === "game_find_sources"
            )
              fixture.cancelledSource = false;
            if (fixture.pause === command) {
              fixture.pause = null;
              await new Promise<void>((resolve) => {
                fixture.resume = resolve;
              });
              fixture.resume = null;
            }
            // Simulate a response already in flight when cancellation arrived.
            if (command === "game_choose_source" && fixture.cancelledSource)
              return { ...prior, phase: "ready", canPlay: true };
            switch (command) {
              case "app_status":
                return {
                  error: null,
                  libraryPath: "C:\\fixture",
                  savesPath: "C:\\fixture",
                  appVersion: "fixture",
                };
              case "sharing_status":
              case "game_check_update":
              case "game_download":
                return sharing();
              case "game_update":
                state.update = null;
                state.hasUpdate = true;
                return structuredClone(state);
              case "release_choose":
                if (args.choice === "later" && state.update)
                  state.update.declined = true;
                return {};
              case "catalog_status":
              case "catalog_refresh":
              case "catalog_more":
                return {
                  state: "ready",
                  catalogHash: "ab".repeat(32),
                  games: options.offline ? [] : games,
                  error: null,
                };
              case "preferences_status":
                return { favorites: [], sharing: false };
              case "wallet_status":
                return {
                  exists: true,
                  authenticated: true,
                  backupConfirmed: true,
                  address: "UQ" + "a".repeat(46),
                  version: "v5r1",
                };
              case "wallet_balance":
                return {
                  balance: "0",
                  checkedAt: 1700000000,
                  source: "fixture",
                  verified: true,
                };
              case "game_license":
                if (fixture.licenseUnavailable)
                  throw new Error("TON недоступен");
                return {
                  paid: fixture.licensePaid,
                  licenseAddress: "fixture",
                };
              case "game_buy":
                return { hash: "ab".repeat(32) };
              case "plugin:window|is_maximized":
                return false;
              case "game_status":
                if (fixture.failStatus) throw fixture.failStatus;
                return prior;
              case "game_find_sources":
              case "game_choose_source":
                if (command === "game_choose_source" && fixture.cancelPicker)
                  return prior;
                const selected =
                  state.sources.find((source) => source.id === args.sourceId) ??
                  state.sources[0];
                selected.root =
                  command === "game_find_sources"
                    ? "C:\\Steam\\Orig"
                    : "D:\\Steam\\Orig";
                selected.variant = "fixture";
                state.phase = options.autoPrepare
                  ? "preparing"
                  : "readyToPrepare";
                return structuredClone(state);
              case "game_prepare":
                state.phase = fixture.failPrepare ? "error" : "preparing";
                state.message = fixture.failPrepare
                  ? "Не удалось подготовить файлы: тестовая ошибка"
                  : null;
                return structuredClone(state);
              case "game_cancel_prepare":
                fixture.cancelledSource = true;
                state.phase = "readyToPrepare";
                return structuredClone(state);
              case "game_launch":
                state.running = true;
                return structuredClone(state);
              case "game_stop":
                state.running = false;
                return structuredClone(state);
              case "game_uninstall":
                installedIds = installedIds.filter(
                  (installed) => installed !== args.gameKey,
                );
                libraryList = libraryList.filter(
                  (entry) => entry.gameKey !== args.gameKey,
                );
                fixture.states[id(args.gameKey)] = {
                  kind: "unknown",
                  phase: "downloading",
                  message: null,
                  hasUpdate: false,
                  canPlay: false,
                  running: false,
                  sources: [],
                  assetNotice: null,
                };
                return sharing();
              default:
                throw new Error("Unexpected fixture command: " + command);
            }
          },
        },
      });
    },
    { overrides, options },
  );
  await page.goto("/");
  if (options.offline)
    await page.getByRole("button", { name: "Библиотека", exact: true }).click();
  await page.getByRole("button", { name: "Подробнее: Native fixture" }).click();
  await expect(
    page.getByRole("heading", { name: "Native fixture", exact: true }),
  ).toBeVisible();
  if (overrides.kind !== "unknown" && !options.statusFails) {
    await expect(
      page.getByRole("region", { name: "Подготовка игры" }),
    ).toBeVisible();
  }
}

const notice: AssetNotice = {
  independentProject: true,
  sources: [
    {
      product: { provider: "steam", appId: 480 },
      title: "Orig",
      studio: "Студия оригинала",
    },
    {
      product: { provider: "steam-workshop", appId: 480, itemId: "123" },
      title: "Fixture Workshop pack",
    },
  ],
};

test("download explains peer waiting and reports only current transfer bytes", async ({
  page,
}) => {
  await setup(page, {
    phase: "downloading",
    message: "Ищем раздающих файлы игры",
    download: {
      files: 2,
      verifiedBytes: 1048576,
      totalBytes: 16777216,
      checking: false,
      waitingForPeers: true,
    },
  });
  const region = page.getByRole("region", { name: "Подготовка игры" });
  await expect(
    region.getByText("Ищем раздающих файлы игры", { exact: true }),
  ).toBeVisible();
  await expect(
    region.getByText("1,0 МиБ / 16,0 МиБ", { exact: true }),
  ).toBeVisible();
  await expect(
    region.getByText(
      "Загрузка продолжится автоматически, когда появится раздающий.",
      { exact: true },
    ),
  ).toBeVisible();
});

test("preparation shows its current stage, real counters and remaining time", async ({
  page,
}) => {
  await setup(page, {
    phase: "preparing",
    message: "Подготавливаем файлы игры…",
    gameMessage: "Звуки",
    sources: [],
    remainingSeconds: 485,
    progress: {
      phase: "preparing",
      label: "Звуки",
      completed: 40,
      total: 162,
      fromGame: true,
    },
  });
  const region = page.getByRole("region", { name: "Подготовка игры" });
  // Policy §1: the launcher's status and button are fixed phrases; the
  // preparer's label appears only inside "Сообщение игры".
  await expect(region.locator(".install-phase")).toHaveText("Установка");
  await expect(
    region.getByRole("button", { name: "Остановить", exact: true }),
  ).toBeVisible();
  await expect(
    region.getByRole("figure", { name: "Сообщение игры" }),
  ).toContainText("Звуки");
  await expect(
    region.getByRole("status").filter({ hasText: "Звуки" }),
  ).toHaveCount(0);
  // One line over the bar: the stage of the count and remaining time (ETA).
  await expect(
    region.getByText("41 / 162 · осталось 8 мин", { exact: true }),
  ).toBeVisible();
  await expect(region.getByRole("progressbar")).toHaveAttribute(
    "aria-valuenow",
    "40",
  );
  await page.setViewportSize({ width: 390, height: 900 });
  await expect(region).toBeVisible();
  expect(
    await region.evaluate(
      (element) => element.scrollWidth <= element.clientWidth,
    ),
  ).toBe(true);
  await page.screenshot({
    path: "test-results/install-progress-390.png",
    fullPage: true,
  });
  await page.evaluate(() => {
    const fixture = (window as unknown as { nativeFixture: Fixture })
      .nativeFixture;
    fixture.states[9].message = "Проверяем целостность подготовленных файлов";
    fixture.states[9].remainingSeconds = null;
    fixture.states[9].progress = {
      phase: "verifying",
      label: "Проверяем целостность подготовленных файлов",
      completed: 0,
      total: null,
    };
  });
  await expect(region.locator(".install-phase")).toHaveText(
    "Проверка файлов на диске",
  );
  await expect(region.getByRole("progressbar")).not.toHaveAttribute(
    "aria-valuenow",
  );
  await expect(region).not.toContainText("осталось");
});

test("a paid game can be bought right away and starts downloading automatically", async ({
  page,
}) => {
  await setup(
    page,
    { kind: "unknown", phase: "downloading", sources: [] },
    { paid: true, uninstalled: true },
  );
  await expect(
    page.getByText("Для запуска нужна лицензия этого аккаунта.", { exact: false }),
  ).toBeVisible();
  const buy = page.getByRole("button", { name: "Купить игру", exact: true });
  await expect(buy).toBeEnabled();
  await expect(
    page.getByRole("button", { name: "Установить", exact: true }),
  ).toHaveCount(0);
  await buy.click();
  await expect(
    page.getByText("Покупка отправлена в сеть TON.", { exact: false }),
  ).toBeVisible();
  const cmds = await page.evaluate(() =>
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.calls.map(
      (c) => c.command,
    ),
  );
  expect(cmds).toContain("game_buy");
  expect(cmds).toContain("game_download");
});

test("paid game purchase stays pending until its receipt is proven", async ({
  page,
}) => {
  await setup(
    page,
    { phase: "ready", canPlay: true, sources: [] },
    { paid: true },
  );
  await expect(
    page.getByText("Для запуска нужна лицензия этого аккаунта.", {
      exact: false,
    }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Купить игру", exact: true })
    .click();
  await expect(
    page.getByText("Покупка отправлена в сеть TON.", { exact: false }),
  ).toBeVisible();
  await expect(
    page.getByText("Лицензия подтверждена."),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Купить игру", exact: true }),
  ).toHaveCount(0);
  await page.evaluate(() => {
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.licensePaid = true;
  });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-refresh")));
  await expect(
    page.getByText("Лицензия подтверждена."),
  ).toBeVisible();
  const purchases = await page.evaluate(() =>
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.calls.filter((c) => c.command === "game_buy"),
  );
  expect(purchases).toHaveLength(1);
  expect(purchases[0].args).toEqual({ gameKey: KEY9 });
});

test("an unavailable receipt is not shown as an unpaid license", async ({
  page,
}) => {
  await setup(
    page,
    { phase: "ready", canPlay: true, sources: [] },
    { paid: true },
  );
  await page.evaluate(() => {
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.licenseUnavailable = true;
  });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-refresh")));
  await expect(page.getByRole("alert")).toContainText("TON недоступен");
  await expect(
    page.getByText("Не удалось проверить лицензию."),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Купить игру", exact: true }),
  ).toHaveCount(0);
});

for (const action of ["check", "buy"] as const) {
  test(`a late license ${action} cannot mark another game's card paid or pending`, async ({
    page,
  }) => {
    await setup(
      page,
      { phase: "ready", canPlay: true, sources: [] },
      { paid: true },
    );
    await expect(
      page.getByRole("button", { name: "Купить игру", exact: true }),
    ).toBeEnabled();
    const command = action === "check" ? "game_license" : "game_buy";
    await page.evaluate((command) => {
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.pause =
        command;
    }, command);
    if (action === "check") {
      // No button: a read of the licence starts by itself.
      await page.evaluate(() =>
        window.dispatchEvent(new Event("dodged-refresh")),
      );
    } else {
      await page
        .getByRole("button", { name: "Купить игру", exact: true })
        .click();
    }
    await expect
      .poll(() =>
        page.evaluate(() =>
          Boolean(
            (window as unknown as { nativeFixture: Fixture }).nativeFixture
              .resume,
          ),
        ),
      )
      .toBe(true);
    await page.getByRole("button", { name: "Назад", exact: true }).click();
    await page
      .getByRole("button", { name: "Подробнее: Other fixture" })
      .click();
    await expect(
      page.getByRole("button", { name: "Купить игру", exact: true }),
    ).toBeEnabled();
    await page.evaluate(() => {
      const fixture = (window as unknown as { nativeFixture: Fixture })
        .nativeFixture;
      fixture.licensePaid = true;
      fixture.resume?.();
    });
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            (window as unknown as { nativeFixture: Fixture }).nativeFixture
              .resume === null,
        ),
      )
      .toBe(true);
    await expect(
      page.getByText("Лицензия подтверждена."),
    ).toHaveCount(0);
    await expect(
      page.getByText("Покупка отправлена в сеть TON.", {
        exact: false,
      }),
    ).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Купить игру", exact: true }),
    ).toBeEnabled();
  });
}

test("original sources and independence are visible before installation", async ({
  page,
}) => {
  await setup(
    page,
    { kind: "unknown", phase: "downloading", sources: [], assetNotice: null },
    { catalogNotice: notice, uninstalled: true },
  );
  const attribution = page.getByRole("region", { name: "Источники ресурсов" });
  await expect(attribution).toContainText("Orig");
  await expect(attribution).toContainText("Студия оригинала");
  await expect(attribution).toContainText("Fixture Workshop pack");
  await expect(attribution).toContainText("Дополнение Steam Workshop");
  await expect(attribution).toContainText("не связан");
  await expect(attribution).toContainText(
    "не является их официальным продуктом",
  );
  await expect(
    page.getByText("Для скачивания и запуска платная лицензия не нужна.", {
      exact: true,
    }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Установить", exact: true }),
  ).toBeEnabled();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) =>
        [
          "game_download",
          "game_update",
          "game_choose_source",
          "game_find_sources",
          "game_prepare",
        ].includes(call.command),
      ),
    ),
  ).toEqual([]);
});

test("verified release attribution replaces catalog text without inventing affiliation", async ({
  page,
}) => {
  await setup(
    page,
    {
      assetNotice: {
        independentProject: false,
        sources: [
          {
            product: { provider: "steam", appId: 480 },
            title: "<img src=x onerror=alert(1)>",
            studio: "Actual source studio",
          },
        ],
      },
    },
    { catalogNotice: notice },
  );
  const attribution = page.getByRole("region", { name: "Источники ресурсов" });
  await expect(attribution).toContainText("<img src=x onerror=alert(1)>");
  await expect(attribution.locator("img")).toHaveCount(0);
  await expect(attribution).not.toContainText("Независимый проект");
  await expect(attribution).not.toContainText("не связан");
  await expect(attribution).not.toContainText("Fixture Workshop pack");
});

test("original notice survives offline library and disappears on another game", async ({
  page,
}) => {
  await setup(
    page,
    { assetNotice: null },
    { catalogNotice: notice, offline: true },
  );
  await expect(
    page.getByRole("region", { name: "Источники ресурсов" }),
  ).toContainText("Orig");
  await page.getByRole("button", { name: "Назад", exact: true }).click();
  await page.getByRole("button", { name: "Подробнее: Other fixture" }).click();
  await expect(
    page.getByRole("region", { name: "Источники ресурсов" }),
  ).toHaveCount(0);
});

test("choosing the missing original advances preparation without another command", async ({
  page,
}) => {
  await setup(page, { assetNotice: notice }, { autoPrepare: true });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await panel
    .getByRole("button", { name: "Указать папку Orig", exact: true })
    .click();
  await expect(
    panel.getByRole("button", { name: "Остановить", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_prepare"),
    ),
  ).toEqual([]);
  await page.evaluate(() =>
    Object.assign(
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.states[9],
      {
        phase: "ready",
        canPlay: true,
      },
    ),
  );
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toBeEnabled();
});

test("native sources can be discovered, rebound and a cancelled picker keeps the binding", async ({
  page,
}) => {
  await setup(page);
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(
    panel.getByRole("button", { name: "Установить", exact: true }),
  ).toBeDisabled();
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toHaveCount(0);
  await panel.getByRole("button", { name: "Найти в Steam" }).click();
  await expect(panel).toContainText("C:\\Steam\\Orig");
  await expect(
    panel.getByRole("button", { name: "Установить", exact: true }),
  ).toBeEnabled();
  await panel
    .getByRole("button", { name: "Выбрать другую папку Orig" })
    .click();
  await expect(panel).toContainText("D:\\Steam\\Orig");
  await page.evaluate(() => {
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.cancelPicker = true;
  });
  await panel
    .getByRole("button", { name: "Выбрать другую папку Orig" })
    .click();
  await expect(panel).toContainText("D:\\Steam\\Orig");
  const args = await page.evaluate(() =>
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.calls
      .filter((c) => c.command === "game_choose_source")
      .map((c) => c.args),
  );
  expect(args).toEqual([
    { gameKey: KEY9, sourceId: "orig" },
    { gameKey: KEY9, sourceId: "orig" },
  ]);
});

test("native preparation exposes error, retry, cancel and ready launch", async ({
  page,
}) => {
  await setup(page);
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await panel.getByRole("button", { name: "Найти в Steam" }).click();
  await page.evaluate(() => {
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.failPrepare = true;
  });
  await panel.getByRole("button", { name: "Установить", exact: true }).click();
  await expect(panel).toContainText("тестовая ошибка");
  await page.evaluate(() => {
    (
      window as unknown as { nativeFixture: Fixture }
    ).nativeFixture.failPrepare = false;
  });
  await panel.getByRole("button", { name: "Повторить установку" }).click();
  await expect(
    panel.getByRole("button", { name: "Выбрать другую папку Orig" }),
  ).toBeDisabled();
  await panel.getByRole("button", { name: "Остановить", exact: true }).click();
  await expect(
    panel.getByRole("button", { name: "Установить", exact: true }),
  ).toBeEnabled();
  await panel.getByRole("button", { name: "Установить", exact: true }).click();
  await page.evaluate(() => {
    Object.assign(
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.states[9],
      { phase: "ready", canPlay: true },
    );
  });
  await panel.getByRole("button", { name: "Играть", exact: true }).click();
  await expect(
    panel.getByRole("button", { name: "Остановить игру" }),
  ).toBeVisible();
  await panel.getByRole("button", { name: "Остановить игру" }).click();
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toBeEnabled();
});

test("launch validation shows progress and stays cancellable before the game starts", async ({
  page,
}) => {
  await setup(page, {
    phase: "launching",
    message: "Проверяем файлы и запускаем игру…",
    running: true,
    canPlay: false,
  });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(panel).toContainText("Запуск…");
  await expect(panel.getByRole("progressbar")).toBeVisible();
  await expect(
    panel.getByRole("button", { name: "Найти в Steam" }),
  ).toBeDisabled();
  await panel.getByRole("button", { name: "Отменить запуск" }).click();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_stop"),
    ),
  ).toEqual([{ command: "game_stop", args: { gameKey: KEY9 } }]);
});

test("a game crash offers launch retry and file verification without a preparation error", async ({
  page,
}) => {
  await setup(page, {
    phase: "launchError",
    message: "Игра завершилась с ошибкой: exit code: 0xc0000005",
    gameMessage: "DODGED: обновите лаунчер и введите seed-фразу",
    canPlay: true,
    sources: [
      {
        id: "orig",
        product: "Orig",
        appId: 480,
        root: "\\\\?\\C:\\Steam\\Orig",
        variant: "fixture",
      },
    ],
  });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(panel).toContainText("Ошибка запуска");
  await expect(panel).not.toContainText("Ошибка установки");
  await expect(panel.getByRole("alert")).toContainText("0xc0000005");
  // The game's log tail is framed apart from the launcher's error.
  await expect(panel.getByRole("alert")).not.toContainText("seed");
  await expect(
    panel.getByRole("figure", { name: "Сообщение игры" }),
  ).toContainText("обновите лаунчер");
  await expect(panel.locator(".original-game-path")).toHaveText(
    "C:\\Steam\\Orig",
  );
  await expect(
    panel.getByRole("button", { name: "Повторить установку" }),
  ).toHaveCount(0);
  await panel.getByRole("button", { name: "Повторить запуск" }).click();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_prepare"),
    ),
  ).toEqual([]);
  await panel.getByRole("button", { name: "Остановить игру" }).click();
  await panel.getByRole("button", { name: "Проверить файлы" }).click();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_prepare"),
    ),
  ).toEqual([{ command: "game_prepare", args: { gameKey: KEY9 } }]);
});

test("a missing Workshop source can be selected separately from the original game", async ({
  page,
}) => {
  await setup(page, {
    sources: [
      {
        id: "orig",
        product: "Orig",
        appId: 480,
        root: "C:\\Steam\\Orig",
        variant: "fixture",
      },
      {
        id: "bbp",
        product: "BaseBuildingPlus",
        appId: 480,
        root: null,
        variant: null,
      },
    ],
  });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await panel
    .getByRole("button", { name: "Указать папку BaseBuildingPlus" })
    .click();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter(
        (call) => call.command === "game_choose_source",
      ),
    ),
  ).toEqual([
    { command: "game_choose_source", args: { gameKey: KEY9, sourceId: "bbp" } },
  ]);
  await expect(
    panel.getByText("C:\\Steam\\Orig", { exact: true }),
  ).toBeVisible();
  await expect(
    panel.getByRole("button", { name: "Указать папку BaseBuildingPlus" }),
  ).toHaveCount(0);
});

test("launch stays hidden while an active update waits for originals", async ({
  page,
}) => {
  await setup(page);
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toHaveCount(0);
  await page.evaluate(() => {
    Object.assign(
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.states[9],
      { canPlay: true, hasUpdate: true },
    );
  });
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toHaveCount(0);
  await expect(panel).not.toContainText("доступна установленная версия");
});

test("launch stays hidden while an unknown-kind update is downloading", async ({
  page,
}) => {
  await setup(page, {
    kind: "unknown",
    sources: [],
    phase: "downloading",
    hasUpdate: true,
    canPlay: true,
  });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(panel).not.toContainText("доступна установленная версия");
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toHaveCount(0);
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_launch"),
    ),
  ).toEqual([]);
});

test("a running native release stays stoppable after a release of an unknown kind becomes current", async ({
  page,
}) => {
  await setup(page, {
    kind: "unknown",
    sources: [],
    phase: "running",
    hasUpdate: false,
    canPlay: false,
    running: true,
  });
  await page.getByRole("button", { name: "Остановить игру" }).click();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter((call) => call.command === "game_stop"),
    ),
  ).toEqual([{ command: "game_stop", args: { gameKey: KEY9 } }]);
  await expect(
    page.getByRole("button", { name: "Остановить игру" }),
  ).toHaveCount(0);
});

test("native stale poll cannot overwrite a newer folder action", async ({
  page,
}) => {
  await setup(page);
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.pause =
      "game_status";
  });
  await expect
    .poll(() =>
      page.evaluate(() =>
        Boolean(
          (window as unknown as { nativeFixture: Fixture }).nativeFixture
            .resume,
        ),
      ),
    )
    .toBe(true);
  await panel
    .getByRole("button", { name: "Указать папку Orig", exact: true })
    .click();
  await expect(panel).toContainText("D:\\Steam\\Orig");
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.resume?.();
  });
  await expect(
    panel.getByRole("button", { name: "Установить", exact: true }),
  ).toBeEnabled();
  await expect(panel).toContainText("D:\\Steam\\Orig");
});

test("native delayed folder result is discarded after leaving its card", async ({
  page,
}) => {
  await setup(page);
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.pause =
      "game_choose_source";
  });
  await page
    .getByRole("button", { name: "Указать папку Orig", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(() =>
        Boolean(
          (window as unknown as { nativeFixture: Fixture }).nativeFixture
            .resume,
        ),
      ),
    )
    .toBe(true);
  await page.getByRole("button", { name: "Назад", exact: true }).click();
  await page.getByRole("button", { name: "Подробнее: Other fixture" }).click();
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.resume?.();
  });
  await expect(page.locator(".game-page h1")).toHaveText("Other fixture");
  await expect(
    page.getByRole("region", { name: "Подготовка игры" }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Запуск отключён" }),
  ).toBeDisabled();
});

test("native long source validation stays cancellable while its request is pending", async ({
  page,
}) => {
  await setup(page);
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.pause =
      "game_choose_source";
  });
  await panel
    .getByRole("button", { name: "Указать папку Orig", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(() =>
        Boolean(
          (window as unknown as { nativeFixture: Fixture }).nativeFixture
            .resume,
        ),
      ),
    )
    .toBe(true);
  await page.evaluate(() => {
    Object.assign(
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.states[9],
      { phase: "preparing", message: "Проверяем оригинальные файлы…" },
    );
  });
  const cancel = panel.getByRole("button", { name: "Остановить", exact: true });
  await expect(cancel).toBeEnabled();
  await cancel.click();
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.resume?.();
  });
  await expect(
    panel.getByRole("button", { name: "Указать папку Orig", exact: true }),
  ).toBeEnabled();
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toHaveCount(0);
});

test("uninstalling a native game immediately clears its preparation panel without restarting download", async ({
  page,
}) => {
  await setup(page, { phase: "ready", canPlay: true, sources: [] });
  await expect(
    page.getByRole("region", { name: "Подготовка игры" }),
  ).toBeVisible();
  await page.evaluate(() => {
    const fixture = (window as unknown as { nativeFixture: Fixture })
      .nativeFixture;
    fixture.calls.length = 0;
  });
  await page.locator(".game-uninstall").click();
  await page.getByRole("dialog").locator(".danger-button").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(
    page.getByRole("region", { name: "Подготовка игры" }),
  ).toHaveCount(0);
  await expect(page.locator(".game-uninstall")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Установить", exact: true }),
  ).toBeEnabled();
  expect(
    await page.evaluate(() =>
      (
        window as unknown as { nativeFixture: Fixture }
      ).nativeFixture.calls.filter(
        (call) =>
          call.command === "game_download" || call.command === "game_update",
      ),
    ),
  ).toEqual([]);
});

test("launch stays disabled during download, verification, byte installation, and active update", async ({
  page,
}) => {
  await setup(page, {
    phase: "downloading",
    canPlay: true,
    sources: [],
    download: {
      files: 1,
      checking: false,
      waitingForPeers: false,
      totalBytes: 16 * 1024 * 1024,
      verifiedBytes: 2 * 1024 * 1024,
      peers: 1,
      bytesPerSecond: 1024 * 1024,
      remainingSeconds: 14,
    },
  });
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  await expect(
    panel.getByText("2,0 МиБ / 16,0 МиБ · 1,0 МиБ/с · осталось 14 с", {
      exact: true,
    }),
  ).toBeVisible();
  const play = panel.getByRole("button", { name: "Играть", exact: true });
  await expect(play).toHaveCount(0);

  await page.evaluate(() => {
    const f = (window as unknown as { nativeFixture: Fixture }).nativeFixture;
    f.states[9] = {
      ...f.states[9],
      phase: "preparing",
      canPlay: true,
      download: undefined,
      remainingSeconds: 480,
      progress: {
        phase: "verifying",
        label: "Проверка файлов на диске…",
        completed: 4 * 1024 * 1024,
        total: 16 * 1024 * 1024,
        fromGame: false,
      },
    };
  });
  await expect(panel.locator(".install-phase")).toHaveText(
    "Проверка файлов на диске",
  );
  await expect(
    panel.getByText("4,0 МиБ / 16,0 МиБ · осталось 8 мин", { exact: true }),
  ).toBeVisible();
  await expect(panel).toContainText("повторная загрузка не идёт");
  await expect(play).toHaveCount(0);

  await page.evaluate(() => {
    const f = (window as unknown as { nativeFixture: Fixture }).nativeFixture;
    f.states[9] = {
      ...f.states[9],
      phase: "preparing",
      canPlay: true,
      download: undefined,
      remainingSeconds: 180,
      progress: {
        phase: "installing",
        label: "Распаковка файлов на диск…",
        completed: 8 * 1024 * 1024,
        total: 16 * 1024 * 1024,
        fromGame: false,
      },
    };
  });
  await expect(panel.locator(".install-phase")).toHaveText(
    "Распаковка на диск",
  );
  await expect(
    panel.getByText("8,0 МиБ / 16,0 МиБ · осталось 3 мин", { exact: true }),
  ).toBeVisible();
  await expect(panel).toContainText(
    "Загрузка из сети завершена — файлы распаковываются на диск.",
  );
  await expect(play).toHaveCount(0);

  await page.evaluate(() => {
    const f = (window as unknown as { nativeFixture: Fixture }).nativeFixture;
    f.states[9] = {
      ...f.states[9],
      phase: "downloading",
      canPlay: true,
      hasUpdate: true,
      download: {
        files: 1,
        checking: false,
        waitingForPeers: false,
        totalBytes: 4 * 1024 * 1024,
        verifiedBytes: 1 * 1024 * 1024,
        peers: 1,
      },
      progress: undefined,
    };
  });
  await expect(play).toHaveCount(0);
  await expect(panel).not.toContainText(
    "Пока обновление готовится, доступна установленная версия.",
  );

  await page.evaluate(() => {
    const f = (window as unknown as { nativeFixture: Fixture }).nativeFixture;
    f.states[9] = {
      ...f.states[9],
      phase: "ready",
      canPlay: true,
      hasUpdate: false,
      download: undefined,
      progress: undefined,
    };
  });
  await expect(play).toBeEnabled();
});

// Owner's decision 11.11 (policy §2): nothing of a game changes without the
// player's click. A newer release is only offered.
const offered: ReleaseOffer = {
  releaseId: 7,
  publishedAt: 1_780_000_000,
  gate: { state: "enable" },
  message: null,
  declined: false,
};
const installedWith = (update: ReleaseOffer): Partial<GameStatus> => ({
  phase: "ready",
  canPlay: true,
  sources: [],
  update,
});
/** The calls that would change the game or answer the offer. */
const acted = (page: Page) =>
  page.evaluate(() =>
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.calls
      .filter((call) =>
        [
          "game_update",
          "game_download",
          "release_choose",
          "game_prepare",
          "game_launch",
        ].includes(call.command),
      )
      .map((call) => [call.command, call.args.choice ?? null]),
  );

test("an offered update starts only by «Обновить»; «Не сейчас» is kept and the installed release still runs", async ({
  page,
}) => {
  await setup(page, installedWith(offered));
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  const offer = panel.getByLabel("Обновление игры");
  await expect(offer).toContainText("Доступно обновление");
  await expect(offer).toContainText("Релиз №7");
  // The page was opened and polled: the record was only read.
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          (
            window as unknown as { nativeFixture: Fixture }
          ).nativeFixture.calls.filter((call) => call.command === "game_status")
            .length,
      ),
    )
    .toBeGreaterThan(2);
  expect(await acted(page)).toEqual([]);
  expect(
    await page.evaluate(() =>
      (window as unknown as { nativeFixture: Fixture }).nativeFixture.calls
        .filter((call) => call.command === "game_check_update")
        .map((call) => call.args),
    ),
  ).toEqual([{ gameKey: KEY9 }]);
  // «Не сейчас» leaves one quiet line for this release.
  await offer.getByRole("button", { name: "Не сейчас" }).click();
  await expect(offer).toHaveText("Релиз №7 · Обновить");
  await expect(panel.getByRole("button", { name: "Не сейчас" })).toHaveCount(0);
  expect(await acted(page)).toEqual([["release_choose", "later"]]);
  // The installed release is played without the update.
  await panel.getByRole("button", { name: "Играть", exact: true }).click();
  await expect(
    panel.getByRole("button", { name: "Остановить игру" }),
  ).toBeEnabled();
  await panel.getByRole("button", { name: "Остановить игру" }).click();
  // The quiet line still updates, by the click alone.
  await offer.getByRole("button", { name: "Обновить" }).click();
  await expect(offer).toHaveCount(0);
  expect(await acted(page)).toEqual([
    ["release_choose", "later"],
    ["game_launch", null],
    ["game_update", null],
  ]);
});

// Owner's decision 15.11: no hold. A release published a minute ago is
// offered with the same «Обновить», which updates at once without a warning.
test("a release published a minute ago is updated by «Обновить» at once", async ({
  page,
}) => {
  await setup(
    page,
    installedWith({
      ...offered,
      publishedAt: Math.floor(Date.now() / 1000) - 60,
    }),
  );
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  const offer = panel.getByLabel("Обновление игры");
  await expect(offer).toContainText("Доступно обновление");
  await expect(offer).toContainText("Релиз №7");
  await expect(offer).not.toContainText("раньше срока");
  await expect(offer).not.toContainText("выдержк");
  await offer.getByRole("button", { name: "Обновить", exact: true }).click();
  await expect(offer).toHaveCount(0);
  expect(await acted(page)).toEqual([["game_update", null]]);
});

test("a frozen record offers no update button and the installed release still runs", async ({
  page,
}) => {
  await setup(
    page,
    installedWith({ ...offered, gate: { state: "frozen" }, message: "…" }),
  );
  const panel = page.getByRole("region", { name: "Подготовка игры" });
  const offer = panel.getByLabel("Обновление игры");
  await expect(offer).toContainText("запись заморожена");
  await expect(offer.getByRole("button")).toHaveCount(0);
  await expect(
    panel.getByRole("button", { name: "Играть", exact: true }),
  ).toBeEnabled();
});

// A failed status read is shown even before the first status, and it goes
// away with the next successful read (audit UI4).
test("a failed status read is shown and cleared by the next read", async ({
  page,
}) => {
  await setup(page, {}, { statusFails: "Состояние игры не прочитано" });
  const alert = page.getByRole("alert").filter({
    hasText: "Состояние игры не прочитано",
  });
  await expect(alert).toBeVisible();
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.failStatus =
      null;
  });
  await expect(
    page.getByRole("region", { name: "Подготовка игры" }),
  ).toBeVisible();
  await expect(alert).toHaveCount(0);
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.failStatus =
      "Опрос оборвался";
  });
  const later = page.getByRole("alert").filter({ hasText: "Опрос оборвался" });
  await expect(later).toBeVisible();
  await page.evaluate(() => {
    (window as unknown as { nativeFixture: Fixture }).nativeFixture.failStatus =
      null;
  });
  await expect(later).toHaveCount(0);
});
