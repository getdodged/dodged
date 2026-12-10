import { expect, test } from "@playwright/test";
import { card, draft, publishRecord } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";
import { openPublish } from "../screens/stand";

const GAME_WITH_REQS = "1a".repeat(32);
const GAME_WITHOUT_REQS = "1b".repeat(32);
const WALLET = "kQ" + "W".repeat(46);

test("game page shows system requirements when present and hides card when absent", async ({
  page,
}) => {
  const picked = { summary: "Описание игры", curators: ["Куратор А"] };
  await installMock(page, {
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(GAME_WITH_REQS, 10, "С требованиями", picked),
        card(GAME_WITHOUT_REQS, 11, "Без требований", picked),
      ],
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME_WITH_REQS }) => {
      mock.handlers.catalog_open_page = (args) =>
        args.gameKey === GAME_WITH_REQS
          ? {
              link: `dodged://-3/${GAME_WITH_REQS}`,
              releaseId: 2,
              activationAt: 1_794_270_348,
              hiddenText: null,
              screenshots: [],
              requirements: {
                minimum: {
                  os: "Windows 10 (64-bit)",
                  cpu: "Intel Core i5-10400 / AMD Ryzen 5 3600",
                  ram: "8 ГБ",
                  gpu: "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
                  storage: "25 ГБ SSD",
                },
                recommended: {
                  os: "Windows 11 (64-bit)",
                  cpu: "Intel Core i5-12400F / AMD Ryzen 5 5600",
                  ram: "16 ГБ",
                  gpu: "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
                  storage: "25 ГБ SSD",
                },
              },
            }
          : {
              link: `dodged://-3/${args.gameKey}`,
              releaseId: 1,
              activationAt: 1_794_270_348,
              hiddenText: null,
              screenshots: [],
            };
    },
    { GAME_WITH_REQS },
  );
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");

  await page.getByRole("button", { name: "Подробнее: С требованиями" }).click();
  const reqCard = page.getByRole("region", { name: "Системные требования" });
  await expect(reqCard).toBeVisible();
  await expect(reqCard).toContainText("NVIDIA GeForce GTX 1060");
  await expect(reqCard).toContainText("NVIDIA GeForce RTX 3060");

  await page.getByRole("button", { name: "Назад" }).click();
  await page.getByRole("button", { name: "Подробнее: Без требований" }).click();
  await expect(
    page.getByRole("region", { name: "Системные требования" }),
  ).toHaveCount(0);
});

test("publish wizard fills requirements from presets and reuses previous release selectively on updates", async ({
  page,
}) => {
  const prevPage = {
    title: "Орбита",
    entrypoint: "Orbit.exe",
    summary: "Прежнее описание",
    genres: ["Экшен"],
    requireSeeding: false,
    requirements: {
      minimum: {
        os: "Windows 10 (64-bit)",
        cpu: "Intel Core i5-10400 / AMD Ryzen 5 3600",
        ram: "8 ГБ",
        gpu: "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
        storage: "20 ГБ SSD",
      },
      recommended: {
        ram: "16 ГБ",
        gpu: "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
      },
    },
  };
  const existing = draft({
    id: "aaaaaaaaaaaaaaaa",
    folder: "C:\\Games\\Orbit",
    folderBytes: 12 * 1024 * 1024 * 1024,
    executables: ["Orbit.exe"],
    chosen: "Orbit.exe",
    page: prevPage,
    gameKey: GAME_WITH_REQS,
    link: `dodged://-3/${GAME_WITH_REQS}`,
    record: publishRecord({
      gameId: 12,
      current: {
        manifest: "cc".repeat(32),
        releaseId: 3,
        activationAt: 1_794_270_348,
      },
      mine: true,
    }),
    previous: {
      releaseId: 3,
      page: prevPage,
      images: { cover: null, screenshots: [] },
      canCopyImages: true,
    },
    wallet: WALLET,
  });

  await installMock(page, {
    wallet: { address: WALLET },
    catalog: { state: "ready", error: null, games: [] },
    drafts: [existing],
  });
  await page.goto("/");
  await openPublish(page);

  await page.getByRole("button", { name: /Орбита/ }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });

  // Update mode starts compactly in «Как в прошлом релизе».
  await expect(
    form.getByRole("tab", { name: "Как в прошлом релизе" }),
  ).toHaveAttribute("aria-selected", "true");
  await expect(form).toContainText("NVIDIA GeForce GTX 1060");

  // Click «Изменить» on System Requirements row → opens selective edit mode straight on Requirements.
  await form
    .locator(".publish-summary .row", { hasText: "Системные требования" })
    .getByRole("button", { name: "Изменить" })
    .click();
  await expect(
    form.getByRole("tab", { name: "Изменить выборочно" }),
  ).toHaveAttribute("aria-selected", "true");

  // Apply quick tier preset and verify «изменено» + restore previous works.
  await form.getByRole("button", { name: "Тяжёлая / AAA" }).click();
  await expect(form.getByLabel("Видеокарта")).toHaveValue(
    "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
  );
  await expect(
    form.getByRole("button", { name: "Использовать из релиза №3" }),
  ).toBeVisible();

  await form.getByRole("button", { name: "Использовать из релиза №3" }).click();
  expect(await callsOf(page, "publish_reuse_previous")).toEqual([
    { id: "aaaaaaaaaaaaaaaa", scope: "all" },
  ]);
  await expect(
    form.getByRole("tab", { name: "Как в прошлом релизе" }),
  ).toHaveAttribute("aria-selected", "true");
});
