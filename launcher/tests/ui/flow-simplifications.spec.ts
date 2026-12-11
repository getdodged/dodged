import { expect, test } from "@playwright/test";
import { card, tag } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";

const GAME = "ab".repeat(32);
const GAME2 = "cd".repeat(32);
const CURATOR = "e1".repeat(32);
const LAUNCHER_REC = "11".repeat(32);
const WALLET = "kQ" + "W".repeat(46);

test("launcher offered update hides chrome when autoUpdate is on, and offers 1-click install when off", async ({
  page,
}) => {
  await installMock(page, {
    update: {
      state: "offered",
      message: "Доступно обновление DODGED 0.2.0",
      installable: true,
      installed: "версия из установщика",
      previous: null,
      running: null,
      publisherChanged: null,
      autoUpdate: true,
      offeredRecord: LAUNCHER_REC,
      offeredVersion: "0.2.0",
    },
  });
  await page.goto("/");
  await expect(page.locator("footer .launcher-update-line")).toHaveCount(0);
  await expect(
    page.locator(".dock-item", { hasText: "Лаунчер" }).locator(".nav-badge"),
  ).toHaveCount(0);

  // With autoUpdate off, footer shows direct 1-click «Обновить до 0.2.0».
  await replaceAnswers(
    page,
    (mock, { LAUNCHER_REC }) => {
      mock.handlers.launcher_update_status = () => ({
        state: "offered",
        message: "Доступно обновление DODGED 0.2.0",
        installable: true,
        installed: "версия из установщика",
        previous: null,
        autoUpdate: false,
        offeredRecord: LAUNCHER_REC,
        offeredVersion: "0.2.0",
      });
    },
    { LAUNCHER_REC },
  );
  await page.goto("/");
  const btn = page
    .locator("footer .launcher-update-line")
    .getByRole("button", { name: "Обновить до 0.2.0" });
  await expect(btn).toBeVisible();
  await btn.click();
  expect(await callsOf(page, "launcher_install")).toEqual([
    { gameKey: LAUNCHER_REC },
  ]);
});

test("library tiles support 1-click play, stop, update, and open card on alarmed update", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME, 1, "Чистая игра", { price: "0" }),
        card(GAME2, 2, "Игра с тревогой", { price: "0" }),
      ],
      fresh: [],
      freshMore: false,
      curators: [],
    },
    sharing: {
      installedGames: [GAME, GAME2],
      availableUpdates: [GAME, GAME2],
      alarmedGames: [GAME2],
      runningGame: null,
      libraryGames: [
        {
          gameKey: GAME,
          title: "Чистая игра",
          genre: "Экшен",
          price: "0",
          openSource: false,
        },
        {
          gameKey: GAME2,
          title: "Игра с тревогой",
          genre: "Экшен",
          price: "0",
          openSource: false,
        },
      ],
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Библиотека", exact: true }).first().click();

  // Updating a clean game triggers game_update directly without opening GameDetails.
  const cleanTile = page.locator(".lib-tile", { hasText: "Чистая игра" });
  await cleanTile.getByRole("button", { name: "Обновить" }).click();
  expect(await callsOf(page, "game_update")).toEqual([{ gameKey: GAME }]);
  await expect(page.locator(".game-page")).toHaveCount(0);

  // Updating an alarmed game opens its GameDetails page instead of blind update.
  const alarmedTile = page.locator(".lib-tile", {
    hasText: "Игра с тревогой",
  });
  await alarmedTile.getByRole("button", { name: "Обновить" }).click();
  await expect(page.locator(".game-page h1")).toHaveText("Игра с тревогой");
  expect(await callsOf(page, "game_update")).toEqual([{ gameKey: GAME }]);

  // Installed game without update launches directly; running game shows «Остановить».
  await page.getByRole("button", { name: "Назад" }).click();
  await replaceAnswers(
    page,
    (mock, { GAME }) => {
      let running: string | null = null;
      const base = mock.handlers.sharing_status;
      mock.handlers.sharing_status = (a) => ({
        ...(base(a) as Record<string, unknown>),
        availableUpdates: [],
        alarmedGames: [],
        runningGame: running,
      });
      mock.handlers.game_launch = (a) => {
        running = String(a.gameKey);
        return {
          gameKey: GAME,
          kind: "native",
          phase: "running",
          running: true,
          canPlay: true,
          sources: [],
        };
      };
      mock.handlers.game_stop = () => {
        running = null;
        return {
          gameKey: GAME,
          kind: "native",
          phase: "ready",
          running: false,
          canPlay: true,
          sources: [],
        };
      };
    },
    { GAME },
  );
  await page.goto("/");
  await page.getByRole("button", { name: "Библиотека", exact: true }).first().click();
  await cleanTile.getByRole("button", { name: "Играть" }).click();
  expect(await callsOf(page, "game_launch")).toEqual([
    { gameKey: GAME, connectServer: null },
  ]);
  await expect(cleanTile.getByRole("button", { name: "Остановить" })).toBeVisible();
  await cleanTile.getByRole("button", { name: "Остановить" }).click();
  expect(await callsOf(page, "game_stop")).toEqual([{ gameKey: GAME }]);
});

