import { test, expect, type Page } from "@playwright/test";
import { openPublish } from "../screens/stand";
import { card, releaseView, tag } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  replaceAnswers,
  type MockControl,
  type Scenario,
} from "../screens/mock";

/** Fixture records by their GameKey (64 hex digits). */
const PICK = "0a".repeat(32);
const FRESH = "0b".repeat(32);
const MARKED = "0c".repeat(32);
const CURATOR = "0d".repeat(32);
const UNLISTED = "0e".repeat(32);
/** The card of «Отборочные»: a title over 40 characters, a cover, a text. */
const FRESH_TITLE = "Свежая игра с названием длиннее сорока знаков";
const FRESH_COVER = "cc".repeat(32);

const game = (gameKey: string, title: string, extra = {}) =>
  card(gameKey, parseInt(gameKey.slice(0, 2), 16), title, {
    genres: ["Fixture"],
    ...extra,
  });

// The release alarms (policy §2) and the showcase (policy §6) on the shared
// mock: no TON, no network, no wallet. `link` — the record the launcher was
// opened with (a GameKey): main gives it once (`state.link`).
async function setup(
  page: Page,
  link: string | null = null,
  wallet?: Scenario["wallet"],
  scenario: Scenario = {},
) {
  await installMock(page, {
    ...scenario,
    ...(wallet && { wallet }),
    sharing: { installedGames: [PICK], updatingGames: [PICK] },
    catalog: {
      state: "ready",
      error: null,
      games: [
        game(PICK, "Выбранная", {
          curators: ["Куратор А"],
          price: "150000000",
          likes: 12,
          dislikes: 3,
        }),
        game(MARKED, "Помеченная", {
          curators: ["Куратор А"],
          marks: [{ curator: "Куратор А", tag: "№7 · c0c0c0c0" }],
        }),
      ],
      fresh: [
        game(FRESH, FRESH_TITLE, {
          summary: "Описание свежей игры",
          cover: { blake3: FRESH_COVER, size: 10 },
        }),
      ],
      freshMore: true,
      curators: [],
    },
    curatorsAfterAdd: [
      {
        gameKey: CURATOR,
        link: `dodged://-3/${CURATOR}`,
        gameId: 13,
        tag: tag(13, CURATOR),
        title: "Куратор А",
        state: "ready",
        error: null,
        frozen: false,
        picks: 1,
        labels: 2,
      },
    ],
    release: {
      [PICK]: releaseView({
        gameId: 10,
        alarms: [
          {
            kind: "guardian",
            from: "0:" + "1".repeat(64),
            to: "0:" + "2".repeat(64),
          },
        ],
        mine: true,
        foreignRelease: "ee".repeat(32),
        freezeLink:
          "ton://transfer/kQ" + "A".repeat(46) + "?amount=50000000&bin=te6",
        installedManifest: "dd".repeat(32),
      }),
    },
  });
  await replaceAnswers(
    page,
    (mock, link) => {
      mock.state.link = link;
      mock.handlers.link_take = () => {
        const taken = mock.state.link ?? null;
        mock.state.link = null;
        return taken === null ? null : { record: taken };
      };
    },
    link,
  );
  await page.goto("/");
}

/** A running launcher gets a link: the event, then the same one question. */
const arrive = (page: Page, link: string) =>
  page.evaluate((link) => {
    (window as unknown as { screens: MockControl }).screens.state.link = link;
    window.dispatchEvent(new Event("dodged-link"));
  }, link);

const calls = callsOf;

