// «Поблагодарить» a participant: 1, 5, 20 $ or «Своя сумма» at an open offer
// and in «Участники» over the shelves; never the author's wallet, never the
// own. The curator has the same line.
import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import { participants } from "../../src/SourcesChanges";
import {
  card,
  curators,
  launcherDiff,
  launcherHistory,
  showcase,
} from "../screens/fixtures";
import {
  callsOf,
  installMock,
  replaceAnswers,
  type Scenario,
} from "../screens/mock";

const SHOTS = process.env.THANK_SHOTS;
/** The account's wallet as main gives it: raw beside the user-friendly
 * `address` of the fixture, which the window does not parse. */
const account = (raw: string) => ({ wallet: { rawAddress: raw } }) as Scenario;

const GAME = "0c".repeat(32);
const DAY = 86_400;
const NOW = Math.floor(Date.now() / 1000);
const RELEASE = "77".repeat(32);

const offer = (
  id: string,
  n: number,
  days: number,
  over: Partial<api.OfferRow> = {},
): api.OfferRow => ({
  id: id.padEnd(64, "0"),
  wallet: `0:${String(n).repeat(64)}`,
  walletShown: `0Q${String(n).repeat(46)}`,
  slot: 0,
  parent: RELEASE,
  current: true,
  signedAt: NOW - days * DAY,
  author: false,
  ...over,
});
/** Wallet 1: two offers, one «принято»; wallet 2 is the author of the
 * record; wallet 3 is the account's, it signed an own offer; wallet 4 is in
 * «Прочие»; wallet 5 is a member of the book without an offer now. */
const shelves: api.Shelves = {
  members: [
    offer("9c1ea7f0", 1, 10, { acceptedIn: 7 }),
    offer("77ab10c2", 1, 1, { slot: 1 }),
  ],
  paid: [offer("5d02c1e9", 2, 3, { author: true }), offer("a4e93b07", 3, 2)],
  others: [offer("3b8e0d41", 4, 5)],
  knownMembers: [
    {
      wallet: `0:${"5".repeat(64)}`,
      walletShown: `0Q${"5".repeat(46)}`,
      author: false,
    },
  ],
};
const own: api.OwnChange[] = [
  {
    id: "a4e93b07".padEnd(64, "0"),
    slot: 0,
    signedAt: NOW - 2 * DAY,
    withdrawn: false,
    working: true,
    acceptedIn: null,
  },
];

const view = (row: api.OfferRow): api.OfferView => ({
  ...launcherDiff,
  id: row.id,
  wallet: row.wallet,
  signedAt: row.signedAt,
  foreignBase: false,
  protected: [],
  changesDiff: null,
});

/** One release, newer than every offer: «История» shows it and, under it,
 * the accepted offer 9c1ea7f0 of wallet 1. */
const commits: api.SourceCommit[] = [
  {
    manifest: RELEASE,
    parent: null,
    version: "1.7",
    files: 0,
    otherRecord: false,
    releaseId: 7,
    activationAt: NOW - DAY / 2,
    stats: null,
  },
];

async function setup(page: Page, more: Scenario = {}) {
  const rows = [...shelves.members, ...shelves.paid!, ...shelves.others];
  await installMock(page, {
    ...account(shelves.paid![1].wallet),
    ...more,
    sources: {
      tree: { release: RELEASE, files: [], bytes: 0 },
      files: {},
      saved: null,
      own,
      commits,
      offers: shelves,
      opened: Object.fromEntries(rows.map((row) => [row.id, view(row)])),
    },
    catalog: {
      state: "ready",
      error: null,
      games: [card(GAME, 20, "Открытая игра", { openSource: true })],
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME }) => {
      mock.handlers.catalog_open_page = (args) => ({
        releaseId: 7,
        activationAt: 1_799_000_000,
        hiddenText: null,
        screenshots: [],
        sources: args.gameKey === GAME,
      });
    },
    { GAME },
  );
  await page.goto("/");
  await page.getByRole("button", { name: "Подробнее: Открытая игра" }).click();
  const sources = page.getByRole("region", { name: "Исходники" });
  await sources.getByRole("tab", { name: /Предложения/ }).click();
  return sources;
}

test("the participants are the wallets of the two shelves and the book, the newest first", () => {
  const people = participants(shelves);
  expect(
    people.map((p) => [p.wallet[2], p.offers, p.accepted, p.author]),
  ).toEqual([
    ["1", 2, 1, false],
    ["3", 1, 0, false],
    ["2", 1, 0, true],
    ["5", 0, 0, false],
  ]);
  expect(people[0].last).toBe(NOW - DAY);
  expect(people[3].last).toBeNull();
  // «Прочие» are not participants; a member with a row comes once.
  const once = participants({
    ...shelves,
    knownMembers: [
      { ...shelves.knownMembers![0], wallet: shelves.members[0].wallet },
    ],
  });
  expect(once.map((p) => p.wallet[2])).toEqual(["1", "3", "2"]);
  expect(
    participants({
      members: [],
      paid: null,
      others: shelves.others,
      knownMembers: [],
    }),
  ).toEqual([]);
});

