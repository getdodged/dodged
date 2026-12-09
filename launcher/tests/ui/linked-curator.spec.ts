import { test, expect, type Page } from "@playwright/test";
import { board, BOARD_NEW, card, PASS, showcase } from "../screens/fixtures";
import {
  callsOf as calls,
  installMock,
  replaceAnswers,
  type Scenario,
} from "../screens/mock";

/** A PNG of one pixel. */
const PIXEL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const HERO = "e1".repeat(32);
const COVER = "e2".repeat(32);

const withBoard: Scenario = { catalog: { ...showcase, board } };

/** The launcher was opened with a link `dodged://` to `record`; main
 * answers `linked` for it when given, as for a list off the Board. */
async function openLink(
  page: Page,
  scenario: Scenario,
  record: string,
  linked?: unknown,
) {
  await installMock(page, scenario);
  await replaceAnswers(
    page,
    (mock, { record, linked }) => {
      let given = false;
      mock.handlers.link_take = () => {
        if (given) return null;
        given = true;
        return { record };
      };
      if (linked) mock.handlers.catalog_linked = () => linked;
    },
    { record, linked },
  );
  await page.goto("/");
}

// A link to a curator list opens its card with one «Подписаться»; the
// subscription is the same `catalog_subscribe` as on the Board.
test("a link to a curator opens its card with «Подписаться»", async ({
  page,
}) => {
  await openLink(page, withBoard, BOARD_NEW);
  const curator = page.getByRole("article", { name: "Свежие порты" });
  await expect(curator).toBeVisible();
  await expect(page.locator(".game-page")).not.toContainText("не выбирали");
  expect(await calls(page, "catalog_linked")).toContainEqual({
    gameKey: BOARD_NEW,
  });
  // One button: no copy of the address the player came by.
  await expect(curator.getByRole("button")).toHaveText(["Подписаться"]);
  await expect(curator).not.toContainText("место до");
  // What the list picks shows under the card, as tiles of the showcase.
  const picks = page.getByRole("region", {
    name: "Что в подборке: Свежие порты",
  });
  await expect(picks.locator(".game-tile")).toHaveCount(2);
  await curator.getByRole("button", { name: "Подписаться" }).click();
  expect(await calls(page, "catalog_subscribe")).toEqual([
    { address: `dodged://-3/${BOARD_NEW}` },
  ]);
  // The card stays with «Подписан» pressed.
  await expect(
    curator.getByRole("button", { name: "Подписан", pressed: true }),
  ).toBeVisible();
});

// A curator list off the Board has no place: no day of a place.
test("a link to a curator off the Board names no place", async ({ page }) => {
  const key = "0d".repeat(32);
  await openLink(page, withBoard, key, {
    ...board[0],
    gameKey: key,
    link: `dodged://-3/${key}`,
    title: "Не с доски",
    picks: 0,
    games: [],
    picked: [],
    until: 0,
  });
  const curator = page.getByRole("article", { name: "Не с доски" });
  await expect(curator).toBeVisible();
  await expect(curator).not.toContainText("место до");
  await expect(page.locator(".board-picks")).toHaveCount(0);
});

// A record that is no curator list stays the page of a record.
test("a link to a game opens the page of the game", async ({ page }) => {
  await openLink(page, withBoard, PASS);
  await expect(page.locator(".game-title h1")).toHaveText("Туманный перевал");
  await expect(page.locator(".curator-card")).toHaveCount(0);
});

// The page of a game names the lists of the Board that pick it, each with
// «Подписаться», from the Board the window has already.
test("the page of a game names the lists of the Board that pick it", async ({
  page,
}) => {
  await installMock(page, withBoard);
  await page.goto("/");
  await page
    .getByRole("button", { name: /Туманный перевал/ })
    .first()
    .click();
  const line = page.locator(".game-board-picks");
  await expect(line).toHaveText(
    "Есть в подборках с доски:Свежие портыПодписаться",
  );
  await line.getByRole("button", { name: "Подписаться" }).click();
  expect(await calls(page, "catalog_subscribe")).toEqual([
    { address: `dodged://-3/${BOARD_NEW}` },
  ]);
  await expect(line).toHaveCount(0);
});

// The top of the page: the Library Hero under the title once main has it;
// without it the cover, blurred; without pictures the plain card.
test("the top of a game page stands on its Library Hero", async ({ page }) => {
  const games = [
    card("0a".repeat(32), 10, "С фоном", {
      curators: ["Куратор А"],
      hero: { blake3: HERO, size: 68 },
      cover: { blake3: COVER, size: 68 },
    }),
    card("0b".repeat(32), 11, "С обложкой", {
      curators: ["Куратор А"],
      cover: { blake3: COVER, size: 68 },
    }),
    card("0c".repeat(32), 12, "Без картинок", { curators: ["Куратор А"] }),
  ];
  await installMock(page, { catalog: { ...showcase, games } });
  await replaceAnswers(
    page,
    (mock, PIXEL) => {
      mock.handlers.catalog_image = () => PIXEL;
    },
    PIXEL,
  );
  await page.goto("/");
  const top = page.locator(".game-top");
  const open = async (title: string) => {
    await page
      .getByRole("button", { name: new RegExp(title) })
      .first()
      .click();
    await expect(page.locator(".game-title h1")).toHaveText(title);
  };
  await open("С фоном");
  await expect(top).toHaveClass("game-top art");
  await expect(top.locator("img.game-backdrop")).toHaveAttribute("src", PIXEL);
  await page.keyboard.press("Escape");
  await open("С обложкой");
  await expect(top).toHaveClass("game-top art soft");
  await page.keyboard.press("Escape");
  await open("Без картинок");
  await expect(top).toHaveClass("game-top");
  await expect(top.locator("img")).toHaveCount(0);
});
