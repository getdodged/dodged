import { expect, test, type Page } from "@playwright/test";
import { openPublish } from "../screens/stand";
import type * as api from "../../src/api";
import {
  board,
  boardOffer,
  BOARD_WEST,
  card,
  coldStart,
  CURATOR_NORTH,
  curators,
  EXPRESS,
  FRESH_A,
  FRESH_B,
  libraryGames,
  PASS,
  showcase,
  SIGNAL,
} from "../screens/fixtures";
import {
  callsOf as calls,
  installMock,
  type MockControl,
  type Scenario,
} from "../screens/mock";

// What a curator is paid with and how a newcomer finds the first ones
// (policy §4, §6): «Поблагодарить» in the curator's line, and «Доска кураторов» on «Главная» — the curator
// lists standing on the Board of TON. The backend is the fixture of the
// screenshot stand: no TON, no network, no wallet.

const paidTo = curators;

async function start(page: Page, scenario: Scenario) {
  await installMock(page, scenario);
  await page.goto("/");
  await expect(page.locator("nav")).toBeAttached();
}

const bar = (page: Page) => page.getByRole("region", { name: "Кураторы" });

test("«По ссылке…» under the board opens automatically on cold start and adds the curator", async ({
  page,
}) => {
  await start(page, { catalog: coldStart, curatorsAfterAdd: paidTo });
  // The head of «Главная» has no form of its own.
  await expect(
    page.getByRole("button", { name: "Добавить куратора" }),
  ).toHaveCount(0);
  const link = listed(page).locator("details.board-link");
  // With 0 subscriptions and an empty board, «По ссылке…» starts open.
  await expect(link.locator("textarea")).toBeVisible();
  await link.locator("textarea").fill(paidTo[0].link);
  await link.getByRole("button", { name: "Подписаться" }).click();
  await expect(bar(page).locator("summary")).toContainText("Куратор Север");
  expect(await calls(page, "catalog_subscribe")).toEqual([
    { address: paidTo[0].link },
  ]);
});

test("«Поблагодарить» offers three sums in dollars and sends no text", async ({
  page,
}) => {
  await start(page, {
    catalog: {
      ...showcase,
      curators: paidTo,
    },
  });
  await bar(page).locator("summary").click();
  const row = bar(page).locator("li", { hasText: "Куратор Север" });
  await row.getByRole("button", { name: "Поблагодарить" }).click();
  const sums = row.getByRole("group", { name: "Поблагодарить" });
  await expect(sums.getByRole("button")).toHaveText([
    "1,00 $",
    "5,00 $",
    "20,00 $",
    "Своя сумма",
  ]);
  await expect(sums.locator("input, textarea")).toHaveCount(0);
  await sums.getByRole("button", { name: "5,00 $", exact: true }).click();
  // The answer names the sent message: its hash, with «↗» to the explorer.
  await expect(sums.getByRole("status")).toContainText(
    "Перевод отправлен. Сообщение:",
  );
  await expect(
    sums.getByRole("button", {
      name: "Открыть хеш сообщения в обозревателе TON",
    }),
  ).toBeVisible();
  expect(await calls(page, "thank")).toEqual([
    { gameKey: CURATOR_NORTH, wallet: null, amount: "5" },
  ]);
  // A refusal of main is shown as it is.
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.fail = {
      thank: "Курс сети пока не известен: повторите позже.",
    };
  });
  await sums.getByRole("button", { name: "20,00 $", exact: true }).click();
  await expect(sums.getByRole("alert")).toContainText("Курс сети");
});

test("«Отписаться» removes the curator via catalog_unsubscribe", async ({
  page,
}) => {
  await start(page, { catalog: { ...showcase, curators: paidTo } });
  await bar(page).locator("summary").click();
  const north = bar(page).locator("li", { hasText: "Куратор Север" });
  // «Поделиться» gives the link; there is no second «Скопировать адрес».
  await expect(
    north.getByRole("button", { name: "Скопировать адрес" }),
  ).toHaveCount(0);
  await north.getByRole("button", { name: "Отписаться" }).click();
  await expect(bar(page)).not.toContainText("Куратор Север");
  expect(await calls(page, "catalog_unsubscribe")).toEqual([
    { gameKey: CURATOR_NORTH },
  ]);
  const east = bar(page).locator("li", { hasText: "Куратор Восток" }).first();
  await east.getByRole("button", { name: "Отписаться" }).click();
  await expect(calls(page, "catalog_unsubscribe")).resolves.toHaveLength(2);
});