// Owner's decision 15.11: no hold, so the panel has no button «раньше
// срока» and no wait; alarms stay until «Понятно».
test("the release panel shows alarms and no hold", async ({ page }) => {
  await setup(page);
  await page.getByRole("button", { name: "Подробнее: Выбранная" }).click();
  const panel = page.locator(".release-panel");
  await expect(panel).toContainText("Сменился запасной кошелёк записи");
  await expect(panel).not.toContainText("раньше срока");
  await expect(panel).not.toContainText("выдержк");
  await expect(panel.getByRole("button", { name: /раньше срока/ })).toHaveCount(
    0,
  );
  // There is no automatic update to switch off; the offer of an update
  // says so once (`NetworkGameInstall`), not the panel.
  await expect(panel).not.toContainText("только по вашей кнопке");
  await expect(panel.getByRole("button", { name: "Не обновлять" })).toHaveCount(
    0,
  );
  await panel.getByRole("button", { name: "Понятно" }).click();
  await expect(panel).not.toContainText("Сменился запасной кошелёк записи");
  await expect
    .poll(() => calls(page, "release_choose"))
    .toEqual([{ gameKey: PICK, choice: "dismissAlarms" }]);
});

test("the publisher freezes a foreign release from another device", async ({
  page,
}) => {
  await setup(page);
  await page.getByRole("button", { name: "Подробнее: Выбранная" }).click();
  const panel = page.locator(".release-panel");
  await expect(panel).toContainText("которого нет в журнале ваших публикаций");
  await panel.getByRole("button", { name: "Это не вы? Заморозить" }).click();
  await expect(panel.locator(".sign-qr code")).toContainText("ton://transfer/");
  await expect(panel.locator(".sign-qr img")).toBeVisible();
  // The wizard unfreezes only after it changed the publisher.
  await panel
    .locator("summary", { hasText: "Если ключ издателя украли" })
    .click();
  await expect(
    panel.getByRole("button", { name: "Разморозить" }),
  ).toBeDisabled();
  await panel
    .getByLabel("Новый издатель (адрес в цепи 0)")
    .fill("0:" + "9".repeat(64));
  await panel
    .getByRole("button", { name: "Заморозить и сменить издателя" })
    .click();
  await expect
    .poll(() => calls(page, "release_guardian_link"))
    .toEqual([
      {
        gameKey: PICK,
        step: { step: "freeze", publisher: "0:" + "9".repeat(64) },
      },
    ]);
});

test("the showcase shows picks, labels, «Отборочные» and adds a curator", async ({
  page,
}) => {
  await setup(page);
  const pick = page.locator(".game-tile", { hasText: "Выбранная" });
  await expect(pick).toContainText("Куратор А");
  // The votes of buyers can be bought: no card shows their numbers.
  await expect(page.locator(".game-tile", { hasText: "Нравится" })).toHaveCount(
    0,
  );
  // A marked game is not hidden: it is shown with the mark.
  const marked = page
    .locator(".game-tile", { hasText: "Помеченная" })
    .locator(".tile-warning");
  await expect(marked).toHaveText("Flagged");
  await expect(marked).toHaveAttribute(
    "title",
    "Flagged — Куратор А (№7 · c0c0c0c0)",
  );
  const fresh = page.locator(".fresh-section");
  await expect(fresh.getByRole("heading")).toHaveText("Отборочные");
  await expect(fresh).not.toContainText("Не показано записей");
  await fresh.getByRole("button", { name: "Показать ещё" }).click();
  await expect.poll(() => calls(page, "catalog_more")).toEqual([{}]);
  const link = page.locator(".board-link");
  // With 0 curators and an empty board, «По ссылке…» opens automatically.
  await link
    .getByLabel("Адрес куратора или текст QR-кода")
    .fill(`dodged://-3/${CURATOR}`);
  await link.getByRole("button", { name: "Подписаться" }).click();
  await expect(page.locator(".curator-list")).toContainText("Куратор А");
  expect(await calls(page, "catalog_subscribe")).toEqual([
    { address: `dodged://-3/${CURATOR}` },
  ]);
  await page.locator(".curator-list summary").click();
  await page
    .locator(".curator-list")
    .getByRole("button", { name: "Поделиться" })
    .click();
  await expect(page.locator(".curator-bar .curator-share code")).toHaveText(
    `dodged://-3/${CURATOR}`,
  );
});

