import { expect, type Page } from "@playwright/test";
import { allAlarms, FREEZE_LINK, hex, raw, updatesScenario } from "./fixtures";
import type { Scenario } from "./mock";
import { expand, openGame, region, shots } from "./stand";

// The block «Обновления» of a game page: `ReleasePanel.tsx` — a frozen
// record, the alarms, «Это не вы? Заморозить» and the guardian's wizard. The offer of an update is on the installation (04-game).
// Every shot cuts the block out of the page of an installed game.

const block = (page: Page) => region(page, "Обновления игры");
const open = async (page: Page) => {
  await openGame(page, "Туманный перевал");
  await expect(block(page)).toBeVisible();
};
const shot = (
  name: string,
  view: Parameters<typeof updatesScenario>[0],
  steps?: (page: Page) => Promise<void>,
  extra: Scenario = {},
) => ({
  name,
  scenario: { ...updatesScenario(view), ...extra },
  target: block,
  steps: async (page: Page) => {
    await open(page);
    await steps?.(page);
  },
});

const foreign = {
  mine: true,
  foreignRelease: hex(53),
  freezeLink: FREEZE_LINK,
};

shots("05-updates", [
  shot("05-updates-05-frozen", { frozen: true }),
  shot("05-updates-09-alarms", { alarms: allAlarms }),
  shot("05-updates-10-foreign-release", foreign),
  shot("05-updates-11-freeze-link", foreign, async (page) => {
    await block(page)
      .getByRole("button", { name: "Это не вы? Заморозить" })
      .click();
    await expect(block(page).locator(".sign-qr img")).toBeVisible();
  }),
  shot("05-updates-12-guardian-wizard", foreign, async (page) => {
    await expand(block(page), "Если ключ издателя украли");
    await block(page)
      .getByLabel("Новый издатель (адрес в цепи 0)")
      .fill(raw(65));
    await expect(
      block(page).getByRole("button", { name: "Разморозить" }),
    ).toBeDisabled();
  }),
  shot(
    "05-updates-13-guardian-link",
    { ...foreign, frozen: true, wizardPublisher: raw(65) },
    async (page) => {
      await expand(block(page), "Если ключ издателя украли");
      await block(page)
        .getByLabel("Новый издатель (адрес в цепи 0)")
        .fill(raw(65));
      await block(page)
        .getByRole("button", { name: "Заморозить и сменить издателя" })
        .click();
      await expect(block(page).locator(".sign-qr img")).toBeVisible();
    },
  ),
  shot(
    "05-updates-14-error",
    { alarms: allAlarms },
    async (page) => {
      await block(page).getByRole("button", { name: "Понятно" }).click();
      await expect(block(page).locator("> p[role=alert]")).toBeVisible();
    },
    {
      fail: {
        release_choose:
          "Не удалось сохранить выбор: файл состояния игры занят другой программой.",
      },
    },
  ),
]);
