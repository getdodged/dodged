import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import { launcherBuild } from "../screens/fixtures";
import { callsOf, installMock } from "../screens/mock";

/** The status line of main; what a test does not name is absent. */
type Update = Pick<
  api.LauncherUpdate,
  "state" | "message" | "installable" | "installed" | "previous"
> &
  Partial<api.LauncherUpdate>;

const RECORD = "80".repeat(32);

// `changes` is the list of changed paths main gave once: the page must not
// show it even when an answer still carries it.
const version = (
  over: Partial<api.LauncherVersion> & { changes?: unknown } = {},
): api.LauncherVersion => ({
  record: RECORD,
  gameId: 4,
  releaseId: 2,
  manifest: "fa".repeat(32),
  activationAt: 1_800_000_000,
  offer: { state: "offered" },
  conditions: {
    hold: 86_400,
    left: 0,
    keysOk: true,
    supportOk: true,
    sources: true,
    built: null,
  },
  text: "Релиз прошёл проверку: версию можно установить",
  version: "0.2.0",
  problem: null,
  installed: false,
  staged: false,
  built: null,
  ...over,
});

// The page «Лаунчер» on the shared mock: main writes the status line and the
// canonical record versions; the window shows the rule (pinned keys, intact
// support file & BLAKE3-verified sources, 24h public hold, reproducible build)
// and asks main to install, restart, check a file or roll back.
async function setup(
  page: Page,
  update: Update,
  versions: api.LauncherVersions,
  extra: {
    refuse?: string;
    returns?: Record<string, unknown>;
  } = {},
) {
  await installMock(page, {
    update: {
      running: null,
      publisherChanged: null,
      ...update,
    },
    versions,
    returns: extra.returns,
    fail: {
      launcher_diff: "исходники версии не получены",
      ...(extra.refuse && {
        launcher_install: extra.refuse,
        launcher_restart: extra.refuse,
        launcher_rollback: extra.refuse,
      }),
    },
  });
  await page.goto("/");
}

const open = (page: Page) =>
  page.locator("nav .nav-item", { hasText: "Лаунчер" }).click();
const running = (page: Page) =>
  page.getByRole("region", { name: "Работает сейчас" });
const openStep = (page: Page) =>
  page.getByRole("button", { name: "Открыть шаг fafafafafa…fafafa" }).click();