// A card of «Отборочные» shows what a stranger wrote as little as it can
// (policy §6): a plate instead of the cover, the title cut to 40 characters
// and the genre. The cover and the description wait for the page of the game.
test("a category sphere filters the picks by the ticked category, not by a word of the title", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        game(PICK, "Мультиплеер без категории", { curators: ["Куратор А"] }),
        game(MARKED, "Кооператив", {
          curators: ["Куратор А"],
          genres: ["Мультиплеер"],
          cover: { blake3: "dd".repeat(32), size: 10 },
        }),
      ],
      fresh: [],
      freshMore: false,
      curators: [],
    },
  });
  await page.goto("/");
  const shelf = page.locator(".shelf.posters");
  // The game with a picture is the banner; the shelf does not repeat it.
  await expect(page.locator(".showcase-banner")).toContainText("Кооператив");
  await expect(shelf.locator(".game-tile")).toHaveCount(1);
  const sphere = page.getByRole("button", { name: "Мультиплеер", exact: true });
  await sphere.click();
  await expect(sphere).toHaveAttribute("aria-pressed", "true");
  await expect(shelf.getByRole("heading")).toHaveText("Мультиплеер");
  // The title has the word, the page does not tick the category. With a
  // category pressed there is no banner: its game stands on the shelf.
  await expect(page.locator(".showcase-banner")).toHaveCount(0);
  await expect(shelf.locator(".game-tile")).toHaveCount(1);
  await expect(shelf.locator(".game-tile")).toContainText("Кооператив");
  await expect(shelf).not.toContainText("кураторы пока ничего не выбрали");
  // The search field stays empty: a category is no search word.
  await expect(page.getByLabel("Поиск игр")).toHaveValue("");
  // A sphere stands only for a genre the shelf has a game of.
  await expect(
    page.getByRole("button", { name: "18+", exact: true }),
  ).toHaveCount(0);
  await sphere.click();
  await expect(page.locator(".showcase-banner")).toContainText("Кооператив");
  await expect(shelf.locator(".game-tile")).toHaveCount(1);
});

test("a card of «Отборочные» has no cover and no description until its page opens", async ({
  page,
}) => {
  await setup(page);
  const card = page.locator(".fresh-tile");
  const title = [...FRESH_TITLE].slice(0, 40).join("") + "…";
  await expect(card.locator("strong")).toHaveText(title);
  await expect(card).toContainText(title + "Fixture");
  await expect(card.locator("img")).toHaveCount(0);
  expect(await calls(page, "catalog_image")).toEqual([]);
  await card.click();
  const details = page.locator(".game-page");
  await expect(details.locator("h1")).toHaveText(FRESH_TITLE);
  await expect(details).toContainText("Описание свежей игры");
  await expect
    .poll(() => calls(page, "catalog_image"))
    .toContainEqual({ blake3: FRESH_COVER, size: 10 });
});

test("the votes of buyers stand on the page of the game with a warning", async ({
  page,
}) => {
  await setup(page);
  await page.locator(".game-tile", { hasText: "Выбранная" }).click();
  const votes = page.locator(".game-votes");
  await expect(votes).toContainText("Нравится: 12 · Не нравится: 3.");
  await expect(votes).toContainText(
    "Голоса покупателей.",
  );
});

// A link `dodged://` the launcher was opened with (policy §9): main gives
// the GameKey of its record once, and the window only opens its page.
test("a link opens the page of its record and does nothing else", async ({
  page,
}) => {
  await setup(page, UNLISTED);
  // A record the showcase does not list: its page waits for its text.
  const details = page.locator(".game-page");
  await expect(details.locator("h1")).toHaveText("Запись 0e0e0e0e…");
  await expect(details).toContainText(
    "Описание появится, когда страница игры загрузится из сети.",
  );
  // The link was given once: going back does not open it again.
  await details.getByRole("button", { name: "Назад", exact: true }).click();
  await expect(page.locator(".fresh-section")).toBeVisible();
  await expect(details).toHaveCount(0);
  // A running launcher gets a link: the event, then the same one question.
  await arrive(page, PICK);
  // A record of the showcase opens with its card.
  await expect(details.locator("h1")).toHaveText("Выбранная");
  // Nothing was installed, bought or subscribed to.
  for (const command of ["catalog_subscribe", "game_buy", "game_vote"])
    expect(await calls(page, command)).toEqual([]);
  expect(await calls(page, "game_download")).not.toContainEqual(
    expect.objectContaining({ gameKey: UNLISTED }),
  );
});