const home = (catalog: Partial<api.NetworkCatalog>): Scenario => ({
  catalog: { ...coldStart, board, ...catalog },
  sharing: { installedGames: [SIGNAL], libraryGames: [libraryGames.signal] },
  clipboard: "ok",
});
const listed = (page: Page) =>
  page.getByRole("region", { name: "Доска кураторов" });
/** What the page copied (`clipboard: "ok"`). */
const copied = (page: Page) =>
  page.evaluate(
    () => (window as unknown as { screens: MockControl }).screens.copied,
  );

test("the board lists curators by the player's own facts, and a press subscribes", async ({
  page,
}) => {
  await start(page, home({}));
  // With fewer than three subscriptions the board stands open.
  const cards = listed(page).locator("article.curator-card");
  // The order is the launcher's own count: the curator whose games the
  // player already has stands first, then by the number of the record.
  await expect(cards.locator("h3")).toHaveText([
    "Куратор Запад",
    "Ревизор кода",
    "Свежие порты",
  ]);
  const west = cards.nth(0);
  await expect(west).toContainText("9 игр");
  await expect(west).toContainText("у вас в библиотеке: 1");
  // The term of someone else's place is the curator's business (owner 15.11).
  await expect(west).not.toContainText("место до");
  // The list is seen before a subscription: the tiles of the showcase.
  await west.getByRole("button", { name: "Что в подборке" }).click();
  const picks = listed(page).getByRole("region", {
    name: "Что в подборке: Куратор Запад",
  });
  await expect(picks.locator(".game-tile .tile-title")).toHaveText([
    "Сигнал",
    "Экспресс",
    "Игра №14",
  ]);
  expect(await calls(page, "catalog_subscribe")).toEqual([]);

  // The copy is the link dodged:// the launcher opens.
  await west.getByRole("button", { name: "Скопировать ссылку" }).click();
  expect(await copied(page)).toEqual([`dodged://-3/${BOARD_WEST}`]);

  await west.getByRole("button", { name: "Подписаться" }).click();
  // The card stays in its place, «Подписан» pressed.
  await expect(cards).toHaveCount(3);
  await expect(
    west.getByRole("button", { name: "Подписан", pressed: true }),
  ).toBeVisible();
  expect(await calls(page, "catalog_subscribe")).toEqual([
    { address: `dodged://-3/${BOARD_WEST}` },
  ]);

  await expect(bar(page)).toContainText("Куратор Запад");
});

test("the board says what a place costs; «Занять место» sends the place of the own collection", async ({
  page,
}) => {
  await start(page, {
    ...home({ boardOffer }),
    collection: { link: `dodged://-3/${CURATOR_NORTH}` },
  });
  // The own record's numbers come with its collection.
  await expect(listed(page).locator(".wh")).toContainText(/Свободно 3 из \d+/);
  await listed(page)
    .getByRole("button", { name: /^Занять место/ })
    .click();
  await expect(listed(page).locator(".wh")).toContainText(
    "Заявка отправлена в TON",
  );
  expect(await calls(page, "publish_board_place")).toEqual([{}]);
});

test("a place of the board is priced in GRAM, its dollars only beside", async ({
  page,
}) => {
  // 49,38… GRAM is about 40 $ at 0,81 $: no dollar figure is the price.
  const place = { ...boardOffer, price: "49382726752" };
  await start(page, {
    ...home({ boardOffer: place }),
    collection: { link: `dodged://-3/${CURATOR_NORTH}`, place },
    rate: 0.81,
  });
  const take = listed(page).getByRole("button", { name: /^Занять место/ });
  await expect(take.locator(".price-value")).toHaveText(/^49[,.]38/);
  await expect(take.locator(".gram-mark")).toHaveCount(1);
  await expect(take.locator(".price-usd")).toContainText("≈");
  await expect(take).not.toContainText("40,000009");
});

test("a full board says when a place frees", async ({ page }) => {
  await start(
    page,
    home({
      boardOffer: { ...boardOffer, price: null, free: 0 },
    }),
  );
  await expect(listed(page).locator(".wh")).toContainText(
    "Мест нет · освободится",
  );
});

test("an empty board invites subscribing by link without any built-in curator", async ({
  page,
}) => {
  await start(
    page,
    home({
      board: [],
      boardOffer,
    }),
  );
  await expect(listed(page)).toBeVisible();
  await expect(listed(page)).toContainText("Свободно 3 из 10");
  await expect(listed(page)).toContainText("На доске пока нет кураторов.");
  await expect(listed(page).locator("details.board-link textarea")).toBeVisible();
});

