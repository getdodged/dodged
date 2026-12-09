// «История» as a repository has it: the events of offers between the
// releases, a release compared with any older one, «История файла».
import { test, expect, type Page } from "@playwright/test";
import { activity, feed, type Activity } from "../../src/activity";
import { pulse, weekOf, WEEKS } from "../../src/pulse";
import type * as api from "../../src/api";
import { card, launcherDiff } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";

const GAME = "0c".repeat(32);
const DAY = 86_400;
const NOW = Math.floor(Date.now() / 1000);

/** №7 … №4, three weeks apart, newest first. */
const commits: api.SourceCommit[] = [7, 6, 5, 4].map((n, i, all) => ({
  manifest: String(n).repeat(64),
  parent: all[i + 1] ? String(all[i + 1]).repeat(64) : null,
  version: `1.${n}`,
  files: 1,
  otherRecord: false,
  releaseId: n,
  activationAt: NOW - (2 + 21 * i) * DAY,
  stats: null,
}));
const file = (path: string, change: string) => ({
  ...launcherDiff.files[0],
  path,
  change,
});
/** Each release changed `src/a.rs` but №6, which added `b.txt`; №4 added
 * `src/a.rs`. */
const diffs: Record<string, api.LauncherStepDiff> = Object.fromEntries(
  commits.map((c, i) => [
    c.manifest,
    {
      ...launcherDiff,
      manifest: c.manifest,
      parent: c.parent,
      base: c.parent,
      files:
        i === 1
          ? [file("b.txt", "added")]
          : [file("src/a.rs", i === 3 ? "added" : "changed")],
      total: 1,
    } as api.LauncherStepDiff,
  ]),
);
const tree: api.SourceTree = {
  release: commits[0].manifest,
  files: [
    { path: "src/a.rs", size: 20 },
    { path: "b.txt", size: 2 },
  ],
  bytes: 22,
};
const text = (path: string): api.SourceText => ({
  path,
  size: 20,
  blake3: "aa".repeat(32),
  lines: [
    {
      sign: "context",
      old: 1,
      new: 1,
      text: "fn main() {}",
      long: false,
      hidden: [],
      noNewline: false,
    },
  ],
  opaque: null,
});
const offer = (
  id: string,
  n: number,
  days: number,
  acceptedIn: number | null,
) =>
  ({
    id: id.padEnd(64, "0"),
    wallet: `0:${String(n).repeat(64)}`,
    walletShown: `0Q${String(n).repeat(46)}`,
    slot: 0,
    parent: commits[1].manifest,
    current: false,
    signedAt: NOW - days * DAY,
    acceptedIn,
    author: false,
  }) as api.OfferRow;
const shelves: api.Shelves = {
  // Accepted in №6: dated by it, between №7 and №6. Not accepted: no event.
  members: [offer("9c1ea7f0", 1, 10, 6), offer("77ab10c2", 1, 1, null)],
  paid: [],
  // «Прочие» never come into the feed, accepted or not.
  others: [offer("3b8e0d41", 3, 5, 6)],
  knownMembers: [],
};
const own: api.OwnChange[] = [
  // Withdrawn 30 days ago: between №6 and №5.
  {
    id: "a4e93b07".padEnd(64, "0"),
    slot: 1,
    signedAt: NOW - 30 * DAY,
    withdrawn: true,
    working: false,
    acceptedIn: null,
  },
];