// A newcomer comes by a link before there is an account: nobody asks main
// for the link on the entry screen, and it opens after «Перейти к играм».
test("a link that came before the account opens after the entry screen", async ({
  page,
}) => {
  await setup(page, UNLISTED, {
    exists: false,
    authenticated: false,
    backupConfirmed: false,
  });
  await page
    .getByRole("button", { name: "Импортировать аккаунт", exact: true })
    .click();
  expect(await calls(page, "link_take")).toEqual([]);
  await page
    .getByRole("button", { name: "Вставить фразу", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Импортировать", exact: true })
    .click();
  await expect(page.locator(".game-page h1")).toHaveText("Запись 0e0e0e0e…");
});

// Away from «Главная» and «Библиотека» a link does not switch the page: it
// waits in one line, and what the user typed stays.
test("a link on «Публикация» waits in a line and keeps the typed text", async ({
  page,
}) => {
  await setup(page);
  await openPublish(page);
  const typed = page.getByLabel("Имя подборки");
  await typed.fill("набранный текст");
  await arrive(page, UNLISTED);
  const line = page.getByRole("status").filter({ hasText: "Открыта ссылка" });
  await expect(line).toHaveText(/Открыта ссылка на запись 0e0e0e0e…/);
  // A newer link replaces the line.
  await arrive(page, PICK);
  await expect(line).toHaveText(/Открыта ссылка на запись 0a0a0a0a…/);
  await expect(line).toHaveCount(1);
  await expect(typed).toHaveValue("набранный текст");
  await expect(page.locator(".game-page")).toHaveCount(0);
  // «Показать» opens the page of the record.
  await line.getByRole("button", { name: "Показать" }).click();
  await expect(page.locator(".game-page h1")).toHaveText("Выбранная");
  await expect(line).toHaveCount(0);
});

test("without a link the launcher opens the showcase as before", async ({
  page,
}) => {
  await setup(page);
  await expect(page.locator(".fresh-section")).toBeVisible();
  await expect.poll(() => calls(page, "link_take")).not.toEqual([]);
  await expect(page.locator(".game-page")).toHaveCount(0);
});

test("the dock counts the updates on offer on «Библиотека»", async ({
  page,
}) => {
  await installMock(page, {
    catalog: { state: "ready", error: null, games: [] },
    sharing: { availableUpdates: ["aa".repeat(32), "bb".repeat(32)] },
  });
  await page.goto("/");
  const library = page
    .getByRole("navigation")
    .getByRole("button", { name: "Библиотека", exact: true });
  await expect(library.locator(".nav-count")).toHaveText("2");
  await expect(library).toHaveAttribute("title", "Библиотека · обновлений: 2");
  // No updates — no number.
  await expect(
    page
      .getByRole("navigation")
      .getByRole("button", { name: "Загрузки", exact: true })
      .locator(".nav-count"),
  ).toHaveCount(0);
});

test("a library game whose release has sources carries «Open source» on its page", async ({
  page,
}) => {
  const key = "cd".repeat(32);
  await installMock(page, {
    catalog: { state: "ready", error: null, games: [] },
    sharing: {
      installedGames: [key],
      libraryGames: [
        {
          gameKey: key,
          title: "Open game",
          genre: "",
          price: null,
          openSource: true,
        },
      ],
    },
  });
  await page.goto("/");
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Библиотека", exact: true })
    .click();
  // The library tile is short (title and action); the signs are on the page.
  await expect(page.locator(".lib-tile")).toHaveText(/Open game/);
  await expect(page.locator(".lib-tile")).not.toContainText("Open source");
  await page.locator(".lib-tile .tile-title").click();
  await expect(page.getByText("Open source", { exact: true })).toBeVisible();
});