test("a release inside its 24h hold cannot be installed yet", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "pending",
      message: "Осталось ждать 3 ч 00 мин после публикации · лаунчер №4",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      running: {
        version: "0.1.13",
        manifest: "9c1e" + "0".repeat(56) + "a7b8",
        exe: "3413cb11" + "0".repeat(56),
        built: null,
      },
      previous: null,
    },
    {
      versions: [
        version({
          offer: { state: "wait", left: 10_800 },
          conditions: {
            hold: 86_400,
            left: 10_800,
            keysOk: true,
            supportOk: true,
            sources: true,
            built: null,
          },
          text: "Осталось ждать 3 ч 00 мин после публикации",
        }),
      ],
      checkedAt: 1_800_000_000,
    },
  );
  await open(page);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Лаунчер");
  // What runs now, with its hashes.
  await expect(running(page)).toContainText(
    "лаунчер №4, релиз №1 · версия 0.1.13 · manifestHash 9c1e000000…00a7b8",
  );
  await expect(running(page)).toContainText("BLAKE3 EXE по релизу 3413cb1100…");
  const item = page.locator(".repo-log > li");
  await expect(item).toContainText(
    "Запись лаунчера №4 · релиз №2 · версия 0.2.0",
  );
  await expect(item.locator(".chip").first()).toHaveText("обновление");
  const marks = [
    "ключи записи совпадают",
    "исходники проверены",
    "24 ч: осталось 3 ч 00 мин",
  ];
  await expect(
    item.getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText(marks);
  // A version the rule does not offer has no install button in the history…
  await expect(
    page.getByRole("button", { name: "Установить эту версию" }),
  ).toHaveCount(0);
  // …and a disabled one inside the open step.
  await openStep(page);
  const step = page.locator(".launcher-step");
  await expect(step.locator(".repo-commit-title")).toContainText(
    "версия 0.2.0",
  );
  await expect(
    step.getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText(marks);
  await expect(
    step.getByRole("button", { name: "Установить эту версию" }),
  ).toBeDisabled();
  await expect(step.locator(".primary-button")).toHaveCount(0);
  // No button skips the rule, and no voting or reviewer widgets exist.
  await expect(
    page.getByRole("button", { name: "Обновить сейчас" }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("region", { name: "Мои проверяющие" }),
  ).toHaveCount(0);
  await expect(page.locator(".launcher-step textarea")).toHaveCount(0);
  await expect(page.locator(".launcher-update-line")).toHaveCount(0);
  await page.locator("nav .nav-item", { hasText: "Настройки" }).click();
  await expect(page.locator(".settings-page")).toBeVisible();
  await expect(page.locator(".settings-page")).not.toContainText(
    "Версии лаунчера",
  );
});

test("a release waiting for sources, or with changed keys or support file, shows why", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "pending",
      message: "Ждём исходники · лаунчер №4",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: null,
    },
    {
      versions: [
        version({
          manifest: "f1".repeat(32),
          offer: { state: "noSources" },
          conditions: {
            hold: 86_400,
            left: 86_400,
            keysOk: true,
            supportOk: null,
            sources: false,
            built: null,
          },
          text: "Ждём исходники",
        }),
        version({
          manifest: "f2".repeat(32),
          offer: { state: "keysChanged" },
          conditions: {
            hold: 86_400,
            left: 0,
            keysOk: false,
            supportOk: true,
            sources: true,
            built: null,
          },
          text: "Ключи записи не совпадают с этой сборкой",
        }),
        version({
          manifest: "f3".repeat(32),
          offer: { state: "supportChanged" },
          conditions: {
            hold: 86_400,
            left: 0,
            keysOk: true,
            supportOk: false,
            sources: true,
            built: null,
          },
          text: "Файл поддержки в релизе отличается от этой сборки",
        }),
      ],
      checkedAt: 1_800_000_000,
    },
  );
  await open(page);
  const rows = page.locator(".repo-log > li");
  await expect(
    rows.nth(0).getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText([
    "ключи записи совпадают",
    "ждём исходники",
    "24 ч: осталось 1 дн 0 ч",
  ]);
  await expect(
    rows.nth(1).getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText([
    "ключи записи изменились",
    "исходники проверены",
    "24 ч прошли",
  ]);
  await expect(
    rows.nth(2).getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText([
    "ключи записи совпадают",
    "файл поддержки отличается",
    "24 ч прошли",
  ]);
  await expect(
    page.getByRole("button", { name: "Установить эту версию" }),
  ).toHaveCount(0);
});

test("an offered release opens from the footer and main confirms the install", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "offered",
      message: "Есть новая версия лаунчера: откройте страницу «Лаунчер»",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: null,
    },
    {
      versions: [
        version({
          changes: {
            added: ["src/new.rs"],
            removed: [],
            changed: ["src/updater.rs"],
            addedCount: 1,
            removedCount: 0,
            changedCount: 1,
            base: null,
          },
        }),
      ],
      checkedAt: 1_800_000_000,
    },
    { refuse: "Установка отменена: она не подтверждена в окне DODGED." },
  );
  const line = page.locator(".launcher-update-line");
  await expect(line).toContainText("Есть новая версия лаунчера");
  await line.getByRole("button", { name: "Открыть" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Лаунчер");
  // The old list of changed paths is gone: the diff of the step replaces it.
  await expect(page.locator(".launcher-changes")).toHaveCount(0);
  // The one glossy button of the screen, in the row of the offered version.
  const install = page.getByRole("button", { name: "Установить эту версию" });
  await expect(install).toHaveClass(/primary-button/);
  await expect(page.locator(".primary-button")).toHaveCount(1);
  await install.click();
  await expect
    .poll(() => callsOf(page, "launcher_install"))
    .toEqual([{ gameKey: RECORD }]);
  await expect(
    page
      .getByRole("region", { name: "Исходники" })
      .getByRole("alert")
      .filter({ hasText: "не подтверждена" }),
  ).toContainText("не подтверждена в окне DODGED");
  // The same button in the open step; main is asked again.
  await openStep(page);
  const item = page.locator(".launcher-step");
  await expect(item.getByRole("alert").first()).toContainText(
    "исходники версии не получены",
  );
  await item.getByRole("button", { name: "Установить эту версию" }).click();
  await expect
    .poll(async () => (await callsOf(page, "launcher_install")).length)
    .toBe(2);
  await expect(
    item.getByRole("alert").filter({ hasText: "не подтверждена" }),
  ).toBeVisible();
});