test("low balance on buy shows top-up button; board subscribed button toggles unsubscribe; settings offers 1-click account seeder wallet", async ({
  page,
}) => {
  await installMock(page, {
    wallet: { address: WALLET },
    catalog: {
      state: "ready",
      error: null,
      games: [card(GAME, 5, "Платная игра", { price: "5000000000" })],
      fresh: [],
      freshMore: false,
      curators: [
        {
          gameKey: CURATOR,
          link: `dodged://-3/${CURATOR}`,
          gameId: 7,
          tag: tag(7, CURATOR),
          title: "Куратор дня",
          state: "ready",
          error: null,
          frozen: false,
          picks: 1,
          labels: 0,
        },
      ],
      board: [
        {
          gameKey: CURATOR,
          link: `dodged://-3/${CURATOR}`,
          gameId: 7,
          tag: tag(7, CURATOR),
          title: "Куратор дня",
          state: "ready",
          error: null,
          frozen: false,
          picks: 1,
          labels: 0,
          games: ["Платная игра"],
          until: 1_900_000_000,
          picked: [GAME],
        },
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock) => {
      mock.handlers.game_license = () => ({ paid: false, voted: false });
      mock.handlers.game_buy = () => {
        throw "На кошельке недостаточно средств для оплаты: пополните баланс.";
      };
    },
    {},
  );
  await page.goto("/");

  // 1. Clicking «Подписан» on Curator Board directly unsubscribes.
  const curatorCard = page.locator(".curator-card", { hasText: "Куратор дня" });
  await curatorCard.getByRole("button", { name: "Подписан" }).click();
  expect(await callsOf(page, "catalog_unsubscribe")).toEqual([
    { gameKey: CURATOR },
  ]);

  // 2. Low balance on paid game shows inline «Пополнить кошелёк» leading to Wallet.
  await page.getByRole("button", { name: "Подробнее: Платная игра" }).click();
  await page.getByRole("button", { name: "Купить игру", exact: true }).click();
  const topUp = page.getByRole("button", { name: "Пополнить кошелёк" });
  await expect(topUp).toBeVisible();
  await topUp.click();
  await expect(page.locator(".wallet-card h2")).toContainText("Кошелёк");

  // 3. Settings offers 1-click «Взять кошелёк аккаунта» for seeder wallet.
  await page.getByRole("button", { name: "Настройки", exact: true }).first().click();
  await page.getByRole("button", { name: "Взять кошелёк аккаунта" }).click();
  expect(await callsOf(page, "set_seeder_wallet")).toEqual([
    { address: WALLET },
  ]);
});

test("downloads screen aligns bars and actions cleanly without peer jargon", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME, 1, "Активная игра", { price: "0" }),
        card(GAME2, 2, "Готовая игра", { price: "0" }),
      ],
      fresh: [],
      freshMore: false,
      curators: [],
    },
    sharing: {
      peers: 14,
      downloads: [
        {
          requestId: 1,
          gameKey: GAME,
          blake3: "11".repeat(32),
          state: "downloading",
          verifiedBytes: 280 * 1024 * 1024,
          totalBytes: 700 * 1024 * 1024,
          installing: false,
          peers: 3,
          error: null,
        },
        {
          requestId: 2,
          gameKey: GAME2,
          blake3: "22".repeat(32),
          state: "completed",
          verifiedBytes: 700 * 1024 * 1024,
          totalBytes: 700 * 1024 * 1024,
          installing: false,
          peers: 3,
          error: null,
        },
      ],
    },
  });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");
  await page.getByRole("button", { name: "Загрузки", exact: true }).first().click();

  const totals = page.getByLabel("Итоги загрузок");
  await expect(totals).not.toContainText("Пиры");
  await expect(totals).not.toContainText("Ошибки");

  const activeRow = page.locator(".network-download-row", {
    hasText: "Активная игра",
  });
  const doneRow = page.locator(".network-download-row", {
    hasText: "Готовая игра",
  });
  await expect(activeRow).not.toContainText("раздающ");
  await expect(activeRow).not.toContainText("пир");
  await expect(doneRow.locator(".network-download-meta")).toHaveText("700,0 МиБ");

  // Progress bar must stay strictly to the left of the action buttons with clear separation.
  const barBox = await doneRow.locator(".progress-track").boundingBox();
  const actionsBox = await doneRow
    .locator(".network-download-actions")
    .boundingBox();
  expect(barBox).not.toBeNull();
  expect(actionsBox).not.toBeNull();
  expect(barBox!.x + barBox!.width + 12).toBeLessThanOrEqual(actionsBox!.x);

  // Active and completed progress bars share exact horizontal alignment.
  const activeBarBox = await activeRow.locator(".progress-track").boundingBox();
  expect(activeBarBox).not.toBeNull();
  expect(Math.abs(activeBarBox!.x - barBox!.x)).toBeLessThanOrEqual(1);
  expect(Math.abs(activeBarBox!.width - barBox!.width)).toBeLessThanOrEqual(1);
});

