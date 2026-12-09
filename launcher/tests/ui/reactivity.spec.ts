import { expect, test } from "@playwright/test";
import { card, tag } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  patchMock,
  replaceAnswers,
} from "../screens/mock";

const GAME = "1a".repeat(32);
const CURATOR = "2b".repeat(32);
const CURATOR_LINK = `dodged://testnet/${CURATOR}`;
const WALLET = "kQ" + "R".repeat(46);

const curator = (gameKey: string, id: number, title: string) => ({
  gameKey,
  gameId: id,
  tag: tag(id, gameKey),
  link: `dodged://testnet/${gameKey}`,
  title,
  state: "ready" as const,
  picks: 1,
  labels: 0,
  frozen: false,
  error: null,
  own: false,
});

test("newcomer sees Curator Board first with concise intro, which disappears after subscribing", async ({
  page,
}) => {
  const freshGame = card(GAME, 1, "Свежая игра", { price: "0", curators: [] });
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [],
      fresh: [freshGame],
      freshMore: false,
      curators: [],
      board: [
        {
          gameKey: CURATOR,
          gameId: 10,
          tag: tag(10, CURATOR),
          link: CURATOR_LINK,
          title: "Инди-витрина",
          state: "ready",
          picks: 1,
          labels: 0,
          frozen: false,
          games: [],
          picked: [GAME],
          until: 1_900_000_000,
          own: false,
          error: null,
        },
      ],
      boardOffer: {
        price: "10000000000",
        free: 4,
        total: 10,
        nextFree: null,
      },
    },
  });
  await page.goto("/");

  // Newcomer sees the highlighted Board and explicit no-curator notice right inside «Доска кураторов».
  await expect(page.locator(".curator-bar")).toHaveCount(0);
  await expect(page.locator(".curator-board.needs-curator")).toBeVisible();
  await expect(page.locator(".board-intro")).toBeVisible();
  await expect(page.locator(".board-intro")).toContainText(
    "Вы не подписаны ни на одного куратора",
  );
  await expect(page.locator(".board-intro")).toContainText(
    "Подпишитесь на куратора — его игры появятся на «Главной».",
  );

  // Subscribing updates showcase and clears both the highlight and the notice automatically.
  await page
    .locator(".curator-card")
    .getByRole("button", { name: "Подписаться" })
    .click();
  await expect(page.locator(".board-intro")).toHaveCount(0);
  await expect(page.locator(".curator-board.needs-curator")).toHaveCount(0);
  await expect(page.locator(".curator-bar")).toBeVisible();
});

test("Board Place stays visible during initial null-place race and updates on dodged-catalog", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [],
      fresh: [],
      freshMore: false,
      curators: [],
      board: [],
      boardOffer: {
        price: "5000000000",
        free: 3,
        total: 10,
        nextFree: null,
      },
    },
    collection: {
      name: "Моя подборка",
      link: CURATOR_LINK,
      picks: 2,
      marks: 0,
      registering: false,
      publication: "published",
      step: null,
      note: null,
      signLink: null,
      // Simulates initial mount before Board was read on backend.
      place: null,
    },
  });
  await page.goto("/");

  // Even when `own.place === null`, the Board slot bar still renders using `offer`.
  await expect(page.locator(".board-place-line")).toBeVisible();
  await expect(
    page
      .locator(".board-place-line")
      .getByRole("button", { name: "Занять место" }),
  ).toBeVisible();

  // When backend finishes reading Board and fires `dodged-catalog`, `Place` re-reads
  // `publish_collection_status` and updates to show the user's live slot!
  await patchMock(page, {
    collection: {
      name: "Моя подборка",
      link: CURATOR_LINK,
      picks: 2,
      marks: 0,
      registering: false,
      publication: "published",
      step: null,
      note: null,
      signLink: null,
      place: {
        price: "5000000000",
        free: 2,
        total: 10,
        nextFree: null,
        ownUntil: 1_900_000_000,
      },
    },
  });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-catalog")));
  await expect(page.locator(".board-place-line")).toContainText(
    "Ваша подборка на доске до",
  );
});