test("the board separates paid slots and active discovered curators, ordering older active ones first", async ({
  page,
}) => {
  const paidSlot = { ...board[0], until: 1_900_000_000, title: "На доске" };
  const olderActive = {
    ...board[1],
    gameKey: "11".repeat(32),
    link: `dodged://-3/${"11".repeat(32)}`,
    gameId: 2,
    tag: "№2 · 11111111",
    title: "Старый активный",
    picks: 3,
    picked: [EXPRESS],
    games: ["Игра A"],
    until: 0,
  };
  const newerActive = {
    ...board[2],
    gameKey: "22".repeat(32),
    link: `dodged://-3/${"22".repeat(32)}`,
    gameId: 15,
    tag: "№15 · 22222222",
    title: "Новый активный",
    picks: 1,
    picked: [PASS],
    games: ["Игра B"],
    until: 0,
  };
  const emptyOld = {
    ...board[2],
    gameKey: "33".repeat(32),
    link: `dodged://-3/${"33".repeat(32)}`,
    gameId: 1,
    tag: "№1 · 33333333",
    title: "Пустой старый",
    picks: 0,
    picked: [],
    games: [],
    until: 0,
  };
  await start(
    page,
    home({
      board: [emptyOld, newerActive, paidSlot, olderActive],
      boardOffer,
    }),
  );
  const paidGroup = listed(page).locator('.board-group[aria-label="Платное размещение"]');
  const activeGroup = listed(page).locator('.board-group[aria-label="Активные кураторы"]');
  await expect(paidGroup.locator("article.curator-card h3")).toHaveText(["На доске"]);
  await expect(activeGroup.locator("article.curator-card h3")).toHaveText([
    "Старый активный",
    "Новый активный",
    "Пустой старый",
  ]);
});

test("cold start with empty board leads with fresh games, hides empty library, and filters by genre", async ({
  page,
}) => {
  const shooter = card(FRESH_A, 41, "Dayz", {
    genres: ["Стратегия", "Шутер", "RPG", "Экшен"],
  });
  const puzzle = card(FRESH_B, 42, "Лабиринт", {
    genres: ["Головоломка"],
    price: "2500000000",
    openSource: true,
  });
  await start(page, {
    catalog: {
      ...coldStart,
      board: [],
      boardOffer: { ...boardOffer, free: 10, total: 10, price: "9946672400" },
      fresh: [shooter, puzzle],
    },
    sharing: { installedGames: [], libraryGames: [] },
    rate: 0.965,
  });
  const fresh = page.locator(".fresh-section.lead.wide");
  const boardEl = listed(page);
  await expect(fresh).toBeVisible();
  await expect(boardEl).toBeVisible();
  // Games stand above the empty curator board.
  const freshBox = await fresh.boundingBox();
  const boardBox = await boardEl.boundingBox();
  expect(freshBox).not.toBeNull();
  expect(boardBox).not.toBeNull();
  expect(freshBox!.y).toBeLessThan(boardBox!.y);
  // Empty library does not take half the screen on cold start.
  await expect(page.locator("section.mine")).toHaveCount(0);
  // Policy §6: no untrusted covers fetched or rendered; built-in genre icons only.
  await expect(fresh.locator(".fresh-tile")).toHaveCount(2);
  await expect(fresh.locator(".fresh-icon svg")).toHaveCount(2);
  await expect(fresh.locator("img")).toHaveCount(0);
  expect(await calls(page, "catalog_image")).toEqual([]);
  // Compact GRAM display on the board slot button (no 7-digit nano tail).
  const take = boardEl.getByRole("button", { name: /^Занять место/ });
  await expect(take.locator(".price-value")).toHaveText("9,946");
  // Genre spheres filter «Отборочные» when no curator picks exist yet.
  const sphere = page.getByRole("button", { name: "Шутер", exact: true });
  await expect(sphere).toBeVisible();
  await sphere.click();
  await expect(fresh.locator(".fresh-tile")).toHaveCount(1);
  await expect(fresh.locator(".fresh-tile")).toContainText("Dayz");
  await expect(page.locator(".shelf")).toHaveCount(0);
  await sphere.click();
  await expect(fresh.locator(".fresh-tile")).toHaveCount(2);
});