test("reproducible build comparison and checking a local file work without voting", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "offered",
      message: "Есть новая версия лаунчера: откройте страницу «Лаунчер»",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: null,
    },
    {
      versions: [version()],
      checkedAt: 1_800_000_000,
    },
    {
      returns: {
        launcher_compare_build: launcherBuild,
        launcher_check_file: {
          name: "dodged.exe",
          blake3: "aa".repeat(32),
          matches: "release",
          text: "Совпадает с релизом лаунчера №4 (релиз №2)",
        },
      },
    },
  );
  await open(page);
  await running(page)
    .locator("summary", { hasText: "Хеши и проверка файла" })
    .click();
  await running(page).getByRole("button", { name: "Проверить файл…" }).click();
  await expect(running(page).getByRole("status")).toContainText(
    "Совпадает с релизом лаунчера №4",
  );
  await openStep(page);
  const step = page.locator(".launcher-step");
  await step.getByRole("tab", { name: "Сборка" }).click();
  await step.getByRole("button", { name: "Сверить мою сборку…" }).click();
  await expect(step.locator(".build-files")).toBeVisible();
  await expect(step).toContainText("dodged.exe");
});

test("a ready version restarts from the footer and rollback works from Running", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "ready",
      message:
        "Версия «лаунчер №4, релиз №2» готова к перезапуску · без подписи Authenticode",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: "версия из установщика",
    },
    {
      versions: [],
      checkedAt: null,
    },
    { refuse: "запись лаунчера заморожена: перезапуск в новую версию отменён" },
  );
  const line = page.locator(".launcher-update-line");
  await expect(line).toContainText("готова к перезапуску");
  await line.getByRole("button", { name: "Перезапустить" }).click();
  await expect.poll(() => callsOf(page, "launcher_restart")).toHaveLength(1);
  await expect(line).toContainText("запись лаунчера заморожена");
  await open(page);
  const card = running(page);
  await expect(
    card.getByRole("button", { name: "Перезапустить" }),
  ).toBeVisible();
  await expect(card).toContainText("Прежняя версия (версия из установщика)");
  await card.getByRole("button", { name: "Вернуть прежнюю версию" }).click();
  await expect.poll(() => callsOf(page, "launcher_rollback")).toHaveLength(1);
});

// The journal of installs noticed another publisher of the own record: the
// page says so in «Работает сейчас»; there is no mark «the same publisher».
test("a change of the record's publisher is shown on the page", async ({
  page,
}) => {
  await setup(
    page,
    {
      state: "nothing",
      message: "Новых версий лаунчера нет",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: null,
      publisherChanged: 1_800_000_000,
    },
    { versions: [], checkedAt: 1_800_000_000 },
  );
  await open(page);
  await expect(running(page).getByRole("alert")).toContainText(
    "Издатель записи сменился (замечено",
  );
});

// A failed read is said, not passed off as «no versions» (audit UI3).
test("a failed read is an error, not an empty list", async ({ page }) => {
  await installMock(page, {
    update: {
      state: "nothing",
      message: "Новых версий нет",
      installable: true,
      installed: "лаунчер №4, релиз №1",
      previous: null,
      running: null,
      publisherChanged: null,
    },
  });
  await page.goto("/");
  await open(page);
  const card = page.getByRole("region", { name: "Исходники" });
  await expect(card.getByRole("alert").first()).toContainText("недоступн");
  await expect(card).not.toContainText("релизов пока нет");
});
