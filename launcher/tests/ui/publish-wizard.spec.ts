import { test, expect, type Page } from "@playwright/test";
import { openPublish } from "../screens/stand";
import { draft, publishRecord, tag } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  replaceAnswers,
  type MockControl,
} from "../screens/mock";

const GAME_KEY = "5a".repeat(32);
const MANIFEST = "bb".repeat(32);
/** A record only the publish journal knows. */
const JOURNAL_KEY = "7c".repeat(32);
const WALLET = "kQ" + "W".repeat(46);

// The publisher wizard (policy §8) on the shared mock: no TON, no network,
// no wallet, no files. `mine` — the launcher's wallet is the publisher of the
// record; `executables` — the EXE files the folder offers, `chosen` — the one
// the main process puts in (by default a lone one). The new record shows at
// the second read.
async function setup(
  page: Page,
  mine: boolean,
  executables = ["Fixture.exe"],
  chosen?: string,
) {
  await installMock(page, {
    wallet: { address: WALLET },
    catalog: { state: "ready", error: null, games: [] },
    chosenDraft: draft({
      executables,
      ...(chosen ? { chosen } : {}),
      found:
        "В папке игры найдено: dodged.json (дополнительные поля манифеста).",
      wallet: WALLET,
    }),
    mine: [
      {
        gameKey: GAME_KEY,
        link: `dodged://-3/${GAME_KEY}`,
        gameId: 7,
        tag: tag(7, GAME_KEY),
        title: "Fixture",
        kind: "game",
      },
      {
        gameKey: JOURNAL_KEY,
        link: `dodged://-3/${JOURNAL_KEY}`,
        gameId: null,
        tag: tag(null, JOURNAL_KEY),
        title: null,
        kind: null,
      },
    ],
    // «Управление записью»: record №7 at 2,5 $, its fallback 1 GRAM out of
    // the corridor of the rate; a sent price waits.
    managed: {
      gameKey: GAME_KEY,
      link: `dodged://-3/${GAME_KEY}`,
      gameId: 7,
      publisher: "kQ" + "P".repeat(46),
      guardian: "kQ" + "G".repeat(46),
      payout: "kQ" + "V".repeat(46),
      payoutWarning:
        "После смены выручка пойдёт на новый адрес; вернуть прежний сможет только новый адрес.",
      price: "1000000000",
      priceUsd: "2500000",
      pendingPrice: null,
      priceDelay: 86400,
      listed: true,
      frozen: false,
      invoiceKey: null,
      refresh: true,
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME_KEY, MANIFEST, mine, record }) => {
      type Json = Record<string, unknown>;
      const drafts = () => mock.state.drafts as Json[];
      const found = (id: unknown) => drafts().find((d) => d.id === id)!;
      const put = (next: Json) => {
        mock.state.drafts = drafts().map((d) => (d.id === next.id ? next : d));
        return next;
      };
      let published = false;
      let reads = 0;
      mock.handlers.publish_bind = (args) => {
        if (!args.address && reads++ === 0)
          throw "Новая запись ещё не появилась в TON";
        return put({
          ...found(args.id),
          registering: false,
          gameKey: GAME_KEY,
          link: `dodged://-3/${GAME_KEY}`,
          record: {
            ...record,
            current: published
              ? { manifest: MANIFEST, releaseId: 1, activationAt: 1794270348 }
              : null,
          },
          manifest: MANIFEST,
          notes: [
            "Первым раздающим нового релиза будет ваш IP: его увидит любой, кто ищет релиз в DHT.",
            "«Раздавать» выключено: релиз никто не скачает, пока кто-то его не раздаёт.",
          ],
          ...(published ? { staged: true, published: true } : {}),
        });
      };
      const release = mock.handlers.publish_release;
      mock.handlers.publish_release = (args) => {
        published = true;
        return release(args);
      };

      let pendingPrice: {
        price: string;
        priceUsd: string | null;
        startsAt: number;
      } | null = null;
      mock.handlers.publish_record_status = (args) => {
        if (!String(args.address).endsWith(GAME_KEY))
          throw `запись ${args.address} не прочитана в TON`;
        return { ...(mock.state.managed as Json), pendingPrice };
      };
      const signedBy = (who: string) =>
        `Это сообщение подписывает ${who} записи (kQ…), а кошелёк этого лаунчера — не он. Подпишите по ссылке (QR).`;
      const change = mock.handlers.publish_record_change;
      mock.handlers.publish_record_change = (args) => {
        const asked = args.change as {
          kind: string;
          priceUsd?: string;
          address?: string;
        };
        const facts = [
          "Изменение записи №7.",
          asked.kind === "price"
            ? `Новая цена: ${asked.priceUsd} $; без курса сети — 1 GRAM.`
            : asked.kind === "payout"
              ? `Адрес выплат: сейчас kQV, станет ${asked.address}.`
              : "Продажа: сейчас запись в продаже, станет снята с продажи.",
        ];
        if (asked.kind === "payout" && args.sign === "wallet")
          throw signedBy("адрес выплат");
        if (asked.kind === "price" && asked.priceUsd === "1")
          throw "Цена записи уже 1 $; без курса сети — 0,4 GRAM: менять нечего.";
        if (args.sign === "link") return { ...(change(args) as Json), facts };
        if (asked.kind !== "price") throw signedBy("запасной кошелёк");
        if (!mine) throw signedBy("издатель");
        pendingPrice = {
          price: "1000000000",
          priceUsd: "2500000",
          startsAt: 1794356748,
        };
        return {
          link: null,
          sent: { hash: "cd".repeat(32) },
          warnings: [],
          facts,
        };
      };

      // Main keeps the pictures the window sends; here one is named by a
      // counter in place of its hash.
      type Ref = { blake3: string; size: number };
      const pictures = new Map<string, string>();
      mock.handlers.publish_image = (args) => {
        const asked = args.change as {
          kind: string;
          image?: string;
          blake3?: string;
        };
        const draft = found(args.id);
        const had = (draft.images ?? { cover: null, screenshots: [] }) as {
          cover: Ref | null;
          header?: Ref | null;
          hero?: Ref | null;
          screenshots: Ref[];
        };
        let next = had;
        if (asked.kind === "remove") {
          const kept = (ref?: Ref | null) =>
            ref && ref.blake3 !== asked.blake3 ? ref : null;
          next = {
            cover: kept(had.cover),
            header: kept(had.header),
            hero: kept(had.hero),
            screenshots: had.screenshots.filter((ref) => kept(ref)),
          };
        } else {
          const image = asked.image ?? "";
          const ref = {
            blake3: String(pictures.size + 1).padStart(64, "0"),
            size: atob(image).length,
          };
          pictures.set(ref.blake3, image);
          next =
            asked.kind === "screenshot"
              ? { ...had, screenshots: [...had.screenshots, ref] }
              : { ...had, [asked.kind]: ref };
        }
        put({ ...draft, images: next });
        return next;
      };
      mock.handlers.publish_image_data = (args) => {
        const image = pictures.get(String(args.blake3)) ?? "";
        const type = atob(image).startsWith("RIFF") ? "webp" : "jpeg";
        return `data:image/${type};base64,${image}`;
      };
    },
    {
      GAME_KEY,
      MANIFEST,
      mine,
      record: publishRecord({
        publisher: "0:" + (mine ? "1" : "2").repeat(64),
        guardian: "0:" + "3".repeat(64),
        payout: "0:" + "1".repeat(64),
        mine,
      }),
    },
  );
  await page.goto("/");
  await openPublish(page);
}