// «VIP» (protocol §3.13, policy §4): 30-day locked escrow (`BuyVip`: 50 %
// Treasury upfront + 50 % locked for 30 days, distributed at month end by free
// games played — default 40 % authors, 10 % seeders).
test("VIP shows 30-day escrow split, confirms BuyVip and transitions to active locked pot", async ({
  page,
}) => {
  await start(page, {
    catalog: coldStart,
    rate: 1,
    sharing: {
      installedGames: [SIGNAL],
      libraryGames: [
        libraryGames.signal,
        libraryGames.express,
        libraryGames.pass,
      ],
    },
    support: {},
  });
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  await page.getByRole("button", { name: /^VIP/ }).click();
  const vip = page.getByRole("dialog");
  await expect(vip).toContainText("не оформлен");
  await expect(vip).toContainText(
    "50 % — казне сети сразу; 50 % блокируется на 30 дней и в конце срока распределяется по сыгранным бесплатным играм: 40 % — авторам бесплатных игр, 10 % — раздающим их файлы.",
  );
  // What happens without a window is said before the payment.
  await expect(vip).toContainText("Возврата нет, само не продлевается");
  expect(await calls(page, "support_pay")).toEqual([]);

  // A refusal of main is shown as it is.
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.fail = {
      support_pay: "VIP уже активен до конца текущего периода.",
    };
  });
  await vip.getByRole("button", { name: "VIP за 10 $" }).click();
  await expect(vip.getByRole("alert")).toContainText("активен до конца");
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.fail = {};
  });

  await vip.getByRole("button", { name: "VIP за 15 $" }).click();
  await expect(vip.getByText("Оплата отправлена")).toBeVisible();
  expect(await calls(page, "support_pay")).toEqual([
    { amount: "10" },
    { amount: "15" },
  ]);
  // The payment is in a block later: the dialog shows active status + locked pot,
  // hides the payment form while open, and notes what happens if no free games are played.
  await expect(vip).toContainText("активен до", { timeout: 20_000 });
  await expect(vip).toContainText("К распределению");
  await expect(vip).toContainText("7,5");
  await expect(vip).toContainText("Пока нет сыгранных бесплатных игр");
  await expect(vip.getByRole("button", { name: "VIP за 10 $" })).toHaveCount(0);
});

test("active VIP shows period's played free games only, and publish shows author VIP payouts", async ({
  page,
}) => {
  await start(page, {
    catalog: showcase,
    sharing: {
      installedGames: [SIGNAL, PASS],
      libraryGames: [
        libraryGames.signal,
        libraryGames.express,
        libraryGames.pass,
      ],
    },
    support: {
      until: 2_000_000_000,
      end: 2_000_000_000,
      pot: "5000000000",
      played: [
        { gameKey: EXPRESS, seconds: 9_000 },
        { gameKey: SIGNAL, seconds: 5_400 },
        { gameKey: PASS, seconds: 2_700 },
      ],
    },
    income: {
      seeding: { total: "0", recent: "0" },
      curator: { total: "300000000", recent: "100000000" },
      sales: { total: "850000000", recent: "850000000" },
      vip: { total: "1750000000", recent: "1750000000" },

      payouts: [
        {
          at: 1_799_900_000,
          group: "vip",
          gameId: 11,
          amount: "1750000000",
        },
        {
          at: 1_799_800_000,
          group: "sales",
          gameId: 12,
          amount: "850000000",
        },
        {
          at: 1_799_700_000,
          group: "curator",
          gameId: 12,
          amount: "100000000",
        },
      ],
      error: null,
    },
  });
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  await page.getByRole("button", { name: /^VIP/ }).click();
  const vip = page.getByRole("dialog");
  await expect(vip).toContainText("К распределению");
  // Paid games (EXPRESS) are excluded; only free games of this period show.
  await expect(vip.locator(".vip-games .chip")).toHaveText([
    "Сигнал · 1 ч 30 мин",
    "Туманный перевал · 45 мин",
  ]);
  await vip.getByRole("button", { name: "Закрыть" }).click();

  await openPublish(page);
  const payouts = page.getByRole("region", { name: "Выплаты автору" });
  await expect(payouts).toContainText("VIP за 30 дней");
  await expect(payouts).toContainText("1,75");
  await expect(payouts).toContainText("Продажи за 30 дней");
  await expect(payouts).toContainText("0,85");
  await expect(payouts).toContainText("Подборкам за 30 дней — 0,1");
  await expect(payouts).toContainText(/за всё время — 0,3\b/);
  await expect(payouts).toContainText(/подборка · 0,1\b/);
});

