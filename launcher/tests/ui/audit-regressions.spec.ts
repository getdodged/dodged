import { test, expect, type Page } from "@playwright/test";
import { card, download, installStatus } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  patchMock,
  replaceAnswers,
  type MockControl,
} from "../screens/mock";

/** Fixture game 9 by its GameKey. */
const KEY9 = "09".repeat(32);
const ADDRESS = "UQ" + "a".repeat(46);
const game9 = card(KEY9, 9, "Installed fixture", { genres: ["Fixture"] });
const library9 = {
  gameKey: KEY9,
  title: game9.title,
  genre: game9.genres.join(" · "),
  price: game9.price,
  assetNotice: null,
};
/** The catalogue that replaces the loading one: game 9 is not in it. */
const otherCatalog = {
  state: "ready" as const,
  error: null,
  games: [card("0a".repeat(32), 10, "Other catalog fixture")],
};

// The shared mock: never accesses a real wallet, catalog or installed game.
async function setup(
  page: Page,
  downloads = false,
  libraryOnly = false,
  legacy = false,
  pending = false,
) {
  const installedGames = downloads || pending ? [] : [KEY9];
  await installMock(page, {
    wallet: { address: ADDRESS },
    balance: {
      balance: "1230000000",
      checkedAt: 1700000000,
      source: "fixture",
    },
    catalog: libraryOnly
      ? { state: "empty", error: null, games: [] }
      : { state: "loading", error: null, games: [game9] },
    sharing: {
      peers: 1,
      // Two objects of the game: one failed, the other still downloads.
      downloads: downloads
        ? [
            download(1, KEY9, {
              blake3: "ef".repeat(32),
              state: "failed",
              error: "fixture failure",
              totalBytes: 4096,
              peers: 0,
            }),
            download(2, KEY9, {
              blake3: "cd".repeat(32),
              totalBytes: 4096,
              peers: 0,
            }),
          ]
        : [],
      installedGames,
      libraryGames:
        legacy || !(pending || installedGames.length) ? [] : [library9],
    },
    license: { [KEY9]: true },
    install: pending
      ? {
          [KEY9]: installStatus({
            assetNotice: null,
            sources: [
              {
                id: "original",
                product: "Original fixture",
                appId: 123,
                root: null,
                variant: null,
              },
            ],
          }),
        }
      : {},
    // No managed installation, except the game that waits for its original.
    fail: pending ? {} : { game_status: "No managed fixture" },
    clipboard: "ok",
  });
  // `state.rejectRemoval`: the next removal fails after the journal is saved.
  await replaceAnswers(
    page,
    (mock) => {
      const remove = mock.handlers.game_uninstall;
      mock.handlers.game_uninstall = (args) => {
        const answer = remove(args);
        if (mock.state.rejectRemoval) {
          mock.state.rejectRemoval = false;
          throw "fixture pack is busy after journal save";
        }
        return answer;
      };
    },
    null,
  );
  await page.goto("/");
}

type Download = { state: string; verifiedBytes: number; installing: boolean };
/** Changes the second object of the queue between two polls. */
const changeOtherPack = (page: Page, change: Partial<Download>) =>
  page.evaluate((change) => {
    const { state } = (window as unknown as { screens: MockControl }).screens;
    Object.assign(
      (state.sharing as { downloads: Download[] }).downloads[1],
      change,
    );
  }, change);

test("network removal keeps its confirmed target when a successful catalog replacement arrives", async ({
  page,
}) => {
  await setup(page);
  await page.locator('.cover-button[aria-label$="Installed fixture"]').click();
  await page.locator(".game-uninstall").click();
  await expect(page.getByRole("dialog")).toContainText("Installed fixture");
  await patchMock(page, { catalog: otherCatalog });
  await expect(page.locator(".game-uninstall")).toHaveCount(1);
  await expect(page.getByRole("dialog")).toContainText("Installed fixture");
  await page.getByRole("dialog").locator(".danger-button").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await callsOf(page, "game_uninstall")).toEqual([{ gameKey: KEY9 }]);
});

test("installed card survives catalogue removal and remains removable", async ({
  page,
}) => {
  await setup(page);
  await patchMock(page, { catalog: otherCatalog });
  await expect(
    page.locator('.cover-button[aria-label$="Other catalog fixture"]'),
  ).toBeVisible();
  await expect(
    page.locator('.cover-button[aria-label$="Installed fixture"]'),
  ).toHaveCount(0);
  await page.locator("nav .nav-item").nth(1).click();
  await page.locator('.cover-button[aria-label$="Installed fixture"]').click();
  await page.locator(".game-uninstall").click();
  await page.getByRole("dialog").locator(".danger-button").click();
  await expect
    .poll(() => callsOf(page, "game_uninstall"))
    .toEqual([{ gameKey: KEY9 }]);
});

test("cold startup uses persistent library metadata without a catalogue", async ({
  page,
}) => {
  await setup(page, false, true);
  await page.reload();
  await page.locator("nav .nav-item").nth(1).click();
  await page.locator('.cover-button[aria-label$="Installed fixture"]').click();
  await expect(page.locator(".game-uninstall")).toBeVisible();
});

