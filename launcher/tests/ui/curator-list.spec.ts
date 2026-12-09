import { test, expect, type Page } from "@playwright/test";
import { openPublish } from "../screens/stand";
import { card, tag } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";

const CURATOR = "c3".repeat(32);
const GAME = "ab".repeat(32);
const HIDDEN = "Текст страницы скрыт: в нём ссылка, контакт или реклама";

type Given = {
  /** The curator record exists already: a press is one `Publish`. */
  record?: boolean;
  favorites?: string[];
  unacceptable?: string[];
  /** The page of the game `GAME` failed the text filter. */
  hiddenPage?: boolean;
};

// «Подборка куратора» (policy §8) on the shared mock: no TON, no network,
// no wallet. The collection is the favorites and the marks the launcher
// keeps; the press answers as the launcher does — `Register`, then the
// record is waited for, then `Publish`.
async function setup(page: Page, given: Given = {}) {
  await installMock(page, {
    preferences: {
      favorites: given.favorites ?? [],
      unacceptable: given.unacceptable ?? [],
      sharing: false,
    },
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME, 5, given.hiddenPage ? "Игра №5" : "Хорошая игра", {
          genres: given.hiddenPage ? [] : ["Шутер"],
          summary: "",
          hiddenText: given.hiddenPage ? HIDDEN : null,
          curators: ["Куратор №7"],
          marks: [],
        }),
      ],
      fresh: [],
      freshMore: false,
      curators: [
        {
          gameKey: "c7".repeat(32),
          link: `dodged://-3/${"c7".repeat(32)}`,
          gameId: 7,
          tag: tag(7, "c7".repeat(32)),
          title: "Куратор №7",
          hiddenText: HIDDEN,
          state: "ready",
          error: null,
          frozen: false,
          picks: 1,
          labels: 0,
        },
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock, { CURATOR, exists }) => {
      let name = exists ? "Куратор" : "";
      let record = exists;
      let registering = false;
      let waits = 0;
      const collection = (step: string | null, note: string | null = null) => {
        const kept = mock.state.preferences as {
          favorites: string[];
          unacceptable?: string[];
        };
        return {
          name,
          picks: kept.favorites.filter((id) => id.length === 64).length,
          marks: (kept.unacceptable ?? []).length,
          link: record ? `dodged://-3/${CURATOR}` : null,
          registering,
          step,
          note,
          place: {
            price: "100000000",
            free: 3,
            total: 10,
            nextFree: 1_801_000_000,
          },
        };
      };
      mock.handlers.publish_collection_status = () => collection(null);
      mock.handlers.publish_board_place = () => collection("placed");
      mock.handlers.publish_collection = (args) => {
        const typed = String(args.name).trim();
        if (typed.includes("t.me"))
          throw "Имя подборки похоже на ссылку, контакт или рекламу: лаунчер не публикует и не показывает такой текст. Выберите другое имя.";
        name = typed;
        if (!record && !registering) {
          registering = true;
          return collection("registered");
        }
        if (!record && waits++ < 1)
          return collection("waiting", "Новая запись ещё не появилась");
        record = true;
        registering = false;
        return collection("published");
      };
    },
    { CURATOR, exists: Boolean(given.record) },
  );
  await page.goto("/");
}

const calls = callsOf;