test("VIP handles TON error and closing escrow state («распределяется»)", async ({
  page,
}) => {
  await start(page, {
    catalog: coldStart,
    support: { error: "нет связи с TON", until: null, end: null, pot: "0" },
  });
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  await page.getByRole("button", { name: /^VIP/ }).click();
  const vip = page.getByRole("dialog");
  await expect(vip).toContainText("TON сейчас не читается");
  await expect(
    vip.getByRole("button", { name: "VIP за 10 $" }),
  ).toBeDisabled();

  // Frozen VipPass renders the specific recovery notice rather than generic TON unavailability.
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.support = {
      ...(control.state.support as Record<string, unknown>),
      error: "Контракт VIP заморожен: сначала разморозьте его пополнением.",
      until: null,
      end: null,
      pot: "0",
    };
    window.dispatchEvent(new Event("dodged-vip"));
  });
  await expect(vip).toContainText("Контракт VIP заморожен");
  await expect(
    vip.getByRole("button", { name: "VIP за 10 $" }),
  ).toBeDisabled();

  // When period ended with open escrow (`until: null, end: ts, pot > 0`), show «распределяется»
  // and past-tense 0-games copy; then 12 s auto-poll picks up Inactive after Distribute confirms.
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.support = {
      ...(control.state.support as Record<string, unknown>),
      error: null,
      until: null,
      end: 1_900_000_000,
      pot: "5000000000",
      played: [],
    };
    window.dispatchEvent(new Event("dodged-vip"));
  });
  await expect(vip).toContainText("распределяется");
  await expect(vip).toContainText("Срок VIP закончился");
  await expect(vip).toContainText("Бесплатных игр в этом периоде не было");
  await expect(vip).toContainText("К распределению");
  await expect(vip.getByRole("button", { name: "VIP за 10 $" })).toHaveCount(0);

  // Flip backend to Inactive WITHOUT firing dodged-vip: 12 s poll must pick it up automatically.
  await page.evaluate(() => {
    const control = (window as unknown as { screens: MockControl }).screens;
    control.state.support = {
      ...(control.state.support as Record<string, unknown>),
      until: null,
      end: null,
      pot: "0",
      played: [],
    };
  });
  await expect(vip).toContainText("не оформлен", { timeout: 20_000 });
  await expect(
    vip.getByRole("button", { name: "VIP за 10 $" }),
  ).toBeEnabled();
});

test("inactive VIP validates custom USD input (>= 10 $) and reflects dynamic seeder split in EarnPanel", async ({
  page,
}) => {
  await start(page, {
    catalog: showcase,
    view: {
      vipSplit: {
        treasuryBps: 4_500,
        authorBps: 4_000,
        seederBps: 1_500,
        curatorBps: 0,
      },
    },
    support: {},
  });

  // EarnPanel reflects the dynamic VIP seeder share (15 %) and 30-day payout timing.
  await page.getByRole("button", { name: "Условия раздачи" }).click();
  await expect(page.getByRole("dialog")).toContainText("15 % с VIP");
  await expect(page.getByRole("dialog")).toContainText(
    "с VIP — по итогам 30 дней",
  );
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Закрыть" })
    .click();

  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  await page.getByRole("button", { name: /^VIP/ }).click();
  const vip = page.getByRole("dialog");
  await expect(vip).toContainText("45 % — казне сети сразу; 55 % блокируется");
  await expect(vip).toContainText("15 % — раздающим их файлы");

  const input = vip.getByPlaceholder("Своя сумма, $");
  const submit = vip.getByRole("button", { name: "Оформить" });
  for (const bad of ["-10", "1", "2.5", "9.99", "100001", "10.555", "Infinity", "1e3", ""]) {
    await input.fill(bad);
    await expect(submit).toBeDisabled();
  }

  // Comma decimal ("12,5") normalizes and opens 30-day VIP escrow cleanly.
  await input.fill("12,5");
  await expect(submit).toBeEnabled();
  await submit.click();
  await expect.poll(() => calls(page, "support_pay")).toEqual([{ amount: "12.5" }]);
  await expect(vip.getByText("Оплата отправлена")).toBeVisible();
  await expect(submit).toBeDisabled();
  await expect(vip).toContainText("активен до", { timeout: 20_000 });
  await expect(vip).toContainText("К распределению");
});

// «≈ $» next to a price in GRAM (the rate is read by main from open sources).
test("a price shows its worth in dollars once the rate is known, and nothing before", async ({
  page,
}) => {
  const open = async (rate: number | null) => {
    await start(page, { catalog: showcase, rate });
    await page
      .getByRole("button", { name: "Подробнее: Полуночный экспресс" })
      .first()
      .click();
    return page.locator(".game-page");
  };
  // 1,5 GRAM at 1,2 dollars.
  expect(await (await open(1.2)).textContent()).toContain("≈ 1,80");
  await expect.poll(() => calls(page, "rate_status")).not.toEqual([]);
  // No rate: no dollar sign beside the price.
  expect(await (await open(null)).textContent()).not.toContain("≈ ");
});