const calls = callsOf;

const ID = "0123456789abcdef";
/** One read of the record by the wizard itself. */
const poll = (page: Page) => page.clock.fastForward(5100);

test("one button publishes a folder with the launcher's wallet: packs once, registers, binds, and releases automatically", async ({
  page,
}) => {
  await setup(page, true);
  await page.clock.install();
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  await expect(form).toContainText("C:\\Games\\Fixture");
  // The files of the folder are taken by name: no buttons, one line.
  await expect(form).toContainText("В папке игры найдено: dodged.json");
  await expect(
    page.getByRole("button", { name: /Шаблон|Декларация|исходников/ }),
  ).toHaveCount(0);
  // No version and no permissions to fill in; the one EXE is chosen.
  await expect(form.getByLabel(/Версия/)).toHaveCount(0);
  await expect(form.getByRole("checkbox")).toHaveCount(0);
  await expect(form.getByRole("button", { name: "EXE игры" })).toHaveText(
    "Fixture.exe",
  );
  await form.getByLabel("Название").fill("Fixture");
  await form.getByLabel("Описание").fill("Строка 1\nСтрока 2");

  // The keys of the record are the launcher's wallet; the warning is not hidden.
  await expect(form.locator("dl.rows")).toContainText(
    "кошелёк этого лаунчера kQWWWWWWWW…WWWWWW",
  );
  await expect(form.getByLabel("Запасной кошелёк")).toBeHidden();
  await expect(
    form.getByText("Запасной кошелёк на этом же компьютере не поможет"),
  ).toBeVisible();
  await form
    .getByRole("button", {
      name: "Опубликовать игру (аренда на год 0,004610609 GRAM)",
    })
    .click();
  await expect(page.getByText("Сообщение отправлено:")).toBeVisible();
  // What the packing made: the size of the files and the size in the packs;
  // a first packing took no block from a packing before.
  await expect(form.getByLabel("Упаковано")).toContainText("сжато");
  await expect(form).toContainText(/Сжато: \S+ \S+ → \S+ \S+\./);
  await expect(form).not.toContainText("взято из прежней упаковки");
  expect(await calls(page, "publish_pack")).toEqual([
    {
      id: ID,
      page: {
        title: "Fixture",
        entrypoint: "Fixture.exe",
        summary: "Строка 1\nСтрока 2",
      },
    },
  ]);
  expect(await calls(page, "publish_register")).toEqual([
    {
      id: ID,
      sign: "wallet",
      keys: {
        publisher: "",
        guardian: "",
        payout: "",
        priceUsd: "0",
        invoiceKey: "",
      },
    },
  ]);

  // The wizard finds the new record by itself and immediately publishes
  // the release without re-packing or asking for a second click.
  await expect(form.getByRole("progressbar")).toBeVisible();
  await expect(form).toContainText("Ждём новую запись в TON");
  await expect(form).toContainText("второй раз платить не придётся");
  // A read that finds nothing yet is no error: only the waiting text stays.
  await poll(page);
  expect(await calls(page, "publish_bind")).toHaveLength(1);
  await expect(form).toContainText("Ждём новую запись в TON");
  await expect(page.locator("body")).not.toContainText("ещё не появилась");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await poll(page);
  const record = page.getByRole("region", { name: "Запись и релиз" });
  await expect(record).toContainText("Ждём новый релиз в записи TON");
  expect(await calls(page, "publish_pack")).toHaveLength(1);
  expect(await calls(page, "publish_seed")).toEqual([]);
  expect(await calls(page, "publish_release")).toEqual([
    { id: ID, sign: "wallet" },
  ]);
  await expect(record.locator("dl.rows").first()).toContainText(
    `Адрес игрыdodged://-3/${GAME_KEY}`,
  );
  await expect(
    record.getByRole("button", { name: "Скопировать адрес игры" }),
  ).toBeVisible();
  await record.locator("summary", { hasText: "Данные записи и SDK" }).click();
  await expect(record).toContainText(`GameKey${GAME_KEY}`);
  await expect(
    record.locator("code", { hasText: "Welcome.gameKey" }),
  ).toHaveText("Welcome.gameKey");
  await expect(record).not.toContainText("`");
  await expect(record).toContainText(
    "Первым раздающим нового релиза будет ваш IP",
  );
  await expect(record).toContainText("релиз никто не скачает");
  await expect(form.getByRole("progressbar")).toHaveCount(0);
  await expect(form.getByLabel("Цена, $")).toHaveCount(0);
  await expect(form.getByRole("button", { name: /^Опубликовать/ })).toHaveCount(
    0,
  );
  await poll(page);
  await expect(record).toContainText("Опубликовано: релиз №1 от ");
  await expect(record.getByRole("progressbar")).toHaveCount(0);
  // Nothing is left to do: the button is silver, not the main one.
  await expect(
    record.getByRole("button", { name: "Опубликовать новую версию" }),
  ).toHaveClass(/secondary-button/);
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth + 1,
    ),
  ).toBe(true);
});