test("GameDetails updates release number and sources on dodged-catalog without reopening", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [card(GAME, 7, "Живая игра", { price: "0" })],
      fresh: [],
      freshMore: false,
      curators: [curator(CURATOR, 1, "Куратор")],
    },
  });
  await replaceAnswers(
    page,
    (mock) => {
      let step = 0;
      mock.handlers.catalog_open_page = () => {
        step += 1;
        if (step === 1) {
          return {
            link: "dodged://testnet/" + "1a".repeat(32),
            releaseId: null,
            activationAt: null,
            screenshots: [],
            hiddenText: null,
            sources: false,
          };
        }
        return {
          link: "dodged://testnet/" + "1a".repeat(32),
          releaseId: 5,
          activationAt: 1_795_000_000,
          screenshots: [],
          hiddenText: null,
          sources: true,
        };
      };
    },
    {},
  );
  await page.goto("/");
  await page.locator(".game-tile", { hasText: "Живая игра" }).click();
  await expect(page.locator(".game-version")).toHaveCount(0);

  // Backend finishes downloading manifest and dispatches `dodged-catalog`.
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-catalog")));
  await expect(page.locator(".game-version")).toContainText("Релиз №5");
});

test("LauncherUpdate reacts immediately to dodged-updater push event", async ({
  page,
}) => {
  await installMock(page, {
    update: {
      state: "nothing",
      message: "Установлена последняя версия",
      installable: true,
      installed: "0.1.26",
      previous: null,
      running: null,
      publisherChanged: null,
      autoUpdate: true,
      offeredRecord: null,
      offeredVersion: null,
    },
  });
  await page.goto("/");
  await expect(page.locator(".launcher-ready-banner")).toHaveCount(0);

  await patchMock(page, {
    update: {
      state: "ready",
      message: "Обновление DODGED 0.2.0 готово к перезапуску",
      installable: true,
      installed: "0.1.26",
      previous: null,
      running: null,
      publisherChanged: null,
      autoUpdate: true,
      offeredRecord: null,
      offeredVersion: "0.2.0",
    },
  });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-updater")));
  await expect(page.locator(".launcher-ready-banner")).toContainText(
    "Обновление DODGED 0.2.0 готово к перезапуску",
  );
});

test("set_seeder_wallet invalidates and immediately refetches unified income cache", async ({
  page,
}) => {
  await installMock(page, {
    wallet: {
      exists: true,
      authenticated: true,
      backupConfirmed: true,
      address: WALLET,
      rawAddress: "0:" + "1".repeat(64),
      version: "v5r1",
      wordCount: 12,
    },
    payment: { seederWallet: null },
    income: {
      seeding: { recent: "0", total: "0" },
      sales: { recent: "0", total: "0" },
      curator: { recent: "0", total: "0" },
      vip: { recent: "0", total: "0" },
      payouts: [],
      error: null,
    },
  });
  await replaceAnswers(
    page,
    (mock) => {
      let seeder: string | null = null;
      mock.handlers.payment_status = () => ({ seederWallet: seeder });
      mock.handlers.set_seeder_wallet = (args) => {
        seeder = (args.address as string | null) ?? null;
        return { seederWallet: seeder };
      };
      mock.handlers.payment_income = () => ({
        seeding: seeder
          ? { recent: "2500000000", total: "2500000000" }
          : { recent: "0", total: "0" },
        sales: { recent: "0", total: "0" },
        curator: { recent: "0", total: "0" },
        vip: { recent: "0", total: "0" },
        payouts: seeder
          ? [
              {
                at: 1_795_000_000,
                amount: "2500000000",
                group: "seeding",
                gameId: 1,
              },
            ]
          : [],
        error: null,
      });
    },
    {},
  );
  await page.goto("/");
  await page
    .getByRole("button", { name: "Настройки", exact: true })
    .first()
    .click();
  await page.getByRole("button", { name: "Взять кошелёк аккаунта" }).click();
  await expect(page.locator(".seeder-income")).toContainText("2,5");
  expect(
    (await callsOf(page, "payment_income")).length,
  ).toBeGreaterThanOrEqual(1);
});

