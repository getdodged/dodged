import { test, expect, type Page } from "@playwright/test";
import { card } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";

const GAME = "0a".repeat(32);
const HIDDEN = "0b".repeat(32);
const [HERE, LATE, FOREIGN] = ["a1", "a2", "a3"].map((n) => n.repeat(32));
const AT = 1_794_270_348;
const HIDDEN_TEXT = "Текст страницы скрыт: в нём ссылка, контакт или реклама";
/** A PNG of one pixel. */
const PIXEL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

// The page of a game (policy §6) on the shared mock: two picked games; the
// page of the first names three screenshots — one main has, one that never
// comes, one main would give as an SVG (it never does; the window must not
// show it anyway).
async function setup(page: Page) {
  const picked = { summary: "Описание игры", curators: ["Куратор А"] };
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME, 10, "Игра со скриншотами", picked),
        card(HIDDEN, 11, "Игра №11", { ...picked, summary: "" }),
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME, HERE, LATE, FOREIGN, AT, HIDDEN_TEXT, PIXEL }) => {
      mock.handlers.catalog_open_page = (args) =>
        args.gameKey === GAME
          ? {
              releaseId: 4,
              activationAt: AT,
              hiddenText: null,
              screenshots: [HERE, LATE, FOREIGN].map((blake3) => ({
                blake3,
                size: 68,
              })),
            }
          : {
              releaseId: 1,
              activationAt: null,
              hiddenText: HIDDEN_TEXT,
              screenshots: [],
            };
      mock.handlers.catalog_image = (args) =>
        args.blake3 === HERE
          ? PIXEL
          : args.blake3 === FOREIGN
            ? "data:image/svg+xml;base64,PHN2ZyB4bWxucz0naHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmcnLz4="
            : null;
    },
    { GAME, HERE, LATE, FOREIGN, AT, HIDDEN_TEXT, PIXEL },
  );
  await page.goto("/");
}

const calls = callsOf;

// The screenshots of a page are asked for when the page of the game opens,
// not on the showcase; they stand in a strip under the description, each
// once main has it. One that does not come in time leaves its place, and the
// page works without it. Only a still PNG, JPEG or WebP gets into an `img`.
test("the page of a game shows its release and a strip of screenshots", async ({
  page,
}) => {
  await setup(page);
  await page.clock.install();
  await expect(
    page.getByRole("button", { name: "Подробнее: Игра со скриншотами" }),
  ).toBeVisible();
  expect(await calls(page, "catalog_open_page")).toEqual([]);
  await page
    .getByRole("button", { name: "Подробнее: Игра со скриншотами" })
    .click();
  const details = page.locator(".game-page");
  const day = await page.evaluate(
    (at) => new Date(at * 1000).toLocaleDateString("ru-RU"),
    AT,
  );
  await expect(details.locator(".game-title")).toHaveText("Игра со скриншотами");
  await expect(details.locator(".game-version")).toHaveText(
    `Релиз №4 от ${day}`,
  );
  expect(await calls(page, "catalog_open_page")).toEqual([{ gameKey: GAME }]);
  const strip = details.getByRole("list", { name: "Скриншоты" });
  await expect(strip.getByRole("img", { name: "Скриншот 1" })).toHaveAttribute(
    "src",
    PIXEL,
  );
  // The two others wait in their places.
  await expect(strip.getByRole("listitem")).toHaveCount(3);
  await expect(strip.getByRole("img")).toHaveCount(1);
  await expect(details.locator(".notice.warn")).toHaveCount(0);
  await expect(details).toContainText("Описание игры");
  // The wait runs out: the places of the missing ones are gone.
  for (let asked = 0; asked < 31; asked++) await page.clock.fastForward(3100);
  await expect(strip.getByRole("listitem")).toHaveCount(1);
  await expect(strip.getByRole("img")).toHaveCount(1);
  expect(await calls(page, "catalog_open_page")).toHaveLength(1);
});

// Policy §6: a page whose text failed the text filter says so in one line.
test("the page of a game says that its text is hidden", async ({ page }) => {
  await setup(page);
  await page.getByRole("button", { name: "Подробнее: Игра №11" }).click();
  const details = page.locator(".game-page");
  await expect(details.locator(".game-description .notice.warn")).toHaveText(
    HIDDEN_TEXT,
  );
  await expect(details.locator(".game-title")).toHaveText("Игра №11");
  await expect(details.locator(".game-version")).toHaveText("Релиз №1");
  await expect(details.getByRole("list", { name: "Скриншоты" })).toHaveCount(0);
});