// What a new record keeps is the number its native window names: the deposit
// of StoreRoot, but at least the rent ahead of a record (`publish_deposit`,
// `fees::record_keeps`) — the rent ahead of a year, the families have no
// deposit; a root of other data could ask 0,5. Without an answer no number is shown.
// The block of the curator list names the same (curator-list.spec.ts).
for (const [deposit, shown] of [
  ["500000000", "0,5"],
  ["4610609", "0,004610609"],
  [null, null],
] as const) {
  test(`the deposit of a new record is the one of its native window: ${shown ?? "not read"}`, async ({
    page,
  }) => {
    await installMock(page, {
      wallet: { address: WALLET },
      catalog: { state: "ready", error: null, games: [] },
      chosenDraft: draft({ executables: ["Fixture.exe"], wallet: WALLET }),
      deposit,
    });
    await page.goto("/");
    await openPublish(page);
    await page.getByRole("button", { name: "Выбрать папку игры" }).click();
    const form = page.getByRole("region", { name: "Игра", exact: true });
    await expect(form).toContainText("C:\\Games\\Fixture");
    await expect(
      form.getByRole("button", {
        name: shown
          ? `Опубликовать игру (аренда на год ${shown} GRAM)`
          : "Опубликовать игру",
        exact: true,
      }),
    ).toBeVisible();
    await expect(form).not.toContainText("0,005");
    expect(await calls(page, "publish_deposit")).toHaveLength(1);
  });
}

