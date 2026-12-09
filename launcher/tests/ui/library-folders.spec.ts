import { expect, test, type Page } from "@playwright/test";
import { callsOf, installMock } from "../screens/mock";

// «Папки библиотек» of the settings (`src/SettingsPage.tsx`; the folders
// themselves are `crates/dodged-core/src/libraries.rs`): the list with the
// free space of each disk, «Добавить папку…», «Убрать» of an empty one and
// «Ставить новые игры в».

const settings = async (page: Page) => {
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Настройки", exact: true })
    .click();
};

const DEFAULT = "C:\\Users\\player\\AppData\\Local\\DODGED\\library";

/** The row of the library `path`: its path is the title of its line. */
const row = (page: Page, path: string) =>
  page.locator(".row", { has: page.getByTitle(path, { exact: true }) });

test("a library folder is added, chosen for new games and taken off again", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  await settings(page);

  // The default library alone: its free space, no choice to make.
  await expect(row(page, DEFAULT)).toContainText("Свободно 27,0 ГиБ");
  const choice = page.getByRole("button", { name: "Ставить новые игры в" });
  await expect(choice).toHaveCount(0);

  await page.getByRole("button", { name: "Добавить папку…" }).click();
  await expect(row(page, "D:\\DODGEDLibrary")).toContainText(
    "Свободно 812,0 ГиБ",
  );
  expect(await callsOf(page, "preferences_add_library")).toHaveLength(1);

  await choice.click();
  await page.getByRole("option", { name: "D:\\DODGEDLibrary" }).click();
  await expect(choice).toHaveText("D:\\DODGEDLibrary");
  expect(await callsOf(page, "set_install_library")).toEqual([
    { path: "D:\\DODGEDLibrary" },
  ]);

  await row(page, "D:\\DODGEDLibrary")
    .getByRole("button", { name: "Убрать" })
    .click();
  await expect(row(page, "D:\\DODGEDLibrary")).toHaveCount(0);
  await expect(choice).toHaveCount(0);
  expect(await callsOf(page, "preferences_remove_library")).toEqual([
    { path: "D:\\DODGEDLibrary" },
  ]);
});

test("a folder with games stays, and a refusal of main shows under the list", async ({
  page,
}) => {
  const games = "E:\\Games";
  await installMock(page, {
    libraries: {
      folders: [
        {
          path: "C:\\Users\\player\\AppData\\Local\\DODGED\\library",
          freeBytes: 27 * 2 ** 30,
          default: true,
          inUse: true,
        },
        { path: games, freeBytes: null, default: false, inUse: true },
      ],
      install: games,
    },
    fail: {
      preferences_add_library:
        "Диск этой папки не хранит права доступа (FAT32, exFAT): выберите диск NTFS",
    },
  });
  await page.goto("/");
  await settings(page);

  // Its disk is away: no free space is named; games lie in it: it stays.
  await expect(row(page, games)).not.toContainText("Свободно");
  await expect(
    row(page, games).getByRole("button", { name: "Убрать" }),
  ).toBeDisabled();
  await expect(
    page.getByRole("button", { name: "Ставить новые игры в" }),
  ).toHaveText(games);

  await page.getByRole("button", { name: "Добавить папку…" }).click();
  await expect(page.getByRole("alert")).toContainText("выберите диск NTFS");
});
