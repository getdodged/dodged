import { expect, test, type Page } from "@playwright/test";
import { openPublish } from "../screens/stand";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { hex, managedRecord, ownRecords, showcase } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  type MockControl,
  type Scenario,
} from "../screens/mock";

// The element «адрес» (`src/Address.tsx`) and static link safety checks.

/** What the page copied (`clipboard: "ok"`). */
const copied = (page: Page) =>
  page.evaluate(
    () => (window as unknown as { screens: MockControl }).screens.copied,
  );

/** Starts the app on the mock; `window.open` is counted, not performed. */
async function start(page: Page, scenario: Scenario) {
  await installMock(page, scenario);
  await page.addInitScript(() => {
    const opened: string[] = [];
    Object.assign(window, {
      opened,
      open: (url?: string) => {
        opened.push(String(url));
        return null;
      },
    });
  });
  await page.goto("/");
}

const nav = (page: Page, name: string) =>
  page
    .getByRole("navigation")
    .getByRole("button", { name, exact: true })
    .click();

/** No link leads out of the window, and nothing was opened by the page. */
async function expectNoOutsideLinks(page: Page) {
  await expect(page.locator('a[href]:not([href^="#"])')).toHaveCount(0);
  expect(
    await page.evaluate(
      () => (window as unknown as { opened: string[] }).opened,
    ),
  ).toEqual([]);
}

test("an address is copied whole and opened by main from its kind and value", async ({
  page,
}) => {
  await start(page, {
    mine: ownRecords,
    managed: managedRecord,
    clipboard: "ok",
  });
  await openPublish(page);
  const manager = page.getByRole("region", { name: "Управление записью" });
  await manager.getByRole("button", { name: /^Fixture · игра/ }).click();
  await expect(manager).toContainText("в продаже, не заморожена");

  // A page shows the whole address; the button copies the whole of it.
  await expect(manager).toContainText(managedRecord.guardian);
  await manager
    .getByRole("button", { name: "Скопировать адрес запасного кошелька" })
    .click();
  expect(await copied(page)).toEqual([managedRecord.guardian]);

  // «↗»: main gets the kind and the value, never a link.
  await manager
    .getByRole("button", {
      name: "Открыть адрес запасного кошелька в обозревателе TON",
    })
    .click();
  await manager
    .getByRole("button", { name: "Открыть GameKey записи в обозревателе TON" })
    .click();
  expect(await callsOf(page, "app_open_explorer")).toEqual([
    { kind: "address", value: managedRecord.guardian },
    { kind: "address", value: managedRecord.gameKey },
  ]);

  // «Сообщение отправлено»: the hash of the message, a transaction for main.
  await manager
    .getByRole("group", { name: "Продажа" })
    .getByRole("button", { name: "Подписать кошельком DODGED" })
    .click();
  const sent = manager.locator(".notice", { hasText: "Сообщение отправлено" });
  await expect(sent).toContainText(hex(46));
  await sent
    .getByRole("button", { name: "Открыть хеш сообщения в обозревателе TON" })
    .click();
  expect((await callsOf(page, "app_open_explorer")).at(-1)).toEqual({
    kind: "transaction",
    value: hex(46),
  });
  await expectNoOutsideLinks(page);
});

test("a shortened address keeps its whole value, and a refusal of main is shown", async ({
  page,
}) => {
  await start(page, {
    catalog: showcase,
    clipboard: "ok",
    fail: { app_open_explorer: "Обозреватель недоступен (подмена)" },
  });
  const bar = page.getByRole("region", { name: "Кураторы" });
  await bar.locator("summary").click();
  const row = bar.getByRole("listitem").first();
  await row.getByRole("button", { name: "Поблагодарить" }).click();
  await row.getByRole("button", { name: "1,00 $", exact: true }).click();

  // In a row the hash is shortened; its title and the copy are the whole.
  const hash = hex(43);
  const sent = row.locator(".notice", { hasText: "Перевод отправлен" });
  const value = sent.locator(".hash");
  await expect(value.locator("code")).toHaveText(
    `${hash.slice(0, 10)}…${hash.slice(-6)}`,
  );
  await expect(value).toHaveAttribute("title", hash);
  await value
    .getByRole("button", { name: "Скопировать хеш сообщения" })
    .click();
  expect(await copied(page)).toEqual([hash]);

  await value
    .getByRole("button", { name: "Открыть хеш сообщения в обозревателе TON" })
    .click();
  expect(await callsOf(page, "app_open_explorer")).toEqual([
    { kind: "transaction", value: hash },
  ]);
  await expect(sent.getByRole("alert")).toHaveText(
    "Обозреватель недоступен (подмена)",
  );

  // The record of a curator: «↗» next to the button that copies its link.
  await row
    .getByRole("button", {
      name: /^Открыть запись куратора .* в обозревателе TON$/,
    })
    .click();
  expect((await callsOf(page, "app_open_explorer")).at(-1)).toEqual({
    kind: "address",
    value: showcase.curators![0].gameKey,
  });
  await expectNoOutsideLinks(page);
});

test("no obsolete hints or external links appear in pages", async ({
  page,
}) => {
  await start(page, { remember: true });
  await nav(page, "Аккаунт");
  await expect(page.locator(".wallet-card")).toBeVisible();
  await expect(
    page.locator(".notice", { hasText: "тестовую фразу" }),
  ).toHaveCount(0);
  await expect(page.locator(".hint, .hint-ok")).toHaveCount(0);

  const src = fileURLToPath(new URL("../../src/", import.meta.url));
  for (const file of readdirSync(src).filter((name) => name.endsWith(".tsx"))) {
    const text = readFileSync(src + file, "utf8");
    expect(text, file).not.toMatch(/href="https?:|window\.open\(/);
    expect(text, file).not.toMatch(/<Hint\b/);
  }
});