test("another publisher signs by links, and one of several EXE files is chosen by hand", async ({
  page,
}) => {
  const publisher = "kQ" + "O".repeat(46);
  await setup(page, false, ["Editor.exe", "Game.exe"]);
  await page.clock.install();
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  await form.getByLabel("Название").fill("Fixture");
  // Several candidates: none is put in.
  const publishBtn = form.getByRole("button", {
    name: "Опубликовать игру (аренда на год 0,004610609 GRAM)",
  });
  const exe = form.getByRole("button", { name: "EXE игры" });
  await expect(exe).toHaveText("выберите EXE");
  await expect(publishBtn).toBeDisabled();
  await expect(form).toContainText("Заполните название и EXE.");
  await exe.click();
  await form.getByRole("option", { name: "Game.exe" }).click();
  await expect(exe).toHaveText("Game.exe");
  await form.getByLabel("Цена, $").fill("1,5");
  await form.locator("summary", { hasText: "Другие кошельки" }).click();
  await form.getByLabel("Издатель").fill(publisher);
  const create = form.getByRole("button", {
    name: "Создать запись (аренда на год 0,004610609 GRAM)",
  });
  await create.click();
  // The link stands in the card of its button, with its copy button.
  const sign = form.locator(".sign-qr");
  await expect(sign.locator("code")).toContainText("ton://transfer/");
  await expect(sign.locator("img")).toBeVisible();
  await expect(sign).toContainText("новую запись мастер найдёт сам");
  await expect(
    sign.getByRole("button", { name: "Скопировать ссылку" }),
  ).toBeVisible();
  expect((await calls(page, "publish_register"))[0]).toMatchObject({
    sign: "link",
    keys: { publisher, guardian: "", payout: "", priceUsd: "1,5" },
  });
  await poll(page);
  await poll(page);
  const record = page.getByRole("region", { name: "Запись и релиз" });
  await record.locator("summary", { hasText: "Данные записи и SDK" }).click();
  await expect(record).toContainText("Запись№7");
  await record.getByRole("button", { name: "Опубликовать релиз" }).click();
  await expect(record.locator(".sign-qr code")).toContainText(
    "amount=50000000",
  );
  expect(await calls(page, "publish_release")).toEqual([
    { id: ID, sign: "link" },
  ]);
  await poll(page);
  await expect(record).toContainText("Опубликовано: релиз №1 от ");
});

test("the EXE the main process chose is put in, a game named like a service program is still offered", async ({
  page,
}) => {
  await setup(page, true, ["CrashDrive.exe", "Launcher.exe"], "Launcher.exe");
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  const exe = form.getByRole("button", { name: "EXE игры" });
  await expect(exe).toHaveText("Launcher.exe");
  await exe.click();
  await form.getByRole("option", { name: "CrashDrive.exe" }).click();
  await expect(exe).toHaveText("CrashDrive.exe");
});

