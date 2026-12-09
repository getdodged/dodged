import { test, expect, type Page } from "@playwright/test";
import { card } from "../screens/fixtures";
import { callsOf, installMock } from "../screens/mock";

// One game, many builds (policy §6): builds that name one game stand on
// «Главная» as one card; it opens the page of the game, the builds the most
// seeded first; a build opens its own page, «Назад» goes back to the game.
const FIRST = "1a".repeat(32);
const SECOND = "1b".repeat(32);
const OTHER = "1c".repeat(32);
const VC = { group: "GTA Vice City", groupKey: "steam:12110" };

async function setup(page: Page) {
  await installMock(page, {
    preferences: { favorites: [], sharing: false },
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(FIRST, 1, "VC Remastered", { ...VC, curators: ["Куратор А"] }),
        card(SECOND, 2, "VC Classic", { ...VC, curators: ["Куратор Б"] }),
        card(OTHER, 3, "Другая игра", { curators: ["Куратор А"] }),
      ],
      fresh: [],
      curators: [],
    },
  });
  await page.goto("/");
}

test("builds of one game are one card that opens the page of the game", async ({
  page,
}) => {
  await setup(page);
  const shelf = page.locator(".shelf.posters");
  await expect(shelf.locator(".tile-title")).toHaveText([
    "GTA Vice City",
    "Другая игра",
  ]);
  await expect(shelf).not.toContainText("VC Remastered");
  await expect(shelf).toContainText("2 сборки");
  await expect(shelf).toContainText("Другая игра");

  await shelf.getByRole("button", { name: "Подробнее: GTA Vice City" }).click();
  const builds = page.locator(".game-builds");
  await expect(builds.getByRole("heading", { name: "GTA Vice City" })).toBeVisible();
  // The mock gives the first asked 100 seeders, the next 90.
  await expect(builds.locator(".list-seeders").first()).toHaveText("Раздают: 100");
  expect(await callsOf(page, "catalog_count_seeders")).toEqual([
    { gameKeys: [FIRST, SECOND] },
  ]);
  const rows = builds.locator(".list-title");
  await expect(rows).toHaveText(["VC Remastered", "VC Classic"]);

  await builds.getByRole("button", { name: /VC Classic/ }).click();
  await expect(page.locator(".game-page h1")).toHaveText("VC Classic");
  await page.getByRole("button", { name: "Назад" }).click();
  await expect(builds.locator(".list-title")).toHaveText([
    "VC Remastered",
    "VC Classic",
  ]);
  await builds.getByRole("button", { name: "Назад" }).click();
  await expect(shelf).toContainText("Другая игра");
});