test("the page of a curator is one field and one button; the first press creates the record and goes on to the publication", async ({
  page,
}) => {
  await setup(page, {
    favorites: [GAME, "cd".repeat(32), "deadline"],
    unacceptable: ["ef".repeat(32)],
  });
  await openPublish(page);
  const block = page.getByRole("region", { name: "Подборка куратора" });
  // One field and one button: nothing of the editor of lists is left.
  await expect(block.locator("input, textarea, select")).toHaveCount(1);
  // (Help tip button in the card head is not an action of the form.)
  await expect(
    block.locator("button:not(.hint-ok):not(.help-tip-btn)"),
  ).toHaveCount(1);
  // A favorite that is not a GameKey is not a record of TON: not counted.
  await expect(
    block.getByRole("status", { name: "Состав подборки" }),
  ).toHaveText("В подборке 2 игры, меток 1");
  await expect(block).toContainText("0,004610609 GRAM");

  const name = block.getByLabel("Имя подборки");
  const publish = block.getByRole("button", { name: "Опубликовать подборку" });
  await expect(name).toHaveAttribute("maxlength", "32");
  await expect(publish).toBeDisabled();
  // The name passes the text filter, or nothing is sent.
  await name.fill("Лучшее на t.me/promo");
  await publish.click();
  await expect(block.getByRole("alert")).toContainText(
    "похоже на ссылку, контакт или рекламу",
  );
  await expect(block.getByText("Копировать адрес подборки")).toHaveCount(0);

  // The record, then — by itself — the publication.
  await name.fill("Мой выбор");
  await publish.click();
  await expect(block.getByRole("alert")).toHaveCount(0);
  await expect(block).toContainText("Запись подборки создаётся в TON");
  await expect(publish).toBeDisabled();
  await expect(block).toContainText("Готово: подборка отправлена в TON", {
    timeout: 15_000,
  });
  expect(await calls(page, "publish_collection")).toEqual([
    { name: "Лучшее на t.me/promo" },
    { name: "Мой выбор" },
    { name: "Мой выбор" },
    { name: "Мой выбор" },
  ]);
  await expect(
    block.getByRole("button", { name: "Копировать адрес подборки" }),
  ).toBeVisible();
  await expect(block).not.toContainText("0,004610609 GRAM");
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth + 1,
    ),
  ).toBe(true);
});

test("with a record a press is one publication, and the mark of a game is a button of its page that is taken back", async ({
  page,
}) => {
  await setup(page, { record: true, favorites: [GAME] });
  // The mark is put on the page of the game.
  await page.getByRole("button", { name: "Подробнее: Хорошая игра" }).click();
  const mark = page.getByRole("button", { name: "Flagged" });
  await mark.click();
  await expect(page.getByText("Вы отметили игру")).toBeVisible();
  expect(await calls(page, "set_game_mark")).toEqual([
    { gameKey: GAME, enabled: true },
  ]);
  await page.getByRole("button", { name: "Отменить" }).click();
  await expect(mark).toBeVisible();
  await mark.click();
  expect(await calls(page, "set_game_mark")).toEqual([
    { gameKey: GAME, enabled: true },
    { gameKey: GAME, enabled: false },
    { gameKey: GAME, enabled: true },
  ]);

  await openPublish(page);
  const block = page.getByRole("region", { name: "Подборка куратора" });
  await expect(block.getByLabel("Имя подборки")).toHaveValue("Куратор");
  await expect(
    block.getByRole("status", { name: "Состав подборки" }),
  ).toHaveText("В подборке 1 игра, меток 1");
  await block.getByRole("button", { name: "Опубликовать подборку" }).click();
  await expect(block).toContainText("Готово: подборка отправлена в TON");
  expect(await calls(page, "publish_collection")).toEqual([
    { name: "Куратор" },
  ]);

  // «Доска кураторов»: a published collection may take a paid place where
  // strangers find it; main asks in its window, the page only says so.
  const place = block.getByRole("group", { name: "Доска кураторов" });
  await expect(place).toContainText("Свободно 3 из 10");
  await place.getByRole("button", { name: /^Занять место · 0,1/ }).click();
  await expect(place).toContainText("Заявка отправлена в TON");
  await expect(place.getByRole("button")).toHaveCount(0);
  expect(await calls(page, "publish_board_place")).toEqual([{}]);
});

test("a card and a curator whose text is hidden say so", async ({ page }) => {
  await setup(page, { hiddenPage: true });
  const tile = page.locator(".game-tile", { hasText: "Игра №5" });
  // The tile has room for a short word; the whole line is its tooltip.
  await expect(tile.locator(".tile-warning")).toHaveText("Текст скрыт");
  await expect(tile.locator(".tile-warning")).toHaveAttribute("title", HIDDEN);
  // The curator's strip: the line stands in the opened list.
  const curators = page.getByRole("region", { name: "Кураторы" });
  await curators.locator("summary").click();
  await expect(curators.locator("li")).toContainText(HIDDEN);
  // The page of the game says it too.
  await page.getByRole("button", { name: "Подробнее: Игра №5" }).click();
  await expect(page.locator(".game-page")).toContainText(HIDDEN);
});