async function setup(page: Page, list = commits) {
  await installMock(page, {
    sources: {
      tree,
      files: { "src/a.rs": text("src/a.rs"), "b.txt": text("b.txt") },
      saved: null,
      commits: list,
      diffs,
      own,
      offers: shelves,
      opened: {
        [shelves.members[0].id]: {
          ...launcherDiff,
          id: shelves.members[0].id,
          wallet: shelves.members[0].wallet,
          signedAt: shelves.members[0].signedAt,
          foreignBase: false,
          protected: [],
          changesDiff: null,
        },
      },
    },
    catalog: {
      state: "ready",
      error: null,
      games: [card(GAME, 20, "Открытая игра", { openSource: true })],
    },
  });
  await replaceAnswers(
    page,
    (mock, { GAME, tree, at }) => {
      mock.handlers.catalog_open_page = (args) => ({
        releaseId: 7,
        activationAt: at,
        hiddenText: null,
        screenshots: [],
        sources: args.gameKey === GAME,
      });
      mock.handlers.sources_tree = () => tree;
    },
    { GAME, tree, at: commits[0].activationAt },
  );
  await page.goto("/");
  await page.getByRole("button", { name: "Подробнее: Открытая игра" }).click();
  const sources = page.getByRole("region", { name: "Исходники" });
  await sources.getByRole("tab", { name: /^История/ }).click();
  await expect(sources.locator(".repo-commit")).toHaveCount(list.length);
  return sources;
}

test("the events of offers stand between the releases by date and open their offer", async ({
  page,
}) => {
  const sources = await setup(page);
  const items = sources.locator(".repo-log > li:not(.repo-log-end)");
  await expect(items).toHaveCount(6);
  const kinds = await items.evaluateAll((all) =>
    all.map((li) =>
      li.classList.contains("repo-event")
        ? (li.textContent ?? "").replace(/\s+/g, " ")
        : (li.querySelector("strong")?.textContent ?? ""),
    ),
  );
  expect(kinds[0]).toBe("1.7");
  expect(kinds[1]).toMatch(/Предложение.*9c1ea7f0.*0Q1111.*принято/);
  expect(kinds[2]).toBe("1.6");
  expect(kinds[3]).toMatch(/Ваше предложение.*a4e93b07.*отозвано/);
  expect(kinds.slice(4)).toEqual(["1.5", "1.4"]);
  // The book of this disk only: no search in the network for the events.
  expect(await callsOf(page, "change_offers")).toEqual([
    { gameKey: GAME, search: false },
  ]);

  // ↑ / ↓ go along the releases only.
  const rows = sources.locator(".repo-commit");
  await rows.nth(0).focus();
  await page.keyboard.press("ArrowDown");
  await expect(rows.nth(1)).toBeFocused();

  // Enter on an event: «Предложения» with that offer open.
  await sources.locator(".repo-event-row").first().focus();
  await page.keyboard.press("Enter");
  await expect(
    sources.getByRole("tab", { name: /Предложения/ }),
  ).toHaveAttribute("aria-selected", "true");
  await expect
    .poll(async () => (await callsOf(page, "change_offer"))[0])
    .toMatchObject({
      gameKey: GAME,
      line: { id: shelves.members[0].id, slot: 0 },
    });
});

test("a release is compared with an older one chosen beside its name", async ({
  page,
}) => {
  const sources = await setup(page);
  await sources.locator(".repo-commit").first().click();
  const title = sources.locator(".repo-commit-title");
  await expect(title).toContainText("Релиз №7 против");
  await expect(title.locator(".select-button")).toHaveText("№6");
  await title.locator(".select-button").click();
  await expect(sources.getByRole("option")).toHaveText(["№6", "№5", "№4"]);
  await sources.getByRole("option", { name: "№5" }).click();
  await expect(title.locator(".select-button")).toHaveText("№5");
  expect(await callsOf(page, "sources_diff")).toEqual([
    { gameKey: GAME, manifest: commits[0].manifest },
    { gameKey: GAME, manifest: commits[0].manifest, base: commits[2].manifest },
  ]);
  await expect(sources.locator(".diff-file").first()).toBeVisible();
});

