import { expect, type Page } from "@playwright/test";
import { board, BOARD_WEST, boardOffer, PASS, showcase } from "./fixtures";
import { region, shots } from "./stand";

// A link `dodged://` the launcher was opened with (`link_take`, App.tsx):
// a curator list shows its card with one «Подписаться» (`catalog_linked`),
// any other record — the page of its game. The subscription by the card is
// checked in `tests/ui/linked-curator.spec.ts`.

const catalog = { ...showcase, board, boardOffer };
const card = (page: Page) =>
  page.getByRole("article", { name: "Куратор Запад" });

shots("15-link", [
  {
    name: "15-link-01-curator",
    mobile: true,
    scenario: { catalog, link: { record: BOARD_WEST } },
    steps: async (page) => {
      await expect(card(page)).toBeVisible();
      await expect(card(page).getByRole("button")).toHaveText(["Подписаться"]);
      await expect(
        region(page, "Что в подборке: Куратор Запад").locator(".game-tile"),
      ).toHaveCount(3);
    },
  },
  {
    name: "15-link-02-game",
    scenario: { catalog, link: { record: PASS } },
    steps: async (page) => {
      await expect(page.locator(".game-title h1")).toHaveText(
        "Туманный перевал",
      );
      await expect(page.locator(".curator-card")).toHaveCount(0);
    },
  },
]);