test("a folder is bound to a record that exists already, by its address, without a new record", async ({
  page,
}) => {
  await setup(page, true);
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  await form
    .locator("summary", { hasText: "У этой игры уже есть запись" })
    .click();
  const own = form.getByRole("group", { name: "Мои записи" });
  // «Мои записи» without the curator's lists: binding is available right away
  // so a new build folder can pull metadata from the previous release.
  await expect(own.getByRole("button")).toHaveText([
    "Fixture · игра · №7 · 5a5a5a5a",
    "Без названия · запись из журнала публикаций · 7c7c7c7c",
  ]);
  await expect(own.getByRole("button").first()).toBeEnabled();
  await form.getByLabel("Название").fill("Fixture");
  // The TON address of the record names it as well as its link.
  await form.getByLabel("Другая запись: адрес").fill(`0:${GAME_KEY}`);
  await form.getByRole("button", { name: "Привязать к записи" }).click();
  const record = page.getByRole("region", { name: "Запись и релиз" });
  await record.locator("summary", { hasText: "Данные записи и SDK" }).click();
  await expect(record).toContainText("Запись№7");
  expect(await calls(page, "publish_bind")).toEqual([
    { id: ID, address: `0:${GAME_KEY}` },
  ]);
  expect(await calls(page, "publish_register")).toEqual([]);
  await expect(
    record.getByRole("button", { name: "Опубликовать релиз" }),
  ).toBeEnabled();
});

test("an existing record is shown and changed: the price by a link and by the wallet, refusals are shown", async ({
  page,
}) => {
  await setup(page, true);
  const block = page.getByRole("region", { name: "Управление записью" });
  await block
    .getByLabel("Другая запись: адрес")
    .fill("dodged://-3/" + "00".repeat(32));
  await block.getByRole("button", { name: "Показать запись" }).click();
  await expect(block.getByRole("alert")).toContainText("не прочитана в TON");
  // A record of «Мои записи» opens by a click.
  await block
    .getByRole("group", { name: "Мои записи" })
    .getByRole("button", { name: "Fixture · игра · №7 · 5a5a5a5a" })
    .click();
  // The line shown now is marked.
  await expect(
    block.getByRole("button", { name: "Fixture · игра · №7 · 5a5a5a5a" }),
  ).toHaveAttribute("aria-pressed", "true");
  expect(await calls(page, "publish_record_status")).toEqual([
    { address: "dodged://-3/" + "00".repeat(32) },
    { address: `dodged://-3/${GAME_KEY}` },
  ]);

  // What is in TON now.
  const facts = block.locator("dl.rows");
  await expect(facts).toContainText(`№7 · ${GAME_KEY}`);
  await expect(facts).toContainText("2,50 $");
  // The fallback price in GRAM is said only in the native window.
  await expect(facts).not.toContainText("GRAM");
  await expect(facts).toContainText("в продаже, не заморожена");
  await expect(facts).toContainText("выключены");
  await expect(facts).toContainText("kQ" + "P".repeat(46));
  await expect(facts).toContainText("kQ" + "G".repeat(46));

  // The price in GRAM fell behind the rate: one press puts the same dollars
  // into the field — the same `SetPrice` refreshes it; «ОК» closes it.
  const price = block.getByRole("group", { name: "Цена" });
  const field = price.getByLabel("Новая цена, $");
  await expect(field).toHaveAttribute("placeholder", "2,5");
  await price.getByRole("button", { name: "Обновить цену в GRAM" }).click();
  await expect(field).toHaveValue("2,5");
  await expect(price).not.toContainText("отстала от курса сети");
  // The price by a link: the QR and what the change does next to it.
  await price
    .getByRole("button", { name: "Подписать на другом устройстве" })
    .click();
  // The link stands in the group of the change.
  await expect(price.locator(".sign-qr code")).toContainText("ton://transfer/");
  await expect(price.locator(".sign-qr img")).toBeVisible();
  await expect(block).toContainText(
    "Новая цена: 2,5 $; без курса сети — 1 GRAM.",
  );
  expect(await calls(page, "publish_record_change")).toEqual([
    {
      address: GAME_KEY,
      change: { kind: "price", priceUsd: "2,5" },
      sign: "link",
    },
  ]);

  // The price by the launcher's wallet, the publisher of the record.
  await price
    .getByRole("button", { name: "Подписать кошельком DODGED" })
    .click();
  await expect(block).toContainText(`Сообщение отправлено: ${"cd".repeat(32)}`);
  await expect(block.locator(".sign-qr")).toHaveCount(0);
  await block.getByRole("button", { name: "Прочитать заново" }).click();
  await expect(facts).toContainText("2,5");

  // Refusals: the guardian's change is not the wallet's to sign; a price
  // that changes nothing.
  await block
    .getByRole("group", { name: "Продажа" })
    .getByRole("button", { name: "Подписать кошельком DODGED" })
    .click();
  await expect(block.getByRole("alert")).toContainText(
    "подписывает запасной кошелёк записи",
  );
  expect((await calls(page, "publish_record_change"))[2]).toEqual({
    address: GAME_KEY,
    change: { kind: "listed", listed: false },
    sign: "wallet",
  });
  await field.fill("1");
  await price
    .getByRole("button", { name: "Подписать кошельком DODGED" })
    .click();
  await expect(block.getByRole("alert")).toContainText("менять нечего");
  await expect(block).not.toContainText("Сообщение отправлено");

  // The payout address: shown, changed only by itself; the warning stays on
  // the page whatever is typed.
  await expect(facts).toContainText("kQ" + "V".repeat(46));
  const warning =
    "После смены выручка пойдёт на новый адрес; вернуть прежний сможет только новый адрес.";
  await expect(block).toContainText(warning);
  const payout = block.getByRole("group", { name: "Адрес выплат" });
  const next = "kQ" + "N".repeat(46);
  await expect(
    payout.getByRole("button", { name: "Подписать кошельком DODGED" }),
  ).toBeDisabled();
  await payout.getByLabel("Новый адрес выплат (кошелёк TON)").fill(next);
  await payout
    .getByRole("button", { name: "Подписать кошельком DODGED" })
    .click();
  await expect(block.getByRole("alert")).toContainText(
    "подписывает адрес выплат записи",
  );
  await payout
    .getByRole("button", { name: "Подписать на другом устройстве" })
    .click();
  await expect(payout.locator(".sign-qr img")).toBeVisible();
  await expect(payout).toContainText(`станет ${next}.`);
  await expect(block).toContainText(warning);
  expect((await calls(page, "publish_record_change")).at(-1)).toEqual({
    address: GAME_KEY,
    change: { kind: "payout", address: next },
    sign: "link",
  });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth + 1,
    ),
  ).toBe(true);
});