test("«История файла»: a chip of the path, only its releases, × takes it off", async ({
  page,
}) => {
  const sources = await setup(page);
  await sources.getByRole("tab", { name: "Код" }).click();
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  await nav.getByRole("button", { name: /^▸?\s*src\// }).click();
  await nav.getByRole("button", { name: /a\.rs/ }).click();
  await sources.getByRole("button", { name: "История файла" }).click();
  await expect(sources.getByRole("tab", { name: /^История/ })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await expect(sources.locator(".repo-filter")).toContainText("src/a.rs");
  const rows = sources.locator(".repo-commit");
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText(/1\.7.*изменён/);
  await expect(rows.nth(2)).toContainText(/1\.4.*добавлен/);
  // No events while the history is of one file.
  await expect(sources.locator(".repo-event")).toHaveCount(0);
  expect(await callsOf(page, "sources_file_history")).toEqual([
    { gameKey: GAME, path: "src/a.rs" },
  ]);
  // A row opens the release with its files filtered by the path.
  await rows.nth(1).click();
  await expect(
    sources.getByRole("searchbox", { name: "Фильтр по пути" }),
  ).toHaveValue("src/a.rs");
  await sources.getByRole("button", { name: /← История файла/ }).click();
  await sources.getByRole("button", { name: "Убрать фильтр src/a.rs" }).click();
  await expect(sources.locator(".repo-filter")).toHaveCount(0);
  await expect(rows).toHaveCount(4);
  await expect(sources.locator(".repo-event")).toHaveCount(2);
});

test("the feed: events older than the last release wait for «Показать ещё»", () => {
  const event = (at: number): Activity => ({
    kind: "offer",
    at,
    row: offer(String(at), 1, 0, 6),
  });
  const releases = [{ at: 30 }, { at: null }, { at: 10 }];
  const dated = (r: { at: number | null }) => r.at;
  const order = (more: boolean) =>
    feed(releases, dated, [event(5), event(30), event(20)], more).map((item) =>
      "event" in item ? `e${item.event.at}` : `r${item.commit.at}`,
    );
  expect(order(true)).toEqual(["e30", "r30", "rnull", "e20", "r10"]);
  expect(order(false)).toEqual(["e30", "r30", "rnull", "e20", "r10", "e5"]);
});

/** №7 … №4 at 2, 12, 22 and 40 days: three in 30 days, one in 7. */
const recent = commits.map((c, i) => ({
  ...c,
  activationAt: NOW - [2, 12, 22, 40][i] * DAY,
  files: [3, 5, 7, 11][i],
}));

test("«Активность» over «История»: 7 | 30 days, the weeks, «ждут» opens «Предложения»", async ({
  page,
}) => {
  const sources = await setup(page, recent);
  // The book was read once, when the page opened.
  expect(await callsOf(page, "change_offers")).toEqual([
    { gameKey: GAME, search: false },
  ]);
  await expect(sources.locator(".repo-meta")).toContainText(
    /4 коммита\s*участников 1/,
  );
  const facts = sources.locator(".repo-pulse-facts");
  await expect(facts).toHaveText(
    "За 30 дней:релизов 3принято предложений 1ждут 1участников 1изменено файлов 15",
  );
  // The switch is a named group, as every segment row.
  await sources
    .getByRole("group", { name: "Активность" })
    .getByRole("button", { name: "7 дней" })
    .click();
  await expect(facts).toHaveText(
    "За 7 дней:релизов 1ждут 1участников 1изменено файлов 3",
  );
  await expect(sources.getByRole("button", { name: "7 дней" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  // 12 weeks by UTC; №7 is in the current one.
  const weeks = sources.locator(".repo-pulse-week");
  await expect(weeks).toHaveCount(12);
  const monday = new Date(weekOf(NOW) * 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  await expect(weeks.last()).toHaveAttribute(
    "title",
    `неделя с ${two(monday.getUTCDate())}.${two(monday.getUTCMonth() + 1)}: ${
      [2, 12, 22, 40].filter((d) => NOW - d * DAY >= weekOf(NOW)).length
    }`,
  );
  // «ждут» opens «Предложения»; there «Участники» is one heading, the
  // block of wallets is «Люди».
  await facts.getByRole("button", { name: "ждут 1" }).click();
  await expect(
    sources.getByRole("tab", { name: /Предложения/ }),
  ).toHaveAttribute("aria-selected", "true");
  await expect(sources.locator(".repo-people > h4")).toContainText("Люди");
  await expect(sources.locator("h4", { hasText: /^Участники/ })).toHaveCount(1);
});

test("pulse: the windows of 30 and 7 days, the weeks by UTC, «≥ N»", () => {
  // Monday 16.11.2026, 12:00 UTC.
  const now = Date.UTC(2026, 10, 16, 12) / 1000;
  const monday = Date.UTC(2026, 10, 16) / 1000;
  expect(weekOf(now)).toBe(monday);
  // Sunday 23:59 UTC is the week before.
  expect(weekOf(monday - 60)).toBe(monday - 7 * DAY);
  const at = (days: number, files: number | null = 1) => ({
    at: now - days * DAY,
    files,
  });
  const releases = [
    at(0.4),
    at(12, 4),
    at(22, null),
    at(40, 2),
    { at: null, files: 9 },
  ];
  const month = pulse(releases, null, now, 30);
  expect(month).toMatchObject({
    releases: 3,
    files: 5,
    atLeast: false,
    offers: null,
  });
  expect(pulse(releases, null, now, 7)).toMatchObject({
    releases: 1,
    files: 1,
  });
  // The weeks: 12, oldest first, from Monday by UTC.
  expect(month.weeks).toHaveLength(WEEKS);
  expect(month.weeks[11].from).toBe(monday);
  expect(month.weeks[0].from).toBe(monday - 11 * 7 * DAY);
  expect(month.weeks.map((w) => w.count)).toEqual([
    0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 1,
  ]);
  // More pages and the oldest read still in the window: «≥ N».
  const page = releases.slice(0, 3);
  expect(pulse(page, null, now, 30, true).atLeast).toBe(true);
  expect(pulse(page, null, now, 7, true).atLeast).toBe(false);
  expect(pulse(releases, null, now, 30, true).atLeast).toBe(false);
  // A release dated in the future (a clock behind) is in no window and in
  // no week: the count and the strip agree.
  const ahead = [at(-2), at(0.2)];
  expect(pulse(ahead, null, now, 7).releases).toBe(1);
  expect(pulse(ahead, null, now, 7).weeks[11].count).toBe(1);
  // The book: accepted on the date of its event in «История» (the release
  // that took it, else its signature), waiting signed in the window,
  // «Оплатившие» and «Прочие» not credited, the wallets different. №1 and
  // №4 are not read here: dated by the signature.
  const row = (n: number, days: number, acceptedIn: number | null) =>
    ({
      ...offer(String(n), n, 0, acceptedIn),
      signedAt: now - days * DAY,
    }) as api.OfferRow;
  const shelvesOf: api.Shelves = {
    members: [
      row(1, 3, 1),
      row(1, 5, null),
      row(2, 20, null),
      // Signed 9 days ago, accepted in №7 two days ago: inside 7 days.
      row(5, 9, 7),
    ],
    // Accepted lines of «Оплатившие» are no events: a copy may stand there.
    paid: [row(4, 40, 4), row(7, 1, 7)],
    others: [row(3, 1, null)],
  };
  // An own offer accepted in №7: counted, its wallet from the book.
  const own: api.OwnChange[] = [
    {
      id: row(6, 0, null).id,
      slot: 0,
      signedAt: now - 15 * DAY,
      withdrawn: false,
      working: false,
      acceptedIn: 7,
    },
  ];
  shelvesOf.members.push(row(6, 15, 7));
  const events = activity(shelvesOf, own, (n) =>
    n === 7 ? now - 2 * DAY : null,
  );
  const book = { shelves: shelvesOf, events };
  expect(pulse([], book, now, 30).offers).toEqual({
    accepted: 3,
    waiting: 2,
    people: 4,
  });
  expect(pulse([], book, now, 7).offers).toEqual({
    accepted: 3,
    waiting: 1,
    people: 3,
  });
});
