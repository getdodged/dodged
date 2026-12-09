import { expect } from "@playwright/test";
import {
  COPY,
  download,
  EXPRESS,
  libraryGames,
  ORPHAN,
  PASS,
  showcase,
  SIGNAL,
} from "./fixtures";
import type { Scenario } from "./mock";
import { nav, shots } from "./stand";

// «Библиотека» and «Избранное»: `GamesPage.tsx` with `page="library"`.

/** Installed with an update offered, downloading, waiting for originals, a
 * favorite and an orphan. */
const full: Scenario = {
  catalog: showcase,
  preferences: { favorites: [COPY, SIGNAL], sharing: false },
  sharing: {
    installedGames: [SIGNAL, ORPHAN],
    availableUpdates: [SIGNAL],
    libraryGames: [libraryGames.signal, libraryGames.pass],
    downloads: [
      download(1, EXPRESS, { verifiedBytes: 293_601_280 }),
      download(2, PASS, { state: "completed", verifiedBytes: 734_003_200 }),
    ],
  },
};

shots("03-library", [
  {
    name: "03-library-01-empty",
    scenario: { catalog: showcase },
    steps: async (page) => {
      await nav(page, "Библиотека");
      await expect(
        page.getByRole("heading", { name: "Ничего не нашлось" }),
      ).toBeVisible();
    },
  },
  {
    name: "03-library-02-favorites-empty",
    scenario: { catalog: showcase },
    steps: async (page) => {
      await nav(page, "Библиотека");
      await page.getByRole("button", { name: /^Избранные/ }).click();
      await expect(
        page.getByRole("heading", { name: "Здесь пока тихо" }),
      ).toBeVisible();
    },
  },
  {
    name: "03-library-03-games",
    mobile: true,
    scenario: full,
    steps: async (page) => {
      await nav(page, "Библиотека");
      await expect(page.locator(".game-tile")).toHaveCount(5);
      await expect(
        page.locator(".lib-tile", {
          has: page.locator('.state-badge[aria-label="Есть обновление"]'),
        }),
      ).toHaveCount(1);
      // The library tile is short: no price, genres or text chips of state.
      await expect(page.locator(".lib-tile .game-price-tag")).toHaveCount(0);
      await expect(page.locator(".lib-tile .chip")).toHaveCount(0);
    },
  },
  {
    name: "03-library-04-favorites",
    scenario: full,
    steps: async (page) => {
      await nav(page, "Библиотека");
      await page.getByRole("button", { name: /^Избранные/ }).click();
      await expect(page.locator(".game-tile")).toHaveCount(2);
    },
  },
]);