/**
 * An own picture drawn in the window: a gradient, or random pixels (`noise`)
 * that no encoder makes small. Returns the bytes of its file.
 */
async function picture(
  page: Page,
  width: number,
  height: number,
  type: "image/png" | "image/jpeg" | "image/webp",
  noise = false,
) {
  const base64 = await page.evaluate(
    async ({ width, height, type, noise }) => {
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const context = canvas.getContext("2d")!;
      const gradient = context.createLinearGradient(0, 0, width, height);
      gradient.addColorStop(0, "#113355");
      gradient.addColorStop(1, "#ffcc33");
      context.fillStyle = gradient;
      context.fillRect(0, 0, width, height);
      if (noise) {
        const pixels = context.getImageData(0, 0, width, height);
        for (let i = 0; i < pixels.data.length; i++)
          pixels.data[i] = i % 4 === 3 ? 255 : Math.random() * 256;
        context.putImageData(pixels, 0, 0);
      }
      const blob = await new Promise<Blob>((done) =>
        canvas.toBlob((made) => done(made!), type, 0.95),
      );
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let text = "";
      for (let at = 0; at < bytes.length; at += 0x8000)
        text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
      return btoa(text);
    },
    { width, height, type, noise },
  );
  return Buffer.from(base64, "base64");
}

/** What the window sent to main as picture `n`: its place, type and sizes. */
const sentPicture = (page: Page, n: number, marker = "") =>
  page.evaluate(
    async ({ n, marker }) => {
      const sent = (
        window as unknown as { screens: MockControl }
      ).screens.calls.filter((call) => call.command === "publish_image");
      const change = sent[n].args.change as { kind: string; image: string };
      const raw = atob(change.image);
      const bytes = Uint8Array.from(raw, (char) => char.charCodeAt(0));
      const decoded = await createImageBitmap(new Blob([bytes]));
      return {
        kind: change.kind,
        type:
          raw.startsWith("RIFF") && raw.slice(8, 12) === "WEBP"
            ? "webp"
            : raw.startsWith("\xff\xd8\xff")
              ? "jpeg"
              : "other",
        bytes: bytes.length,
        width: decoded.width,
        height: decoded.height,
        marked: marker !== "" && raw.includes(marker),
      };
    },
    { n, marker },
  );

