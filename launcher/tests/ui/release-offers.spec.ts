// «Вошли в релиз» of a commit and «Поблагодарить» of an accepted offer in
// «История»: beside a participant's line, never for the author of the
// record or an own offer; a thank-you never opens the offer.
import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import { card, launcherDiff } from "../screens/fixtures";
import { callsOf, installMock, replaceAnswers } from "../screens/mock";

const GAME = "0d".repeat(32);
const DAY = 86_400;
const NOW = Math.floor(Date.now() / 1000);

/** №7 and №6, three weeks apart, newest first. */
const commits: api.SourceCommit[] = [7, 6].map((n, i, all) => ({
  manifest: String(n).repeat(64),
  parent: all[i + 1] ? String(all[i + 1]).repeat(64) : null,
  version: `1.${n}`,
  files: 1,
  otherRecord: false,
  releaseId: n,
  activationAt: NOW - (2 + 21 * i) * DAY,
  stats: null,
}));
const offer = (id: string, n: number, author: boolean) =>
  ({
    id: id.padEnd(64, "0"),
    wallet: `0:${String(n).repeat(64)}`,
    walletShown: `0Q${String(n).repeat(46)}`,
    slot: 0,
    parent: commits[1].manifest,
    current: false,
    // Signed long before №7: the event is dated by the release it came in.
    signedAt: NOW - 30 * DAY,
    acceptedIn: 7,
    author,
  }) as api.OfferRow;
const stranger = offer("a1b2c3d4", 1, false);
const publisher = offer("77aa01bc", 2, true);
const ownOffer = offer("5e5e5e5e", 3, false);
const shelves: api.Shelves = {
  members: [stranger, publisher, ownOffer],
  paid: [],
  others: [],
  knownMembers: [],
};
const included = (row: api.OfferRow): api.IncludedOffer => ({
  id: row.id,
  wallet: row.wallet,
  walletShown: row.walletShown,
  author: !!row.author,
});
const diffs: Record<string, api.SourceDiff> = Object.fromEntries(
  commits.map((c, i) => [
    c.manifest,
    {
      ...launcherDiff,
      manifest: c.manifest,
      parent: c.parent,
      base: c.parent,
      // Only №7 took offers.
      offers: i === 0 ? [stranger, publisher, ownOffer].map(included) : [],
    } as api.SourceDiff,
  ]),
);
const tree: api.SourceTree = {
  release: commits[0].manifest,
  files: [{ path: "src/a.rs", size: 20 }],
  bytes: 20,
};

async function setup(page: Page) {
  await installMock(page, {
    // The own offer is signed by the account's wallet, raw as main gives it.
    wallet: { rawAddress: ownOffer.wallet },
    sources: {
      tree,
      files: {},
      saved: null,
      commits,
      diffs,
      own: [
        {
          id: ownOffer.id,
          slot: 0,
          signedAt: ownOffer.signedAt,
          withdrawn: false,
          working: false,
          acceptedIn: 7,
        },
      ],
      offers: shelves,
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
  await expect(sources.locator(".repo-commit")).toHaveCount(2);
  return sources;
}

test("an accepted offer in «История» names its release and thanks its participant only", async ({
  page,
}) => {
  const sources = await setup(page);
  const events = sources.locator(".repo-event");
  await expect(events).toHaveCount(3);
  // Dated by №7: the events stand above №7, not between №6 and older.
  const order = await sources
    .locator(".repo-log > li")
    .evaluateAll((all) =>
      all.map((li) =>
        li.classList.contains("repo-event") ? "event" : "commit",
      ),
    );
  expect(order.slice(0, 4)).toEqual(["event", "event", "event", "commit"]);
  const of = (id: string) =>
    events.filter({ has: page.locator(`[data-offer="${id}"]`) });
  const theirs = of(stranger.id);
  await expect(theirs).toContainText("принято в релизе №7");
  await expect(of(ownOffer.id)).toContainText(
    /Ваше предложение.*принято в релизе №7/,
  );
  const thank = (line: ReturnType<typeof of>) =>
    line.getByRole("button", { name: "Поблагодарить", exact: true });
  await expect(thank(theirs)).toHaveCount(1);
  await expect(thank(of(publisher.id))).toHaveCount(0);
  // The author's event says why in words; another participant's does not.
  await expect(of(publisher.id)).toContainText("автор записи");
  await expect(theirs).not.toContainText("автор записи");
  await expect(thank(of(ownOffer.id))).toHaveCount(0);

  // «Поблагодарить» is beside the row, not in it: the offer stays closed.
  await thank(theirs).click();
  await expect(sources.getByRole("tab", { name: /^История/ })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  expect(await callsOf(page, "change_offer")).toEqual([]);
  await theirs.getByRole("button", { name: "5,00 $" }).click();
  await expect
    .poll(() => callsOf(page, "thank"))
    .toEqual([{ gameKey: GAME, wallet: stranger.wallet, amount: "5" }]);
});

test("a release lists the offers that came in with it, «Поблагодарить» beside a participant's", async ({
  page,
}) => {
  const sources = await setup(page);
  await sources.locator(".repo-commit").first().click();
  const block = sources.getByRole("list", { name: "Вошли в релиз" });
  const lines = block.getByRole("listitem");
  await expect(lines).toHaveCount(3);
  await expect(lines.nth(0)).toContainText("a1b2c3d4");
  await expect(lines.nth(1)).toContainText("автор записи");
  const thank = block.getByRole("button", {
    name: "Поблагодарить",
    exact: true,
  });
  // Not the author of the record, not the own offer.
  await expect(thank).toHaveCount(1);
  await thank.click();
  await lines.nth(0).getByRole("button", { name: "1,00 $" }).click();
  await expect
    .poll(() => callsOf(page, "thank"))
    .toEqual([{ gameKey: GAME, wallet: stranger.wallet, amount: "1" }]);

  // An older release took none: no block, no text in its place.
  await sources.getByRole("button", { name: /← История/ }).click();
  await sources.locator(".repo-commit").nth(1).click();
  await expect(sources.locator(".repo-commit-title")).toContainText("№6");
  await expect(sources.getByText("Вошли в релиз")).toHaveCount(0);
});
