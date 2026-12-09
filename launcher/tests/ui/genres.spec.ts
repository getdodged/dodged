import { expect, test } from "@playwright/test";
import { card, curators } from "../screens/fixtures";
import { installMock } from "../screens/mock";

const key = (n: number) => n.toString(16).padStart(2, "0").repeat(32);

test("organic genres merge synonyms, support Port and Recomp, render icons, and filter junk", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      curators,
      games: [
        card(key(1), 1, "Альфа", {
          genres: ["action", "port", "фывапролд", "18+", "TEST"],
          curators: ["Куратор Север"],
        }),
        card(key(2), 2, "Бета", {
          genres: ["экшн", "Recomp", "СУПЕРМЕГАСПАМ", "Колбаса"],
          curators: ["Куратор Север"],
        }),
        card(key(3), 3, "Гамма", {
          genres: ["decomp", "Киберпанк"],
          curators: ["Куратор Север"],
        }),
        card(key(4), 4, "Дельта", {
          genres: ["Порты", "Киберпанк"],
          curators: ["Куратор Север"],
        }),
      ],
    },
  });
  await page.goto("/");

  const categories = page.locator(".categories");
  await expect(categories).toBeVisible();
  const labels = await categories.locator(".category").allInnerTexts();
  expect(labels).toEqual(
    expect.arrayContaining(["Экшен", "Порт", "Recomp", "Киберпанк"]),
  );
  expect(labels).toHaveLength(4);
  for (const junk of ["фывапролд", "18+", "TEST", "СУПЕРМЕГАСПАМ", "Колбаса"]) {
    expect(labels).not.toContain(junk);
  }
  // Every sphere carries a semantic SVG icon.
  await expect(categories.locator(".category svg")).toHaveCount(4);

  // Clicking «Порт» matches both «port» and «Порты».
  await categories.getByRole("button", { name: "Порт" }).click();
  await expect(page.locator(".game-tile")).toHaveCount(2);
  await expect(page.locator(".game-tile", { hasText: "Альфа" })).toBeVisible();
  await expect(page.locator(".game-tile", { hasText: "Дельта" })).toBeVisible();

  // Clicking «Recomp» matches both «Recomp» and «decomp».
  await categories.getByRole("button", { name: "Recomp" }).click();
  await expect(page.locator(".game-tile")).toHaveCount(2);
  await expect(page.locator(".game-tile", { hasText: "Бета" })).toBeVisible();
  await expect(page.locator(".game-tile", { hasText: "Гамма" })).toBeVisible();

  // Clicking community tag «Киберпанк» matches its games.
  await categories.getByRole("button", { name: "Киберпанк" }).click();
  await expect(page.locator(".game-tile")).toHaveCount(2);
  await expect(page.locator(".game-tile", { hasText: "Гамма" })).toBeVisible();
  await expect(page.locator(".game-tile", { hasText: "Дельта" })).toBeVisible();
});

test("multi-build games sharing one groupKey count once for custom tag emergence", async ({
  page,
}) => {
  const sameGroup = "g1".repeat(32);
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      curators,
      games: [
        card(key(11), 11, "Сборка один", {
          genres: ["Стимпанк"],
          curators: ["Куратор Север"],
          groupKey: sameGroup,
        }),
        card(key(12), 12, "Сборка два", {
          genres: ["Стимпанк"],
          curators: ["Куратор Север"],
          groupKey: sameGroup,
        }),
        card(key(13), 13, "Другая игра", {
          genres: ["Головоломка"],
          curators: ["Куратор Север"],
        }),
      ],
    },
  });
  await page.goto("/");

  const categories = page.locator(".categories");
  await expect(categories.locator(".category")).toHaveCount(1);
  await expect(categories.locator(".category").first()).toHaveText(
    "Головоломка",
  );
});

test("home genre spheres stay strictly in one single row on desktop and narrow viewports", async ({
  page,
}) => {
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      curators,
      games: [
        card(key(21), 21, "Игра 1", {
          genres: ["Выживание", "Приключения", "Симулятор", "Стратегия"],
          curators: ["Куратор Север"],
        }),
        card(key(22), 22, "Игра 2", {
          genres: ["Хоррор", "Шутер", "Экшен", "RPG"],
          curators: ["Куратор Север"],
        }),
      ],
    },
  });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");

  const orbs = page.locator(".categories .category");
  await expect(orbs).toHaveCount(8);

  const checkSingleRow = async () => {
    const boxes = await orbs.evaluateAll((els) =>
      els.map((el) => {
        const r = el.getBoundingClientRect();
        return { y: Math.round(r.y), h: Math.round(r.height) };
      }),
    );
    expect(new Set(boxes.map((b) => b.y)).size).toBe(1);
  };

  await checkSingleRow();
  await page.setViewportSize({ width: 720, height: 800 });
  await checkSingleRow();
});