async function openDraft(page: Page) {
  await setup(page, true);
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  const cover = form.getByRole("group", { name: "Обложка" });
  const shots = form.getByRole("group", { name: "Скриншоты (до 8)" });
  return { form, cover, shots };
}

const file = (name: string, mimeType: string, buffer: Buffer) => ({
  name,
  mimeType,
  buffer,
});

// Policy §8: any picture chosen in the wizard is made smaller and encoded
// anew, and only the result goes on — a cover within 900 px and 256 KiB, a
// screenshot within 1920 px and 512 KiB, proportions kept, nothing enlarged.
test("a chosen picture is made smaller and encoded anew: a cover and screenshots of the form", async ({
  page,
}) => {
  test.setTimeout(120_000);
  const { cover, shots } = await openDraft(page);
  const large = await picture(page, 4000, 3000, "image/png");
  const small = await picture(page, 320, 200, "image/jpeg");
  const tall = await picture(page, 900, 2400, "image/webp");

  await cover
    .locator("input[type=file]")
    .setInputFiles(file("cover.png", "image/png", large));
  await expect(cover.getByRole("img", { name: "обложка" })).toBeVisible();
  const made = await sentPicture(page, 0);
  expect(made).toMatchObject({ kind: "cover", width: 900, height: 675 });
  expect(["webp", "jpeg"]).toContain(made.type);
  expect(made.bytes).toBeLessThanOrEqual(256 * 1024);
  expect(made.bytes).toBeLessThan(large.length);
  await expect(cover.getByText("Заменить…")).toBeVisible();

  // Several screenshots at once; each within its own frame.
  await shots
    .locator("input[type=file]")
    .setInputFiles([
      file("one.png", "image/png", large),
      file("two.jpg", "image/jpeg", small),
      file("three.webp", "image/webp", tall),
    ]);
  await expect(shots.getByRole("img")).toHaveCount(3);
  const sizes = [];
  for (const n of [1, 2, 3]) {
    const shot = await sentPicture(page, n);
    expect(shot.kind).toBe("screenshot");
    expect(["webp", "jpeg"]).toContain(shot.type);
    expect(shot.bytes).toBeLessThanOrEqual(512 * 1024);
    sizes.push([shot.width, shot.height]);
  }
  // 4000×3000 fits 1920; a small one is not enlarged; a tall one keeps its
  // proportions.
  expect(sizes).toEqual([
    [1920, 1440],
    [320, 200],
    [720, 1920],
  ]);

  // A picture no quality makes small enough goes down in its side, and
  // still fits the size of its place. It is no larger than its place: made
  // smaller first, the noise would be smoothed into an easy picture.
  const noisy = await picture(page, 900, 900, "image/png", true);
  await cover
    .locator("input[type=file]")
    .setInputFiles(file("noise.png", "image/png", noisy));
  await expect.poll(() => calls(page, "publish_image")).toHaveLength(5);
  const squeezed = await sentPicture(page, 4);
  expect(squeezed.bytes).toBeLessThanOrEqual(256 * 1024);
  expect(squeezed.width).toBeLessThan(900);
  expect(squeezed.width / squeezed.height).toBeCloseTo(1, 1);

  // The cross takes a picture out of the form.
  await shots.getByRole("button", { name: "Убрать: скриншот 2" }).click();
  await expect(shots.getByRole("img")).toHaveCount(2);
  const removed = (await calls(page, "publish_image")).pop();
  expect(removed).toMatchObject({ id: ID, change: { kind: "remove" } });
});

// The banner of Home and the background of the game page are places of the
// form too (decision 15.11, the formats of Steam): chosen, shown, taken back.
test("the banner and the page background are chosen in the form", async ({
  page,
}) => {
  const { form } = await openDraft(page);
  for (const [group, label, kind] of [
    ["Баннер", "баннер", "header"],
    ["Фон страницы", "фон страницы", "hero"],
  ]) {
    const field = form.getByRole("group", { name: group, exact: true });
    await field
      .locator("input[type=file]")
      .setInputFiles(
        file("x.png", "image/png", await picture(page, 1200, 560, "image/png")),
      );
    await expect(field.getByRole("img", { name: label })).toBeVisible();
    expect((await calls(page, "publish_image")).pop()).toMatchObject({
      change: { kind },
    });
    await field.getByRole("button", { name: `Убрать: ${label}` }).click();
    await expect(field.getByRole("img")).toHaveCount(0);
  }
});

