import { expect, type Page } from "@playwright/test";
import {
  board,
  boardExpired,
  boardFull,
  boardOffer,
  boardOwn,
  coldStart,
  curators,
  newcomerCatalog,
  ownRecords,
  PIXEL,
  PIXEL_REF,
  showcase,
} from "./fixtures";
import { callsOf } from "./mock";
import { expand, region, shots } from "./stand";

// «Главная» and the showcase: `GamesPage.tsx`, `TileParts.tsx` (curators,
// tiles with picks and marks, «Отборочные»), `GameArt.tsx`.

const tiles = (page: Page) => page.locator(".game-tile");
const bar = (page: Page) => region(page, "Кураторы");
const boardOf = (page: Page) => region(page, "Доска кураторов");
/** The head of the Board: the line of a place and its button. */
const placeOf = (page: Page) => boardOf(page).locator(".board-place-line");
/** A new account: no built-in curator, with the Board open for subscribing. */
const newcomer = {
  catalog: newcomerCatalog({ ...showcase, board, boardOffer }),
};

shots("02-home", [
  {
    name: "02-home-01-loading",
    scenario: {
      catalog: { state: "loading", error: null, games: [], curators },
    },
    steps: async (page) => {
      // The shape of the shelf, not a line of text.
      await expect(page.locator(".game-tile.skeleton")).toHaveCount(10);
      await expect(page.locator(".catalog-status")).toHaveCount(0);
    },
  },
  {
    name: "02-home-02-empty",
    scenario: {
      catalog: { state: "empty", error: null, games: [], curators },
    },
    steps: async (page) => {
      await expect(page.locator(".catalog-status")).toBeVisible();
    },
  },
  {
    name: "02-home-03-error",
    scenario: {
      catalog: {
        state: "error",
        error: "TON недоступен: ни один liteserver не ответил за 10 с",
        games: [],
      },
    },
    steps: async (page) => {
      await expect(
        page
          .locator(".catalog-status")
          .getByRole("button", { name: "Повторить" }),
      ).toBeVisible();
    },
  },
  {
    name: "02-home-04-cold-start",
    scenario: { catalog: coldStart },
    steps: async (page) => {
      await expect(region(page, "Отборочные")).toContainText("Свежая запись");
    },
  },
  {
    name: "02-home-05-showcase",
    mobile: true,
    scenario: { catalog: showcase },
    steps: async (page) => {
      await expect(
        tiles(page).filter({ hasText: "Сигнал" }).first(),
      ).toBeVisible();
      await expect(page.locator(".curator-list")).toBeVisible();
      // Smart organic genres: known clean genres from the showcase appear
      // («Головоломка», «Выживание»); non-genre labels («Для взрослых»,
      // «Нужен оригинал») and single-game custom tags stay off Home.
      await expect(page.locator(".categories .category")).toHaveText([
        "Головоломка",
        "Выживание",
      ]);
    },
  },
  {
    name: "02-home-06-curators",
    scenario: { catalog: showcase },
    target: bar,
    steps: async (page) => {
      // The whole list: the strip is opened, whatever the curators' states.
      await expand(bar(page), "Кураторы");
      await expect(page.locator(".curator-list")).toContainText(
        "12 в списке, 3 меток",
      );
    },
  },
  {
    name: "02-home-07-curator-add",
    scenario: { catalog: coldStart, curatorsAfterAdd: curators },
    target: (page) => region(page, "Доска кураторов"),
    steps: async (page) => {
      const link = page.locator(".board-link");
      await link.locator("textarea").fill(curators[0].link);
      await expect(
        link.getByRole("button", { name: "Подписаться" }),
      ).toBeEnabled();
    },
  },
  {
    name: "02-home-08-curator-add-error",
    scenario: {
      catalog: coldStart,
      fail: {
        catalog_subscribe:
          "Это не запись куратора: по ссылке опубликована игра, а не список.",
      },
    },
    target: (page) => region(page, "Доска кураторов"),
    steps: async (page) => {
      const link = page.locator(".board-link");
      await link.locator("textarea").fill(curators[0].link);
      await link.getByRole("button", { name: "Подписаться" }).click();
      await expect(link.getByRole("alert")).toBeVisible();
    },
  },
  {
    name: "02-home-09-curator-share",
    scenario: { catalog: showcase },
    target: bar,
    steps: async (page) => {
      await expand(bar(page), "Кураторы");
      await page
        .locator(".curator-list")
        .getByRole("button", { name: "Поделиться" })
        .first()
        .click();
      await expect(bar(page).locator(".curator-share img")).toBeVisible();
    },
  },
  {
    name: "02-home-10-curator-board",
    scenario: { catalog: { ...coldStart, board, boardOffer } },
    target: (page) => region(page, "Доска кураторов"),
    steps: async (page) => {
      const list = region(page, "Доска кураторов");
      await expect(list.locator("article.curator-card")).toHaveCount(3);
      await list
        .getByRole("button", { name: "Что в подборке" })
        .first()
        .click();
    },
  },
  {
    name: "02-home-11-fresh",
    scenario: { catalog: showcase },
    target: (page) => page.locator(".fresh-section"),
    steps: async (page) => {
      await expect(page.locator(".fresh-section h2")).toHaveText("Отборочные");
      await expect(
        page.locator(".fresh-section .fresh-tile").first(),
      ).toBeVisible();
    },
  },
  {
    name: "02-home-12-prices-in-dollars",
    scenario: { catalog: showcase, rate: 1.2337 },
    target: (page) => page.locator(".game-grid, .shelf, main").first(),
    steps: async (page) => {
      await expect(page.locator(".price-usd").first()).toBeVisible();
    },
  },
  {
    name: "02-home-12-search",
    scenario: { catalog: showcase },
    steps: async (page) => {
      await page.getByLabel("Поиск игр").fill("сигнал");
      await expect(tiles(page)).toHaveCount(2);
    },
  },
  {
    name: "02-home-13-search-empty",
    scenario: { catalog: showcase },
    steps: async (page) => {
      await page.getByLabel("Поиск игр").fill("такой игры нет");
      await expect(tiles(page)).toHaveCount(0);
      await expect(
        page.getByRole("button", { name: "Вернуться к играм" }),
      ).toBeVisible();
    },
  },
  {
    name: "02-home-15-banner",
    mobile: true,
    scenario: {
      catalog: {
        ...showcase,
        games: showcase.games.map((game) => ({
          ...game,
          genres: [...game.genres, "Мультиплеер"],
          cover: PIXEL_REF,
          header: game.gameKey === showcase.games[0].gameKey ? PIXEL_REF : null,
        })),
      },
      images: { [PIXEL_REF.blake3]: PIXEL },
    },
    steps: async (page) => {
      const banner = page.locator(".showcase-banner");
      await expect(banner).toContainText("Сигнал");
      await expect(banner.locator("img.banner-backdrop")).toBeVisible();
      // The game of the banner is not repeated on the shelf.
      await expect(tiles(page)).toHaveCount(showcase.games.length - 1);
      await expect(page.locator(".category")).toHaveText([
        "Мультиплеер",
        "Головоломка",
        "Выживание",
      ]);
    },
  },
  {
    name: "02-home-16-board-full",
    scenario: { catalog: { ...coldStart, board, boardOffer: boardFull } },
    target: boardOf,
    steps: async (page) => {
      await expect(placeOf(page)).toContainText("Мест нет · освободится");
    },
  },
  {
    name: "02-home-17-board-renew",
    scenario: {
      catalog: { ...coldStart, board, boardOffer: boardFull },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: boardExpired,
      },
    },
    target: boardOf,
    steps: async (page) => {
      // The own run out place: «Продлить» at its price, the same command as
      // on «Публикация».
      await expect(placeOf(page)).toContainText("завтра 0,04");
      await placeOf(page)
        .getByRole("button", { name: /^Продлить · 0,08/ })
        .click();
      await expect(placeOf(page).getByRole("status")).toContainText(
        "Заявка отправлена в TON",
      );
      expect(await callsOf(page, "publish_board_place")).toHaveLength(1);
    },
  },
  {
    name: "02-home-18-board-own",
    scenario: {
      catalog: { ...coldStart, board, boardOffer: boardFull },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: boardOwn,
      },
    },
    target: boardOf,
    steps: async (page) => {
      await expect(placeOf(page)).toContainText("Ваша подборка на доске до");
      await expect(placeOf(page).getByRole("button")).toHaveCount(0);
    },
  },
  {
    name: "02-home-19-newcomer",
    mobile: true,
    scenario: newcomer,
    steps: async (page) => {
      // New account: no built-in curator, the Board stands open at the top
      // inviting subscriptions.
      await expect(page.getByText("Подпишитесь на куратора")).toBeVisible();
      await expect(tiles(page)).toHaveCount(0);
      await expect(boardOf(page).locator("article.curator-card")).toHaveCount(
        3,
      );
    },
  },
  {
    name: "02-home-20-newcomer-subscribes",
    scenario: newcomer,
    steps: async (page) => {
      const first = boardOf(page).locator("article.curator-card").first();
      await first.getByRole("button", { name: "Подписаться" }).click();
      await expect(bar(page).locator("summary")).toContainText("· 1 из 20");
      await expect(
        first.getByRole("button", { name: "Подписан", pressed: true }),
      ).toBeVisible();
    },
  },
]);