test("downloaded game waiting for originals stays in the library after an offline restart", async ({
  page,
}) => {
  await setup(page, false, true, false, true);
  await page.reload();
  await page.locator("nav .nav-item").nth(1).click();
  const tile = page
    .locator(".game-tile")
    .filter({ hasText: "Installed fixture" });
  await expect(tile).toBeVisible();
  await tile.locator(".tile-title").click();
  await expect(
    page
      .getByRole("status")
      .filter({ hasText: "Нужны исходные файлы" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", {
      name: "Указать папку Original fixture",
      exact: true,
    }),
  ).toBeEnabled();
});

test("legacy installed id stays manageable when metadata is missing", async ({
  page,
}) => {
  await setup(page, false, true, true);
  await page.locator("nav .nav-item").nth(1).click();
  await page.locator('.cover-button[aria-label$="Игра 09090909…"]').click();
  await expect(page.locator(".game-uninstall")).toBeVisible();
  await expect(
    page.getByText("Цена уточняется", { exact: true }),
  ).toBeVisible();
});

test("retrying a partial native removal removes the same network game", async ({
  page,
}) => {
  await setup(page);
  await page.locator('.cover-button[aria-label$="Installed fixture"]').click();
  await page.locator(".game-uninstall").click();
  await page.evaluate(() => {
    (
      window as unknown as { screens: MockControl }
    ).screens.state.rejectRemoval = true;
  });
  await page.getByRole("dialog").locator(".danger-button").click();
  await expect(page.getByRole("dialog")).toContainText(
    "fixture pack is busy after journal save",
  );
  await expect(page.locator(".game-uninstall")).toHaveCount(0);
  await page.getByRole("dialog").locator(".danger-button").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await callsOf(page, "game_uninstall")).toEqual([
    { gameKey: KEY9 },
    { gameKey: KEY9 },
  ]);
});

test("completed download remains cancellable while local verification releases its file pin", async ({
  page,
}) => {
  await setup(page, true);
  await changeOtherPack(page, {
    state: "completed",
    verifiedBytes: 4096,
    installing: true,
  });
  await page.locator("nav .nav-item").nth(2).click();
  // One row per game: both objects of the fixture game are in it.
  const row = page.locator(".network-download-row");
  await expect(row).toHaveCount(1);
  await expect(row).toContainText("Проверка скачанных файлов на диске…");
  await expect(row.getByRole("progressbar")).not.toHaveAttribute(
    "aria-valuenow",
  );
  await row
    .getByRole("button", { name: "Отменить установку", exact: true })
    .click();
  // The object under verification is the one cancelled. While the
  // verification still holds its file the retry waits and says why.
  await expect(row).toContainText("Ошибка");
  // The retry is not offered while it waits; one line says why.
  const retry = row.getByRole("button", { name: "Повторить", exact: true });
  await expect(retry).toHaveCount(0);
  await expect(row).toContainText(
    "после завершения или отмены остальных загрузок этой игры",
  );
  await changeOtherPack(page, { installing: false });
  await expect(retry).toBeEnabled();
  await expect(row).not.toContainText(
    "после завершения или отмены остальных загрузок этой игры",
  );
  expect(await callsOf(page, "download_cancel")).toEqual([{ requestId: 2 }]);
});

test("retry of a failed object waits for the other objects of the game and becomes available after completion", async ({
  page,
}) => {
  await setup(page, true);
  await page.locator("nav .nav-item").nth(2).click();
  const row = page.locator(".network-download-row");
  await expect(row).toHaveCount(1);
  // One object failed, the other still downloads: the row of the known
  // game is a download with the failure named, and there is nothing to
  // retry yet.
  const retry = row.getByRole("button", { name: "Повторить", exact: true });
  await expect(row).toContainText("Installed fixture");
  await expect(row).toContainText("Загрузка");
  await expect(row).toContainText("fixture failure");
  await expect(retry).toHaveCount(0);
  await changeOtherPack(page, { state: "completed", verifiedBytes: 4096 });
  await expect(row).toContainText("Ошибка");
  await expect(retry).toBeEnabled();
  await retry.click();
  await expect
    .poll(async () => (await callsOf(page, "game_download")).length)
    .toBe(1);
});

test("wallet shows its funding address before a balance read and copies that address", async ({
  page,
}) => {
  await setup(page);
  await page.locator("nav .nav-item").nth(3).click();
  const card = page.locator(".wallet-card");
  // The build has one network: the card names none.
  await expect(card.locator("h2 .tag")).toHaveCount(0);
  await expect(card.locator(".wallet-address code")).toHaveText(ADDRESS);
  await card.getByRole("button", { name: "Скопировать адрес аккаунта" }).click();
  expect(
    await page.evaluate(
      () => (window as unknown as { screens: MockControl }).screens.copied,
    ),
  ).toEqual([ADDRESS]);
  // No button: the balance reads itself.
  await expect(card.locator(".wallet-amount")).toContainText("1,23");
  await expect(card.locator("h2 .tag")).toHaveCount(0);
});