// What a camera writes into a file — the place, the time, the model — is not
// in the published picture: the window keeps the pixels only.
test("the metadata of a photo does not get into the published picture", async ({
  page,
}) => {
  const { cover } = await openDraft(page);
  const MARKER = "GPS-55.7558N-37.6173E-OwnCamera-2026";
  const photo = await picture(page, 600, 400, "image/jpeg");
  // An Exif block (APP1) right after the start of the JPEG: an empty TIFF
  // directory and the marker; and a comment block (COM) with it.
  const tiff = Buffer.from([0x49, 0x49, 0x2a, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  const exif = Buffer.concat([
    Buffer.from("Exif\0\0"),
    tiff,
    Buffer.from(MARKER),
  ]);
  const block = (code: number, data: Buffer) => {
    const head = Buffer.from([0xff, code, 0, 0]);
    head.writeUInt16BE(data.length + 2, 2);
    return Buffer.concat([head, data]);
  };
  const tagged = Buffer.concat([
    photo.subarray(0, 2),
    block(0xe1, exif),
    block(0xfe, Buffer.from(MARKER)),
    photo.subarray(2),
  ]);
  expect(tagged.includes(MARKER)).toBe(true);
  await cover
    .locator("input[type=file]")
    .setInputFiles(file("photo.jpg", "image/jpeg", tagged));
  await expect(cover.getByRole("img", { name: "обложка" })).toBeVisible();
  const made = await sentPicture(page, 0, MARKER);
  expect(made).toMatchObject({ width: 600, height: 400, marked: false });
  expect(["webp", "jpeg"]).toContain(made.type);
});

// A file that is no PNG, JPEG or WebP — whatever its name says — and a file
// that does not open are refused at the field, in plain words; main's own
// refusal stands there too. Nothing of them is sent.
test("a picture of another format or a broken one is refused at its field", async ({
  page,
}) => {
  const { cover, shots } = await openDraft(page);
  const input = cover.locator("input[type=file]");
  await input.setInputFiles(
    file("cover.png", "image/png", Buffer.from("GIF89a own animation")),
  );
  await expect(cover.getByRole("alert")).toHaveText(
    "Нужна картинка PNG, JPEG или WebP: GIF и другие форматы лаунчер не берёт.",
  );
  await expect(shots.getByRole("alert")).toHaveCount(0);
  await input.setInputFiles(
    file(
      "cover.svg",
      "image/svg+xml",
      Buffer.from("<svg xmlns='http://www.w3.org/2000/svg'/>"),
    ),
  );
  await expect(cover.getByRole("alert")).toContainText("Нужна картинка PNG");
  await shots
    .locator("input[type=file]")
    .setInputFiles(
      file(
        "shot.png",
        "image/png",
        Buffer.from("\x89PNG\r\n\x1a\n torn", "latin1"),
      ),
    );
  await expect(shots.getByRole("alert")).toHaveText(
    "Файл не открылся как картинка: он повреждён или слишком велик.",
  );
  expect(await calls(page, "publish_image")).toEqual([]);
  await expect(cover.getByRole("img")).toHaveCount(0);
  // A good picture after a refusal clears it.
  await input.setInputFiles(
    file("cover.png", "image/png", await picture(page, 64, 36, "image/png")),
  );
  await expect(cover.getByRole("img", { name: "обложка" })).toBeVisible();
  await expect(cover.getByRole("alert")).toHaveCount(0);
});

test("the sources of a release are one optional folder: chosen, shown and taken back", async ({
  page,
}) => {
  await setup(page, true);
  await page.getByRole("button", { name: "Выбрать папку игры" }).click();
  const form = page.getByRole("region", { name: "Игра", exact: true });
  // Nothing to type: one button opens the folder of the project.
  await form.getByRole("button", { name: "Открыть исходники…" }).click();
  await expect(form).toContainText("D:\\dev\\game-project");
  await expect(form).toContainText(
    "В исходники идут текстовые файлы папки, кроме путей из её .gitignore",
  );
  expect(await calls(page, "publish_source")).toEqual([
    { id: "0123456789abcdef", clear: false },
  ]);
  await form.getByRole("button", { name: "Без исходников" }).click();
  await expect(form).not.toContainText("D:\\dev\\game-project");
  await expect(
    form.getByRole("button", { name: "Открыть исходники…" }),
  ).toBeVisible();
});