test("bookmarking a fresh game from its page adds it to the curator collection", async ({
  page,
}) => {
  const FRESH = "f1".repeat(32);
  await installMock(page, {
    preferences: { favorites: [], unacceptable: [], sharing: false },
    catalog: {
      state: "ready",
      error: null,
      games: [],
      fresh: [card(FRESH, 12, "Свежая инди", { genres: ["Порт"] })],
      freshMore: false,
      curators: [],
    },
  });
  await page.goto("/");
  // Open from «Отборочные» (no bookmark on list row) and bookmark right on the game page.
  await page.getByRole("button", { name: "Подробнее: Свежая инди" }).click();
  const fav = page.getByRole("button", { name: "В избранное" });
  await expect(fav).toBeVisible();
  await fav.click();
  await expect(
    page.getByRole("button", { name: "В избранном", pressed: true }),
  ).toBeVisible();
  expect(await calls(page, "set_game_favorite")).toEqual([
    { gameKey: FRESH, enabled: true },
  ]);
});

test("a developer toggles their own published game into their curator list and sees its shareable address", async ({
  page,
}) => {
  const OWN_GAME = "42".repeat(32);
  await installMock(page, {
    preferences: { favorites: [], unacceptable: [], sharing: false },
    catalog: { state: "ready", error: null, games: [] },
    drafts: [
      {
        id: "0123456789abcdef",
        folder: "C:\\Games\\MyPort",
        executables: ["MyPort.exe"],
        chosen: "MyPort.exe",
        found: null,
        source: null,
        launcher: false,
        page: { title: "My Port", entrypoint: "MyPort.exe", summary: "" },
        images: { cover: null, screenshots: [] },
        packed: null,
        registering: false,
        gameKey: OWN_GAME,
        link: `dodged://-3/${OWN_GAME}`,
        record: {
          gameId: 9,
          publisher: "kQ" + "A".repeat(46),
          guardian: "kQ" + "A".repeat(46),
          payout: "kQ" + "A".repeat(46),
          frozen: false,
          listed: true,
          price: "0",
          priceUsd: null,
          current: {
            manifest: "aa".repeat(32),
            releaseId: 1,
            activationAt: 1_794_270_348,
          },
          mine: true,
        },
        manifest: "aa".repeat(32),
        staged: true,
        published: true,
        sharing: true,
        wallet: "kQ" + "A".repeat(46),
        notes: [],
      },
    ],
  });
  await replaceAnswers(
    page,
    (mock, { CURATOR }) => {
      let linked = false;
      mock.handlers.publish_collection_status = () => {
        const kept = mock.state.preferences as {
          favorites: string[];
          unacceptable?: string[];
        };
        return {
          name: linked ? "Студия" : "",
          picks: kept.favorites.filter((id) => id.length === 64).length,
          marks: (kept.unacceptable ?? []).length,
          link: linked ? `dodged://-3/${CURATOR}` : null,
          registering: false,
          step: null,
          note: null,
          place: null,
        };
      };
      mock.handlers.publish_collection = () => {
        linked = true;
        const kept = mock.state.preferences as {
          favorites: string[];
          unacceptable?: string[];
        };
        return {
          name: "Студия",
          picks: kept.favorites.filter((id) => id.length === 64).length,
          marks: (kept.unacceptable ?? []).length,
          link: `dodged://-3/${CURATOR}`,
          registering: false,
          step: "published",
          note: null,
          place: null,
        };
      };
    },
    { CURATOR },
  );
  await page.goto("/");
  await openPublish(page);
  // Open the bound draft and add the game to the developer's curator list.
  await page.getByRole("button", { name: /My Port/ }).click();
  const rec = page.getByRole("region", { name: "Запись и релиз" });
  const addBtn = rec.getByRole("button", {
    name: "Добавить в подборку куратора",
  });
  await expect(addBtn).toBeVisible();
  await addBtn.click();
  await expect(
    rec.getByRole("button", { name: "В вашей подборке куратора", pressed: true }),
  ).toBeVisible();

  const block = page.getByRole("region", { name: "Подборка куратора" });
  await expect(
    block.getByRole("status", { name: "Состав подборки" }),
  ).toHaveText("В подборке 1 игра, меток 0");
  await block.getByLabel("Имя подборки").fill("Студия");
  await block.getByRole("button", { name: "Опубликовать подборку" }).click();
  await expect(block).toContainText(`dodged://-3/${CURATOR}`);
});