test("downloads screen shows remaining time for downloading and installing rows", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME, 1, "Скачиваемая игра", { price: "0" }),
        card(GAME2, 2, "Устанавливаемая игра", { price: "0" }),
      ],
      fresh: [],
      freshMore: false,
      curators: [],
    },
    sharing: {
      peers: 2,
      downloadBytesPerSecond: 38 * 1024 * 1024,
      downloadRemainingSeconds: 3300,
      downloads: [
        {
          requestId: 1,
          gameKey: GAME,
          blake3: "11".repeat(32),
          state: "downloading",
          verifiedBytes: 84 * 1024 * 1024 * 1024,
          totalBytes: 208 * 1024 * 1024 * 1024,
          installing: false,
          peers: 2,
          error: null,
        },
      ],
      installingGames: [
        {
          gameKey: GAME2,
          phase: "installing",
          message: "Установка файлов…",
          completed: 35 * 1024 * 1024 * 1024,
          total: 208 * 1024 * 1024 * 1024,
          remainingSeconds: 480,
        },
      ],
    },
  });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");
  await page.getByRole("button", { name: "Загрузки", exact: true }).first().click();

  const dlRow = page.locator(".network-download-row", {
    hasText: "Скачиваемая игра",
  });
  const instRow = page.locator(".network-download-row", {
    hasText: "Устанавливаемая игра",
  });
  await expect(dlRow.locator(".network-download-state")).toContainText(
    "Загрузка · осталось 55 мин",
  );
  await expect(instRow.locator(".network-download-state")).toContainText(
    "Установка файлов… · осталось 8 мин",
  );
});

test("cached showcase shows quiet offline notice, library covers, local summary, and surfaces async launch errors", async ({
  page,
}) => {
  const coverHash = "aa".repeat(32);
  const pixelPng =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aK9sAAAAASUVORK5CYII=";
  await installMock(page, {
    catalog: {
      state: "ready",
      refreshing: false,
      error: "каталог в TON: TON сейчас не отвечает: повторите позже",
      games: [card(GAME, 1, "Сохранённая игра", { price: "0" })],
      fresh: [],
      freshMore: false,
      curators: [],
      board: [],
      boardLoading: false,
    },
    sharing: {
      installedGames: [GAME2],
      libraryGames: [
        {
          gameKey: GAME2,
          title: "Офлайн-игра",
          genre: "RPG",
          price: "0",
          cover: { blake3: coverHash, size: 68 },
        },
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME2, coverHash, pixelPng }) => {
      mock.handlers.catalog_image = (args) =>
        args.blake3 === coverHash ? pixelPng : null;
      mock.handlers.catalog_open_page = (args) =>
        args.gameKey === GAME2
          ? {
              link: `dodged://-239/${GAME2}`,
              releaseId: 1,
              activationAt: 1_700_000_000,
              hiddenText: null,
              summary: "Описание из локального манифеста",
              cover: { blake3: coverHash, size: 68 },
              screenshots: [],
            }
          : {
              link: `dodged://-239/${String(args.gameKey)}`,
              releaseId: null,
              activationAt: null,
              hiddenText: null,
              screenshots: [],
            };
      mock.handlers.game_launch = () => ({
        kind: "native",
        phase: "launching",
        message: "Проверяем файлы и запускаем игру…",
        sources: [],
        hasUpdate: false,
        canPlay: false,
        running: false,
      });
      mock.handlers.game_status = () => ({
        kind: "native",
        phase: "launchError",
        message: "Нет лицензии для запуска офлайн",
        sources: [],
        hasUpdate: false,
        canPlay: true,
        running: false,
      });
    },
    { GAME2, coverHash, pixelPng },
  );

  await page.goto("/");
  // Discover shows cached game alongside one quiet (non-red) offline notice.
  const notice = page.locator(".catalog-status.notice");
  await expect(notice).toBeVisible();
  await expect(notice).not.toHaveClass(/\bbad\b/);
  await expect(notice).toContainText(
    "Нет связи с сетью · показаны сохранённые данные.",
  );
  await expect(notice.getByRole("button", { name: "Повторить" })).toBeVisible();
  await expect(page.getByText("Сохранённая игра")).toBeVisible();

  // Library renders offline game with cached cover art.
  await page
    .getByRole("button", { name: "Библиотека", exact: true })
    .first()
    .click();
  const offlineTile = page.locator(".lib-tile", { hasText: "Офлайн-игра" });
  await expect(offlineTile).toBeVisible();
  await expect(offlineTile.locator("img")).toHaveAttribute("src", pixelPng);

  // 1-click Play whose background launch fails automatically opens the game page
  // showing both the launch error and the local manifest summary.
  await offlineTile.getByRole("button", { name: "Играть" }).click();
  await expect(
    page.locator(".game-description"),
  ).toContainText("Описание из локального манифеста");
  await expect(page.getByText("Нет лицензии для запуска офлайн")).toBeVisible();
});