test("downloads page reports verifying and installing progress from installingGames before completed", async ({
  page,
}) => {
  await setup(page, true);
  await page.evaluate((key9) => {
    const sharing = (window as unknown as { screens: MockControl }).screens
      .state.sharing as {
      downloads: Array<Record<string, unknown>>;
      installingGames: Array<Record<string, unknown>>;
    };
    sharing.downloads = [
      {
        ...sharing.downloads[1],
        state: "completed",
        verifiedBytes: 4096,
        installing: false,
      },
    ];
    sharing.installingGames = [
      {
        gameKey: key9,
        phase: "verifying",
        completed: 0,
        total: null,
        message: "Проверка скачанных файлов на диске…",
      },
    ];
  }, KEY9);
  await page.locator("nav .nav-item").nth(2).click();
  const row = page.locator(".network-download-row");
  await expect(row).toHaveCount(1);
  await expect(row).toContainText("Проверка скачанных файлов на диске…");
  await expect(row.locator(".network-download-state")).not.toContainText(
    "Готово",
  );
  const totals = page.getByLabel("Итоги загрузок");
  await expect(
    totals.locator(".metric", { hasText: "Идут" }).locator("strong"),
  ).toHaveText("1");
  await expect(
    totals.locator(".metric", { hasText: "Готово" }).locator("strong"),
  ).toHaveText("0");

  await page.evaluate((key9) => {
    const sharing = (window as unknown as { screens: MockControl }).screens
      .state.sharing as {
      installingGames: Array<Record<string, unknown>>;
    };
    sharing.installingGames = [
      {
        gameKey: key9,
        phase: "installing",
        completed: 2 * 1024 * 1024,
        total: 4 * 1024 * 1024,
        message: "Установка файлов…",
      },
    ];
  }, KEY9);
  await expect(row).toContainText("Установка файлов…");
  await expect(row).toContainText("2,0 МиБ / 4,0 МиБ");
  await expect(row.locator(".network-download-state")).toContainText("50 %");
  await expect(
    totals.locator(".metric", { hasText: "Идут" }).locator("strong"),
  ).toHaveText("1");
  await expect(
    totals.locator(".metric", { hasText: "Готово" }).locator("strong"),
  ).toHaveText("0");

  await page.evaluate(() => {
    const sharing = (window as unknown as { screens: MockControl }).screens
      .state.sharing as {
      installingGames: Array<Record<string, unknown>>;
    };
    sharing.installingGames = [];
  });
  await expect(row.locator(".network-download-state")).toHaveText("Готово");
  await expect(
    totals.locator(".metric", { hasText: "Идут" }).locator("strong"),
  ).toHaveText("0");
  await expect(
    totals.locator(".metric", { hasText: "Готово" }).locator("strong"),
  ).toHaveText("1");
});

test("paused and installing library tiles hide duplicate controls and downloads cancel targets the paused entry", async ({
  page,
}) => {
  const pausedQueue = [
    download(101, KEY9, {
      blake3: "ef".repeat(32),
      state: "failed",
      error: "Старая ошибка",
      verifiedBytes: 0,
      totalBytes: 1024,
    }),
    download(102, KEY9, {
      state: "paused",
      verifiedBytes: 512,
      totalBytes: 2048,
    }),
  ];
  await installMock(page, {
    wallet: { address: ADDRESS },
    catalog: { state: "ready", error: null, games: [game9] },
    preferences: { favorites: [KEY9] },
    sharing: {
      peers: 1,
      libraryGames: [library9],
      downloads: pausedQueue,
    },
  });
  await page.goto("/");
  await page.locator("nav .nav-item").nth(1).click();
  const tile = page.locator(".lib-tile", { hasText: game9.title });
  await expect(tile.getByRole("button", { name: "Продолжить" })).toHaveCount(1);

  await page.evaluate((key9) => {
    const sharing = (window as unknown as { screens: MockControl }).screens
      .state.sharing as {
      downloads: Array<Record<string, unknown>>;
      installingGames: Array<Record<string, unknown>>;
    };
    sharing.downloads = [
      { ...sharing.downloads[1], state: "completed", verifiedBytes: 2048, installing: false },
    ];
    sharing.installingGames = [
      {
        gameKey: key9,
        phase: "installing",
        completed: 512,
        total: 2048,
        message: "Установка файлов…",
      },
    ];
  }, KEY9);
  await expect(tile.getByRole("progressbar")).toBeVisible();
  await expect(tile.locator('button[aria-label^="Пауза:"]')).toHaveCount(0);

  await page.evaluate((queue) => {
    const sharing = (window as unknown as { screens: MockControl }).screens
      .state.sharing as {
      downloads: unknown[];
      installingGames: unknown[];
    };
    sharing.downloads = queue;
    sharing.installingGames = [];
  }, pausedQueue);
  await page.locator("nav .nav-item").nth(2).click();
  const row = page.locator(".network-download-row", { hasText: game9.title });
  await row.getByRole("button", { name: "Отменить", exact: true }).click();
  expect(await callsOf(page, "download_cancel")).toEqual([{ requestId: 102 }]);
});
