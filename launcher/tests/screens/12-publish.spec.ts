import { expect, type Page } from "@playwright/test";
import {
  boardExpired,
  boardFull,
  boardOwn,
  boundDraft,
  draft,
  friendly,
  managedRecord,
  ownRecords,
  packed,
  PUBLISHED,
  publishPage,
  publishRecord,
  raw,
  SIGNAL,
} from "./fixtures";
import { callsOf, type Scenario } from "./mock";
import { expand, openPublish, region, shots } from "./stand";

// «Публикация»: `PublishWizard.tsx` — drafts, the form «Игра» with its two
// signatures («Создать запись», «Опубликовать релиз»), the record of a draft
// and the result of a signature (`SignQr` of `AddressQr.tsx`);
// `RecordManager.tsx` («Управление записью») and `CuratorListEditor.tsx`
// («Подборка куратора»).

const open = async (page: Page) => {
  await openPublish(page);
  await expect(region(page, "Черновики")).toBeVisible();
};
const form = (page: Page) => region(page, /^Игра$/);
const record = (page: Page) => region(page, "Запись и релиз");
const manager = (page: Page) => region(page, "Управление записью");
const collection = (page: Page) => region(page, "Подборка куратора");
const board = (page: Page) =>
  collection(page).getByRole("group", { name: "Доска кураторов" });
/** Opens a saved draft by the name on its button. */
const openDraft = async (page: Page, name = "Fixture") => {
  await open(page);
  await region(page, "Черновики")
    .getByRole("button", { name: new RegExp(`^${name}`) })
    .click();
  await expect(form(page)).toBeVisible();
};
const choose = async (page: Page) => {
  await open(page);
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  await form(page).getByLabel("Название").fill(publishPage.title);
};
const press = (page: Page, name: RegExp) =>
  (name === PUBLISH ? record(page) : form(page))
    .getByRole("button", { name })
    .click();
const CREATE = /^(Опубликовать игру|Создать запись)/;
const PUBLISH = /^Опубликовать релиз/;

const packedDraft = draft({ page: publishPage, packed });
const one = (
  saved: ReturnType<typeof draft>,
  extra: Scenario = {},
): Scenario => ({
  drafts: [saved],
  ...extra,
});
const guardianWarning =
  "Запасной кошелёк — кошелёк этого лаунчера: если компьютер взломают, он не поможет.";