test("an offer of another wallet has three sums; a click asks main for its wallet", async ({
  page,
}) => {
  const sources = await setup(page);
  await sources
    .getByRole("button", { name: "Открыть предложение 77ab10c2" })
    .click();
  // One layout everywhere: «Поблагодарить» ends the line of the address
  // (with «Скрыть участника» beside it) and opens the sums under the line.
  const opened = sources.locator(".repo-commit-view");
  const sums = opened.getByRole("group", { name: "Поблагодарить" });
  await expect(sums).toHaveCount(0);
  const line = opened.locator(".repo-thank-line");
  await expect(line).toHaveCount(1);
  await expect(
    line.getByRole("button", { name: "Скрыть участника" }),
  ).toHaveCount(1);
  const thank = line.getByRole("button", {
    name: "Поблагодарить",
    exact: true,
  });
  const [lineBox, thankBox] = [
    (await line.boundingBox())!,
    (await thank.boundingBox())!,
  ];
  expect(
    lineBox.x + lineBox.width - (thankBox.x + thankBox.width),
  ).toBeLessThan(1);
  await thank.click();
  await expect(sums).toContainText("Поблагодарить:");
  await expect(sums.getByRole("button")).toHaveText([
    "1,00 $",
    "5,00 $",
    "20,00 $",
    "Своя сумма",
  ]);
  await expect(sums.locator("input, textarea")).toHaveCount(0);
  await sums.getByRole("button", { name: "5,00 $", exact: true }).click();
  await expect(sums.getByRole("status")).toContainText("Перевод отправлен");
  expect(await callsOf(page, "thank")).toEqual([
    { gameKey: GAME, wallet: shelves.members[1].wallet, amount: "5" },
  ]);
});

test("no sums at the author's offer and at an own one", async ({ page }) => {
  const sources = await setup(page);
  for (const id of ["5d02c1e9", "a4e93b07"]) {
    await sources
      .getByRole("button", { name: `Открыть предложение ${id}` })
      .click();
    const opened = sources.locator(".repo-commit-view");
    await expect(opened.locator(".repo-thank-line")).toBeVisible();
    // The author's offer says so in words, as every line of a participant.
    if (id === "5d02c1e9") await expect(opened).toContainText("автор записи");
    else await expect(opened).not.toContainText("автор записи");
    // The sums open only from the button, so the button itself is checked.
    await expect(
      opened
        .locator(".repo-thank-line")
        .getByRole("button", { name: "Поблагодарить", exact: true }),
    ).toHaveCount(0);
    await opened.getByRole("button", { name: "← Предложения" }).click();
  }
});

test("«Участники» over the shelves: by date, the author marked, the book's members last", async ({
  page,
}) => {
  const sources = await setup(page);
  const block = sources.locator(".repo-people");
  await expect(block.locator("h4")).toHaveText("Люди 4");
  const lines = block.locator(".repo-person");
  await expect(lines).toHaveCount(4);
  await expect(lines.nth(0)).toContainText("заявок 2");
  await expect(lines.nth(0)).toContainText("принято 1");
  const thank = (i: number) =>
    lines.nth(i).getByRole("button", { name: "Поблагодарить", exact: true });
  await expect(thank(0)).toHaveCount(1);
  await expect(lines.nth(0).getByRole("group")).toHaveCount(0);
  // The own wallet: no «Поблагодарить».
  await expect(lines.nth(1)).toContainText("заявок 1");
  await expect(lines.nth(1)).not.toContainText("принято");
  await expect(thank(1)).toHaveCount(0);
  // The author of the record: a mark in words, as in «Вошли в релиз».
  await expect(lines.nth(2)).toContainText("автор записи");
  await expect(lines.nth(2).locator(".chip")).toHaveCount(0);
  await expect(thank(2)).toHaveCount(0);
  // A member without an offer now: no number, no date, «Поблагодарить».
  await expect(lines.nth(3)).not.toContainText("заявок");
  await expect(thank(3)).toHaveCount(1);
  // «Прочие» are not in it; the lines are not buttons.
  await expect(block).not.toContainText("4444");
  await thank(3).click();
  await expect(thank(3)).toHaveAttribute("aria-expanded", "true");
  await lines
    .nth(3)
    .getByRole("button", { name: "1,00 $", exact: true })
    .click();
  expect(await callsOf(page, "thank")).toEqual([
    { gameKey: GAME, wallet: `0:${"5".repeat(64)}`, amount: "1" },
  ]);
  // The shelves stay as they were under it.
  await expect(sources.locator(".repo-shelf > h4")).toHaveText([
    "Участники",
    "Оплатившие",
  ]);
});

