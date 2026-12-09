import { expect } from "@playwright/test";
import {
  download,
  EXPRESS,
  hex,
  PASS,
  showcase,
  SIGNAL,
  COPY,
} from "./fixtures";
import { nav, shots } from "./stand";

// «Загрузки»: `DownloadsPage.tsx` — one row per game (showcase cache objects
// with `gameKey === null` are omitted), with its progress, peers and buttons.

shots("06-downloads", [
  {
    name: "06-downloads-01-empty",
    scenario: { catalog: showcase },
    steps: async (page) => {
      await nav(page, "Загрузки");
      await expect(
        page.getByRole("button", { name: "Открыть каталог" }),
      ).toBeVisible();
    },
  },
  {
    name: "06-downloads-02-queue",
    mobile: true,
    scenario: {
      catalog: showcase,
      sharing: {
        requested: true,
        active: true,
        mode: "public",
        peers: 6,
        downloads: [
          // Downloading: two packs of one game make one row.
          download(1, SIGNAL, { verifiedBytes: 293_601_280, peers: 4 }),
          download(2, SIGNAL, {
            state: "completed",
            verifiedBytes: 104_857_600,
            totalBytes: 104_857_600,
            peers: 2,
          }),
          // Checked and being installed.
          download(3, EXPRESS, {
            state: "completed",
            installing: true,
            verifiedBytes: 734_003_200,
            peers: 1,
          }),
          // Failed; a retry is offered.
          download(4, PASS, {
            state: "failed",
            verifiedBytes: 52_428_800,
            peers: 0,
            error: "Раздающие не найдены за 10 минут. Попробуйте позже.",
          }),
          // Failed while a sibling object is being checked: the retry waits.
          download(5, COPY, {
            state: "failed",
            verifiedBytes: 0,
            totalBytes: 10_485_760,
            error: "Пир прислал неверные данные и заблокирован.",
          }),
          download(6, COPY, {
            state: "completed",
            installing: true,
            verifiedBytes: 209_715_200,
            totalBytes: 209_715_200,
          }),
          // Done: the card can be opened.
          download(7, hex(16), {
            state: "completed",
            verifiedBytes: 1_288_490_188,
            totalBytes: 1_288_490_188,
            peers: 1,
          }),
          // The showcase's own objects and a game no catalogue names.
          download(8, null, {
            verifiedBytes: 61_440,
            totalBytes: 262_144,
            peers: 2,
          }),
          download(9, hex(19), {
            verifiedBytes: 0,
            totalBytes: 0,
            peers: 0,
          }),
        ],
      },
    },
    steps: async (page) => {
      await nav(page, "Загрузки");
      // The objects of the showcase are a background cache: no row for them.
      await expect(page.locator(".network-download-row")).toHaveCount(6);
    },
  },
]);