test("dock navigation has zero layout jump across all tabs and scrollbar starts strictly under titlebar", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [card(GAME, 1, "Игра", { price: "0" })],
      fresh: [],
      freshMore: false,
      curators: [curator(CURATOR, 1, "Куратор")],
    },
    sharing: {
      installedGames: [GAME],
      libraryGames: [
        {
          gameKey: GAME,
          title: "Игра",
          genre: "Экшен",
          price: "0",
          openSource: false,
        },
      ],
    },
  });
  await page.goto("/");
  await expect(page.locator(".app-shell")).toBeVisible();

  // Titlebar spans the full window width edge-to-edge, while the scrollable
  // `#root` (and its scrollbar) begins strictly beneath `.window-titlebar`.
  const chrome = await page.evaluate(() => {
    const tb = document
      .querySelector(".window-titlebar")!
      .getBoundingClientRect();
    const root = document.getElementById("root")!;
    const rootRect = root.getBoundingClientRect();
    const htmlOverflow = getComputedStyle(document.documentElement).overflowY;
    const rootOverflow = getComputedStyle(root).overflowY;
    return {
      innerWidth: window.innerWidth,
      tbLeft: Math.round(tb.left),
      tbRight: Math.round(tb.right),
      tbBottom: Math.round(tb.bottom),
      rootTop: Math.round(rootRect.top),
      htmlOverflow,
      rootOverflow,
    };
  });
  expect(chrome.tbLeft).toBe(0);
  expect(chrome.tbRight).toBe(chrome.innerWidth);
  expect(chrome.rootTop).toBe(chrome.tbBottom);
  expect(chrome.htmlOverflow).toBe("hidden");
  expect(chrome.rootOverflow).toBe("auto");

  const tabs = [
    "Главная",
    "Библиотека",
    "Загрузки",
    "Лаунчер",
    "Настройки",
    "Открыть аккаунт",
  ];
  const measurements: Array<{
    tab: string;
    shellWidth: number;
    navLeft: number;
    navTop: number;
    navWidth: number;
    dockTop: number;
    h1Top: number | null;
  }> = [];

  for (const tab of tabs) {
    await page.getByRole("button", { name: tab, exact: true }).first().click();
    await page.waitForTimeout(80);
    const m = await page.evaluate(() => {
      const shell = document.querySelector(".app-shell")!;
      const dock = document.querySelector(".dock")!.getBoundingClientRect();
      const nav = document
        .querySelector(".dock > nav")!
        .getBoundingClientRect();
      const h1 =
        document.querySelector(".page-title h1")?.getBoundingClientRect() ??
        null;
      return {
        shellWidth: shell.clientWidth,
        navLeft: Math.round(nav.left),
        navTop: Math.round(nav.top),
        navWidth: Math.round(nav.width),
        dockTop: Math.round(dock.top),
        h1Top: h1 ? Math.round(h1.top) : null,
      };
    });
    measurements.push({ tab, ...m });
  }

  const first = measurements[0];
  const h1Tops = measurements.map((m) => m.h1Top).filter((y) => y !== null);
  for (const m of measurements) {
    expect(m.shellWidth, `${m.tab} shellWidth`).toBe(first.shellWidth);
    expect(m.dockTop, `${m.tab} dockTop`).toBe(first.dockTop);
    expect(m.navTop, `${m.tab} navTop`).toBe(first.navTop);
    expect(
      Math.abs(m.navLeft - first.navLeft),
      `${m.tab} navLeft`,
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(m.navWidth - first.navWidth),
      `${m.tab} navWidth`,
    ).toBeLessThanOrEqual(1);
  }
  for (const y of h1Tops) {
    expect(
      Math.abs(y! - h1Tops[0]!),
      "page h1 top alignment",
    ).toBeLessThanOrEqual(1);
  }

  // Scrolling inside `#root` must keep the top dock exactly 12px below the
  // titlebar (covered by `.dock::before`, leaving zero peeking sliver).
  await page.getByRole("button", { name: "Настройки", exact: true }).click();
  await page.waitForTimeout(80);
  const scrolled = await page.evaluate(() => {
    const root = document.getElementById("root")!;
    const tb = document
      .querySelector(".window-titlebar")!
      .getBoundingClientRect();
    const dock = document.querySelector(".dock")!;
    root.scrollTop = 240;
    return {
      scrollTop: root.scrollTop,
      dockGap: Math.round(dock.getBoundingClientRect().top - tb.bottom),
    };
  });
  expect(scrolled.scrollTop).toBeGreaterThan(0);
  expect(scrolled.dockGap).toBe(12);
});