shots("12-publish", [
  {
    name: "12-publish-01-empty",
    steps: open,
  },
  {
    name: "12-publish-02-drafts",
    scenario: {
      drafts: [
        packedDraft,
        draft({ id: "fedcba9876543210", folder: "D:\\Projects\\Second game" }),
      ],
    },
    steps: open,
  },
  {
    name: "12-publish-03-folder",
    mobile: true,
    scenario: { chosenDraft: draft() },
    steps: async (page) => {
      await open(page);
      await page.getByRole("button", { name: "Выбрать папку игры" }).click();
      await expect(
        form(page).getByRole("button", { name: "EXE игры" }),
      ).toHaveText("Fixture.exe");
    },
  },
  {
    name: "12-publish-04-packing",
    scenario: { chosenDraft: draft(), hang: ["publish_pack"] },
    steps: async (page) => {
      await choose(page);
      await form(page).getByLabel("Описание").fill(publishPage.summary);
      await press(page, CREATE);
      await expect(form(page).getByRole("progressbar")).toBeVisible();
    },
  },
  {
    name: "12-publish-05-pack-error",
    viewport: true,
    scenario: {
      chosenDraft: draft(),
      fail: {
        publish_pack:
          "В папке игры есть символическая ссылка: tools\\cache → C:\\Temp. Уберите её и упакуйте заново.",
      },
    },
    steps: async (page) => {
      await choose(page);
      await press(page, CREATE);
      const alert = page.getByRole("alert");
      await expect(alert).toBeVisible();
      await alert.scrollIntoViewIfNeeded();
    },
  },
  {
    name: "12-publish-06-register",
    scenario: one(packedDraft),
    steps: async (page) => {
      await openDraft(page);
      await expand(form(page), "Другие кошельки");
      await form(page).getByLabel("Запасной кошелёк").fill(raw(94));
    },
  },
  {
    name: "12-publish-07-register-link",
    scenario: one(packedDraft, { signed: { warnings: [guardianWarning] } }),
    steps: async (page) => {
      await openDraft(page);
      // Another publisher: its wallet signs on another device.
      await expand(form(page), "Другие кошельки");
      await form(page).getByLabel("Издатель").fill(friendly("publisher"));
      await press(page, CREATE);
      await expect(page.locator(".sign-qr img")).toBeVisible();
      await expect(form(page).locator(".publish-progress")).toHaveText(
        "Ждём новую запись в TON…",
      );
    },
  },
  {
    name: "12-publish-08-register-sent",
    scenario: one(packedDraft),
    steps: async (page) => {
      await openDraft(page);
      await press(page, CREATE);
      await expect(page.getByText("Сообщение отправлено:")).toBeVisible();
    },
  },
  {
    name: "12-publish-09-existing-record",
    scenario: one(packedDraft, { mine: ownRecords }),
    target: form,
    steps: async (page) => {
      await openDraft(page);
      await expand(form(page), "У этой игры уже есть запись");
      await expect(
        form(page).getByRole("button", { name: /^Fixture · игра/ }),
      ).toBeEnabled();
    },
  },
  {
    name: "12-publish-10-bound",
    mobile: true,
    scenario: one(boundDraft()),
    steps: async (page) => {
      await openDraft(page);
      await expect(record(page)).toContainText("Релизов в записи ещё нет.");
    },
  },
  {
    name: "12-publish-12-publish-link",
    scenario: one(
      boundDraft({
        record: publishRecord({
          mine: false,
          publisher: raw(95),
          frozen: true,
        }),
      }),
    ),
    steps: async (page) => {
      await openDraft(page);
      await press(page, PUBLISH);
      await expect(page.locator(".sign-qr img")).toBeVisible();
    },
  },
  {
    name: "12-publish-13-publish-sent",
    scenario: one(boundDraft()),
    steps: async (page) => {
      await openDraft(page);
      await press(page, PUBLISH);
      await expect(page.getByText("Сообщение отправлено:")).toBeVisible();
    },
  },
  {
    name: "12-publish-14-published",
    scenario: one(
      boundDraft({
        staged: true,
        published: true,
        sharing: true,
        notes: [],
        record: publishRecord({ current: PUBLISHED, price: "1500000000" }),
      }),
    ),
    steps: async (page) => {
      await openDraft(page);
      await expect(record(page)).toContainText("Опубликовано: релиз №1");
    },
  },
  {
    name: "12-publish-15-launcher-draft",
    scenario: one(
      draft({
        source: "C:\\Sources\\launcher",
        page: publishPage,
        packed: { ...packed, source: "source.json", sourceFiles: 412 },
      }),
    ),
    target: form,
    steps: async (page) => {
      await openDraft(page);
      await expect(form(page)).toContainText("Исходники: 412 файлов");
    },
  },
  {
    name: "12-publish-16-record-managed",
    scenario: { mine: ownRecords, managed: managedRecord },
    target: manager,
    steps: async (page) => {
      await open(page);
      await manager(page)
        .getByRole("button", { name: /^Fixture · игра/ })
        .click();
      await expect(manager(page)).toContainText("в продаже, не заморожена");
    },
  },
  {
    name: "12-publish-17-record-change-link",
    scenario: { mine: ownRecords, managed: managedRecord },
    target: manager,
    steps: async (page) => {
      await open(page);
      await manager(page)
        .getByRole("button", { name: /^Fixture · игра/ })
        .click();
      await manager(page)
        .getByRole("group", { name: "Продажа" })
        .getByRole("button", { name: "Подписать на другом устройстве" })
        .click();
      await expect(manager(page).locator(".sign-qr img")).toBeVisible();
    },
  },
  {
    name: "12-publish-18-collection",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
      },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await expect(collection(page).getByLabel("Имя подборки")).toHaveValue(
        "Куратор Север",
      );
      await expect(collection(page)).toContainText("В подборке 1 игра");
    },
  },
  {
    name: "12-publish-19-collection-published",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: { name: "Куратор Север", link: ownRecords[1].link },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await collection(page)
        .getByRole("button", { name: "Опубликовать подборку" })
        .click();
      await expect(collection(page)).toContainText("подборка отправлена в TON");
    },
  },
  {
    name: "12-publish-20-collection-on-board",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: boardOwn,
      },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await expect(board(page)).toContainText("Ваша подборка на доске до");
      // A live place is not bought again: no button until it ends.
      await expect(board(page).getByRole("button")).toHaveCount(0);
    },
  },
  {
    name: "12-publish-21-board-take",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: { name: "Куратор Север", link: ownRecords[1].link },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await expect(board(page)).toContainText("Свободно 3 из 10");
      await expect(
        board(page).getByRole("button", { name: /^Занять место · 0,1/ }),
      ).toBeEnabled();
    },
  },
  {
    name: "12-publish-22-board-full",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: boardFull,
      },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await expect(board(page)).toContainText("Мест нет · освободится");
      await expect(
        board(page).getByRole("button", { name: "Занять место" }),
      ).toBeDisabled();
    },
  },
  {
    name: "12-publish-23-board-renew",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: boardExpired,
      },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      // The own run out place comes back cheaper each day.
      await expect(
        board(page).getByRole("button", { name: /^Продлить · 0,08/ }),
      ).toBeEnabled();
      await expect(board(page)).toContainText("завтра 0,04");
    },
  },
  {
    name: "12-publish-24-board-renew-floor",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: {
        name: "Куратор Север",
        link: ownRecords[1].link,
        place: { ...boardFull, ownPrice: "10000000" },
      },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      // At the floor the price stays: no price of tomorrow.
      await expect(
        board(page).getByRole("button", { name: /^Продлить · 0,01/ }),
      ).toBeEnabled();
      await expect(board(page)).not.toContainText("завтра");
    },
  },
  {
    name: "12-publish-25-board-placed",
    scenario: {
      preferences: { favorites: [SIGNAL], sharing: false },
      collection: { name: "Куратор Север", link: ownRecords[1].link },
    },
    target: collection,
    steps: async (page) => {
      await open(page);
      await board(page)
        .getByRole("button", { name: /^Занять место/ })
        .click();
      // Main's window was answered: the place shows after the next read.
      await expect(board(page).getByRole("status")).toContainText(
        "Заявка отправлена в TON",
      );
      await expect(board(page).getByRole("button")).toHaveCount(0);
      expect(await callsOf(page, "publish_board_place")).toHaveLength(1);
    },
  },
  {
    name: "12-publish-26-record-refresh",
    scenario: { mine: ownRecords, managed: { ...managedRecord, refresh: true } },
    target: manager,
    steps: async (page) => {
      await open(page);
      await manager(page)
        .getByRole("button", { name: /^Fixture · игра/ })
        .click();
      await expect(
        manager(page).getByRole("button", { name: "Обновить цену в GRAM" }),
      ).toBeVisible();
    },
  },
]);