test("curator list polls while publishing, shows background notes, hides tip button on own curator, and preserves cleared name", async ({
  page,
}) => {
  await installMock(page, {
    preferences: { favorites: [GAME], unacceptable: [], sharing: false },
    catalog: {
      state: "ready",
      error: null,
      games: [],
      fresh: [],
      freshMore: false,
      curators: [
        {
          gameKey: CURATOR,
          link: `dodged://-3/${CURATOR}`,
          gameId: 9,
          tag: tag(9, CURATOR),
          title: "Моя студия",
          state: "ready",
          error: null,
          frozen: false,
          picks: 1,
          labels: 0,
          own: true,
        },
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock, { CURATOR }) => {
      let reads = 0;
      let onPublish = false;
      (
        window as unknown as { __startPublishPoll?: () => void }
      ).__startPublishPoll = () => {
        onPublish = true;
      };
      mock.handlers.publish_collection_status = () => {
        if (onPublish) reads += 1;
        const done = onPublish && reads >= 2;
        return {
          name: "Моя студия",
          picks: 1,
          marks: 0,
          link: `dodged://-3/${CURATOR}`,
          registering: false,
          step: null,
          note: done ? "Нет связи с сетью TON" : null,
          place: null,
          publication: done ? "unpublished" : "publishing",
          changes: 1,
          auto: true,
        };
      };
    },
    { CURATOR },
  );
  await page.goto("/");
  // Own curator row in CuratorBar hides «Поблагодарить» (policy §4).
  const curators = page.getByRole("region", { name: "Кураторы" });
  await curators.locator("summary").click();
  await expect(
    curators.getByRole("button", { name: "Поблагодарить" }),
  ).toHaveCount(0);
  await expect(
    curators.getByRole("button", { name: "Поделиться" }),
  ).toHaveAttribute("aria-expanded", "false");

  // CuratorListEditor polls while publishing, disables publish, preserves user-cleared name, and surfaces `note`.
  await page.evaluate(() =>
    (window as unknown as { __startPublishPoll: () => void }).__startPublishPoll(),
  );
  await openPublish(page);
  const block = page.getByRole("region", { name: "Подборка куратора" });
  await expect(block).toContainText("Подборка публикуется в TON…");
  const publish = block.getByRole("button", { name: "Опубликовать подборку" });
  await expect(publish).toBeDisabled();
  await expect(publish).toHaveAttribute("aria-busy", "true");
  const name = block.getByLabel("Имя подборки");
  await name.fill("");
  await expect(block.getByRole("alert")).toContainText(
    "Нет связи с сетью TON",
    { timeout: 6_000 },
  );
  await expect(name).toHaveValue("");
  await expect(publish).not.toHaveAttribute("aria-busy", "true");
  await name.fill("Студия");
  await expect(publish).toBeEnabled();
});

test("curator list hides unlaunched favorites from picks and explains why", async ({
  page,
}) => {
  await installMock(page, {
    preferences: { favorites: [GAME, "cd".repeat(32)], unacceptable: [], sharing: false },
    catalog: { state: "ready", error: null, games: [] },
  });
  await replaceAnswers(
    page,
    (mock) => {
      let launchedCount = 0;
      mock.handlers.publish_collection_status = () => ({
        name: "",
        picks: launchedCount,
        skippedUnlaunched: 2 - launchedCount,
        marks: 0,
        link: null,
        registering: false,
        step: null,
        note: null,
        place: null,
      });
      (window as unknown as { __markLaunched: () => void }).__markLaunched = () => {
        launchedCount = 1;
        window.dispatchEvent(new Event("dodged-collection"));
      };
    },
    {},
  );
  await page.goto("/");
  await openPublish(page);
  const block = page.getByRole("region", { name: "Подборка куратора" });
  await expect(block).toContainText("Подборка пока пуста");
  await expect(block).toContainText(
    "Чтобы одобрить игру в подборке, сначала запустите её. Ещё не запускались: 2.",
  );
  // Once one game is launched, it enters picks while the remaining unlaunched one is noted.
  await page.evaluate(() =>
    (window as unknown as { __markLaunched: () => void }).__markLaunched(),
  );
  await expect(
    block.getByRole("status", { name: "Состав подборки" }),
  ).toHaveText("В подборке 1 игра, меток 0");
  await expect(block).toContainText(
    "Ещё не вошли в подборку (нужно запустить игру): 1.",
  );
});