test("«Своя сумма» opens a field in dollars; main's refusal shows under the line", async ({
  page,
}) => {
  const sources = await setup(page);
  const line = sources.locator(".repo-people .repo-person").nth(0);
  await line
    .getByRole("button", { name: "Поблагодарить", exact: true })
    .click();
  const sums = line.getByRole("group", { name: "Поблагодарить" });
  await sums.getByRole("button", { name: "Своя сумма" }).click();
  const field = sums.getByRole("textbox", { name: "Своя сумма, $" });
  const go = sums.getByRole("button", { name: "Поблагодарить", exact: true });
  await expect(go).toBeDisabled();
  await field.fill("12,5");
  if (SHOTS)
    await sources
      .locator(".repo-people")
      .screenshot({ path: `${SHOTS}/th2-participant-own.png` });
  await go.click();
  await expect(sums.getByRole("status")).toContainText("Перевод отправлен");
  expect(await callsOf(page, "thank")).toEqual([
    // The text as typed: main reads «12,5» itself (core/thank.rs).
    { gameKey: GAME, wallet: shelves.members[0].wallet, amount: "12,5" },
  ]);
  await field.fill("0,4");
  await go.click();
  await expect(sums.getByRole("alert")).toHaveText(
    "Сумма благодарности — от 0,5 $.",
  );
});

test("no «Поблагодарить» at the account's own wallet without own offers", async ({
  page,
}) => {
  const member = shelves.knownMembers![0].wallet;
  const sources = await setup(page, account(member));
  const lines = sources.locator(".repo-people .repo-person");
  await expect(lines).toHaveCount(4);
  await expect(lines.nth(3)).toContainText("5555");
  const thank = (i: number) =>
    lines.nth(i).getByRole("button", { name: "Поблагодарить", exact: true });
  await expect(thank(0)).toHaveCount(1);
  await expect(thank(3)).toHaveCount(0);
});

test("«История»: «Поблагодарить» beside an accepted offer, not when its wallet is the account's", async ({
  page,
}) => {
  const event = async (sources: Awaited<ReturnType<typeof setup>>) => {
    await sources.getByRole("tab", { name: /^История/ }).click();
    const line = sources
      .locator(".repo-event")
      .filter({ has: page.locator(`[data-offer^="9c1ea7f0"]`) });
    await expect(line).toHaveCount(1);
    return line;
  };
  let line = await event(await setup(page));
  await expect(
    line.getByRole("button", { name: "Поблагодарить", exact: true }),
  ).toHaveCount(1);
  // Wallet 1 is the account's, with no own offers on this disk (a new
  // device): no button that would open nothing.
  line = await event(await setup(page, account(shelves.members[0].wallet)));
  await expect(line).toContainText("9c1ea7f0");
  await expect(
    line.getByRole("button", { name: "Поблагодарить", exact: true }),
  ).toHaveCount(0);
});

test("the page «Лаунчер»: its participants have «Поблагодарить» as a game's", async ({
  page,
}) => {
  await installMock(page, {
    ...account(shelves.paid![1].wallet),
    sources: {
      tree: { release: RELEASE, files: [], bytes: 0 },
      files: {},
      saved: null,
      own,
      commits,
      offers: shelves,
      opened: {},
    },
    history: launcherHistory,
  });
  await page.goto("/");
  await page.locator("nav .nav-item", { hasText: "Лаунчер" }).click();
  const sources = page.getByRole("region", { name: "Исходники" });
  await sources.getByRole("tab", { name: /Предложения/ }).click();
  const lines = sources.locator(".repo-people .repo-person");
  await expect(lines).toHaveCount(4);
  const thank = (i: number) =>
    lines.nth(i).getByRole("button", { name: "Поблагодарить", exact: true });
  await expect(thank(0)).toHaveCount(1);
  await expect(thank(1)).toHaveCount(0);
  await expect(thank(2)).toHaveCount(0);
  await thank(0).click();
  await lines
    .nth(0)
    .getByRole("button", { name: "1,00 $", exact: true })
    .click();
  // Thanked within the launcher's own record.
  expect(await callsOf(page, "thank")).toEqual([
    {
      gameKey: launcherHistory.steps[0].record,
      wallet: shelves.members[0].wallet,
      amount: "1",
    },
  ]);
});

test("the curator has the same «Своя сумма»", async ({ page }) => {
  await installMock(page, { catalog: { ...showcase, curators } });
  await page.goto("/");
  const bar = page.getByRole("region", { name: "Кураторы" });
  await bar.locator("summary").click();
  const row = bar.locator("li", { hasText: "Куратор Север" });
  await row.getByRole("button", { name: "Поблагодарить" }).click();
  const sums = row.getByRole("group", { name: "Поблагодарить" });
  await sums.getByRole("button", { name: "Своя сумма" }).click();
  // One label of the sums, as a participant's: the native window says the rest.
  await expect(sums).toContainText("Поблагодарить:");
  await expect(sums).not.toContainText("без возврата");
  await sums.getByRole("textbox", { name: "Своя сумма, $" }).fill("3");
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/th1-curator.png` });
  await sums
    .getByRole("button", { name: "Поблагодарить", exact: true })
    .click();
  await expect(sums.getByRole("status")).toContainText("Перевод отправлен");
  expect((await callsOf(page, "thank")).map((c) => c.amount)).toEqual(["3"]);
});
