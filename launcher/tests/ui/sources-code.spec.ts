import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import { card, launcherDiff } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  replaceAnswers,
  type MockControl,
} from "../screens/mock";

// «Код» as on the page of a repository: «Перейти к файлу…» over a large
// tree, copying a file and «путь:строка», the shares of languages.

const OPEN = "0c".repeat(32);
const RELEASE = "e1".repeat(32);

/** 24 files: Rust and C# by most bytes, then JSON, Markdown, a picture. */
const listing: { path: string; size: number }[] = [
  { path: "README.md", size: 400 },
  { path: "assets/logo.png", size: 6000 },
  { path: "config/game.json", size: 900 },
  { path: "config/keys.json", size: 300 },
  ...Array.from({ length: 10 }, (_, i) => ({
    path: `src/net/part${i}.rs`,
    size: 1000,
  })),
  { path: "src/net/peer.rs", size: 2000 },
  { path: "src/main.rs", size: 1500 },
  ...Array.from({ length: 8 }, (_, i) => ({
    path: `scripts/Player${i}.cs`,
    size: 800,
  })),
];

const tree: api.SourceTree = {
  release: RELEASE,
  files: listing,
  bytes: listing.reduce((sum, f) => sum + f.size, 0),
};

const line = (n: number, text: string): api.LauncherDiffLine => ({
  sign: "context",
  old: null,
  new: n,
  text,
  long: false,
  hidden: [],
  noNewline: false,
});

const files: Record<string, api.SourceText> = Object.fromEntries(
  listing.map(({ path, size }) => [
    path,
    path.endsWith(".png")
      ? {
          path,
          size,
          blake3: "9a".repeat(32),
          lines: [],
          opaque: "binary" as const,
        }
      : {
          path,
          size,
          blake3: "bb".repeat(32),
          lines: [line(1, `// ${path}`), line(2, "fn peer() {}"), line(3, "")],
          opaque: null,
        },
  ]),
);

async function setup(page: Page, listed: api.SourceTree = tree) {
  await installMock(page, {
    sources: { tree: listed, files, saved: null },
    clipboard: "ok",
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(OPEN, 20, "Открытая игра", {
          curators: ["Куратор А"],
          openSource: true,
        }),
      ],
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подробнее: Открытая игра" }).click();
  const sources = page.getByRole("region", { name: "Исходники" });
  // The README of the root is open first.
  if (listed.files.some((f) => f.path === "README.md"))
    await expect(
      sources.getByRole("region", { name: "README.md" }),
    ).toBeVisible();
  return sources;
}

const copied = (page: Page) =>
  page.evaluate(
    () => (window as unknown as { screens: MockControl }).screens.copied,
  );

test("«Перейти к файлу…»: T, a part of the path, Enter opens; Esc gives the tree back", async ({
  page,
}) => {
  const sources = await setup(page);
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  const field = nav.getByRole("searchbox", { name: "Перейти к файлу…" });
  await expect(field).toBeVisible();
  // T outside a field puts the focus into it.
  await page.locator("body").click({ position: { x: 1, y: 1 } });
  await page.keyboard.press("t");
  await expect(field).toBeFocused();
  // Any case; only the paths with the part, the part marked.
  await page.keyboard.type("PEER");
  const found = nav.locator(".repo-found li");
  await expect(found).toHaveCount(1);
  await expect(found).toContainText("src/net/peer.rs");
  await expect(found.locator("mark")).toHaveText("peer");
  await field.fill("net/part");
  await expect(found).toHaveCount(10);
  await expect(found.locator('button[aria-current="true"]')).toContainText(
    "src/net/part0.rs",
  );
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(found.locator('button[aria-current="true"]')).toContainText(
    "src/net/part2.rs",
  );
  await page.keyboard.press("Enter");
  // As a click in the tree: the file on its sheet, its folders open.
  await expect(
    sources.getByRole("region", { name: "src/net/part2.rs" }),
  ).toBeVisible();
  await expect(field).toHaveValue("");
  await expect(nav.getByRole("button", { name: /part2\.rs/ })).toHaveAttribute(
    "aria-current",
    "true",
  );
  await expect(
    nav.getByRole("button", { name: /^▾?\s*net\// }),
  ).toHaveAttribute("aria-expanded", "true");
  // Nothing found: one line; Esc clears and the tree is back.
  await field.click();
  await page.keyboard.type("нет-такого");
  await expect(nav).toContainText("Нет файлов");
  await expect(nav.locator(".repo-found")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(field).toHaveValue("");
  await expect(field).not.toBeFocused();
  await expect(nav.getByRole("button", { name: /README\.md/ })).toBeVisible();
  // The page of the game stays: Esc cleared the field only.
  await expect(sources).toBeVisible();
});

test("a small tree has no «Перейти к файлу…»", async ({ page }) => {
  const sources = await setup(page, {
    release: RELEASE,
    files: listing.slice(0, 4),
    bytes: 7600,
  });
  await expect(
    sources.getByRole("searchbox", { name: "Перейти к файлу…" }),
  ).toHaveCount(0);
});

test("«Копировать», «Копировать путь» and a line picked by its number", async ({
  page,
}) => {
  const sources = await setup(page);
  const sheet = sources.getByRole("region", { name: "README.md" });
  const path = sheet.getByRole("button", { name: "Копировать путь" });
  await path.click();
  expect((await copied(page)).at(-1)).toBe("README.md");
  await sheet.getByRole("button", { name: "Копировать", exact: true }).click();
  expect((await copied(page)).at(-1)).toBe("// README.md\nfn peer() {}\n\n");
  // A click on a number picks the line: «путь:строка».
  const number = sheet.getByRole("button", { name: "Строка 2" });
  await number.click();
  await expect(number).toHaveAttribute("aria-pressed", "true");
  await expect(sheet.locator('.diff-line[data-line="2"]')).toHaveClass(/sel/);
  await path.click();
  expect((await copied(page)).at(-1)).toBe("README.md:2");
  // A second click lets it go.
  await number.click();
  await expect(number).toHaveAttribute("aria-pressed", "false");
  await path.click();
  expect((await copied(page)).at(-1)).toBe("README.md");
  // Another file starts with no line picked; a binary one has no «Копировать».
  await number.click();
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  await nav.getByRole("button", { name: /assets\// }).click();
  await nav.getByRole("button", { name: /logo\.png/ }).click();
  const logo = sources.getByRole("region", { name: "assets/logo.png" });
  await expect(logo).toContainText("двоичный файл");
  await expect(
    logo.getByRole("button", { name: "Копировать", exact: true }),
  ).toHaveCount(0);
  await logo.getByRole("button", { name: "Копировать путь" }).click();
  expect((await copied(page)).at(-1)).toBe("assets/logo.png");
  await nav.getByRole("button", { name: /README\.md/ }).click();
  await expect(
    sources
      .getByRole("region", { name: "README.md" })
      .getByRole("button", { name: "Строка 2" }),
  ).toHaveAttribute("aria-pressed", "false");
});

test("the shares of languages add up to 100 %, the rest is «прочее»", async ({
  page,
}) => {
  const sources = await setup(page);
  const langs = sources.locator(".repo-meta .repo-langs");
  // Rust 13 500 of 27 500 bytes, C# 6 400, JSON 1 200, Markdown 400; the
  // picture — «прочее». Whole percents by the largest remainder.
  const shares = await langs
    .locator("[data-share]")
    .evaluateAll((all) => all.map((s) => Number(s.getAttribute("data-share"))));
  expect(shares).toHaveLength(5);
  expect(shares.reduce((sum, n) => sum + n, 0)).toBe(100);
  await expect(langs.locator(".repo-lang")).toHaveText([
    "Rust 49 %",
    "C# 23 %",
    "JSON 4 %",
    "Markdown 2 %",
    "прочее 22 %",
  ]);
  await expect(langs.locator("[data-share]").first()).toHaveAttribute(
    "title",
    /^Rust · 13,2 КиБ$/,
  );
});

test("no bar when every file is «прочее»", async ({ page }) => {
  const sources = await setup(page, {
    release: RELEASE,
    files: [
      { path: "README", size: 100 },
      ...listing.slice(1, 2),
      ...Array.from({ length: 20 }, (_, i) => ({
        path: `data/level${i}.pak`,
        size: 10,
      })),
    ],
    bytes: 6300,
  });
  await expect(sources.locator(".repo-meta")).toContainText("22 файла");
  await expect(sources.locator(".repo-langs")).toHaveCount(0);
});

// «Код» tied to the releases: the last change of each row, a folder with
// its README, a range of lines, the code of an older release.

const NOW = Math.floor(Date.now() / 1000);
const DAY = 86_400;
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
const lastOf = (i: number, before = false): api.SourceLast => ({
  manifest: commits[i].manifest,
  parent: commits[i].parent,
  depth: i,
  n: commits[i].releaseId,
  at: commits[i].activationAt,
  before,
  otherRecord: false,
});
/** A release of a fork under №4: it has no number here. */
const FORK = "f0".repeat(32);
const forkLast: api.SourceLast = {
  manifest: FORK,
  parent: null,
  depth: 4,
  n: null,
  at: null,
  before: false,
  otherRecord: true,
};
const diffs: Record<string, api.LauncherStepDiff> = Object.fromEntries(
  [...commits, { manifest: FORK, parent: null }].map((c) => [
    c.manifest,
    {
      ...launcherDiff,
      manifest: c.manifest,
      parent: c.parent,
      base: c.parent,
    } as api.LauncherStepDiff,
  ]),
);
const repo: api.SourceTree = {
  release: commits[0].manifest,
  files: [
    { path: "README.md", size: 400, last: lastOf(1) },
    { path: "src/README.md", size: 100, last: lastOf(3, true) },
    { path: "src/a.rs", size: 900, last: lastOf(0) },
    { path: "src/fork.rs", size: 100, last: forkLast },
  ],
  bytes: 1500,
};
const lines = (path: string, count: number): api.SourceText => ({
  path,
  size: 100,
  blake3: "cc".repeat(32),
  lines: Array.from({ length: count }, (_, i) =>
    line(i + 1, `${path} ${i + 1}`),
  ),
  opaque: null,
});
const older: api.SourceTree = {
  release: commits[2].manifest,
  files: [{ path: "README.md", size: 300, last: lastOf(0) }],
  bytes: 300,
};

async function repository(page: Page, before?: () => Promise<void>) {
  await installMock(page, {
    sources: {
      tree: repo,
      files: {
        "README.md": lines("README.md", 3),
        "src/README.md": lines("src/README.md", 2),
        "src/a.rs": lines("src/a.rs", 30),
        "src/fork.rs": lines("src/fork.rs", 1),
      },
      saved: { folder: "C:\\src", files: 1 },
      commits,
      diffs,
      older: {
        [older.release]: {
          tree: older,
          files: { "README.md": lines("README.md", 2) },
        },
      },
    },
    clipboard: "ok",
    catalog: {
      state: "ready",
      error: null,
      games: [
        card(OPEN, 20, "Открытая игра", {
          curators: ["Куратор А"],
          openSource: true,
        }),
      ],
    },
  });
  await before?.();
  await page.goto("/");
  await page.getByRole("button", { name: "Подробнее: Открытая игра" }).click();
  return page.getByRole("region", { name: "Исходники" });
}

test("the column of the last change: a folder by its newest file, №N opens the release filtered by the path", async ({
  page,
}) => {
  const sources = await repository(page);
  const list = sources.getByRole("list", { name: "Список папки" });
  const rows = list.locator("> li");
  await expect(rows).toHaveCount(2);
  // Folders first: src/ by its newest file a.rs (№7); README.md by №6.
  await expect(rows.nth(0)).toContainText("src/");
  await expect(rows.nth(0).locator(".repo-last")).toHaveText(/^№7 · /);
  await expect(rows.nth(1).locator(".repo-last")).toHaveText(/^№6 · /);
  await sources.getByRole("button", { name: "Изменение №6" }).click();
  await expect(sources.locator(".repo-commit-title")).toContainText("Релиз №6");
  await expect(
    sources.getByRole("button", { name: "← История файла" }),
  ).toBeVisible();
  // Older than the history read: «раньше №4», no button.
  await sources.getByRole("tab", { name: /Код/ }).click();
  await sources
    .getByRole("navigation", { name: "Файлы исходников" })
    .getByRole("button", { name: /src\// })
    .click();
  await expect(
    sources.locator('.repo-list li:has-text("README.md") .repo-last'),
  ).toHaveText("раньше №4");
  // A fork's release and the current one are no «Код этого релиза».
  await sources.getByRole("button", { name: "Изменение f0f0f0f0" }).click();
  await expect(sources.locator(".repo-commit-title")).toBeVisible();
  await expect(
    sources.getByRole("button", { name: "Код этого релиза" }),
  ).toHaveCount(0);
  await sources.getByRole("tab", { name: /Код/ }).click();
  await sources
    .getByRole("navigation", { name: "Файлы исходников" })
    .getByRole("button", { name: /src\// })
    .click();
  await sources.getByRole("button", { name: "Изменение №7" }).click();
  await expect(sources.locator(".repo-commit-title")).toContainText("Релиз №7");
  await expect(
    sources.getByRole("button", { name: "Код этого релиза" }),
  ).toHaveCount(0);
});

test("a folder of the tree opens with its list and its README; the crumbs name it", async ({
  page,
}) => {
  const sources = await repository(page);
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  await nav.getByRole("button", { name: /src\// }).click();
  await expect(nav.getByRole("button", { name: /src\// })).toHaveAttribute(
    "aria-expanded",
    "true",
  );
  const folder = sources.getByRole("region", { name: "src/", exact: true });
  await expect(folder.locator(".code-crumbs")).toContainText("src/");
  await expect(
    folder.getByRole("list", { name: "Список папки" }),
  ).toContainText("a.rs");
  await expect(
    sources.getByRole("region", { name: "src/README.md" }),
  ).toContainText("src/README.md 1");
  // «Код» of the crumbs gives the root back.
  await folder.getByRole("button", { name: "Код" }).click();
  await expect(
    sources.getByRole("region", { name: "README.md" }),
  ).toBeVisible();
});

test("Shift-click on a number picks a range: «путь:10-20» and its lines", async ({
  page,
}) => {
  const sources = await repository(page);
  await sources
    .getByRole("navigation", { name: "Файлы исходников" })
    .getByRole("button", { name: /src\// })
    .click();
  await sources
    .getByRole("list", { name: "Список папки" })
    .getByRole("button", { name: "a.rs" })
    .click();
  const sheet = sources.getByRole("region", { name: "src/a.rs" });
  await sheet.getByRole("button", { name: "Строка 10", exact: true }).click();
  await sheet
    .getByRole("button", { name: "Строка 20", exact: true })
    .click({ modifiers: ["Shift"] });
  await expect(sheet.locator(".diff-line.sel")).toHaveCount(11);
  await sheet.getByRole("button", { name: "Копировать путь" }).click();
  expect((await copied(page)).at(-1)).toBe("src/a.rs:10-20");
  await sheet.getByRole("button", { name: "Копировать", exact: true }).click();
  const range = Array.from({ length: 11 }, (_, i) => `src/a.rs ${i + 10}`);
  expect((await copied(page)).at(-1)).toBe(range.join("\n") + "\n");
});

test("«Код этого релиза»: an older release in «Код» with its chip, saved as itself; × gives the current one back", async ({
  page,
}) => {
  const sources = await repository(page);
  await sources.getByRole("tab", { name: /История/ }).click();
  await sources.locator(`[data-manifest="${commits[2].manifest}"]`).click();
  await sources.getByRole("button", { name: "Код этого релиза" }).click();
  const chip = sources.locator(".repo-filter .tag");
  await expect(chip).toContainText("Релиз №5");
  // The head tells of that release too: its number, version, hash, files.
  const meta = sources.locator(".repo-meta");
  await expect(meta).toContainText("№5");
  await expect(meta).toContainText("1.5");
  await expect(meta).toContainText(commits[2].manifest.slice(0, 8));
  await expect(meta).toContainText("1 файл");
  await expect(meta).not.toContainText("4 файла");
  // The close is a button of its own beside the chip, a target of 32.
  const off = sources.getByRole("button", {
    name: "Вернуться к текущему релизу",
  });
  expect(await off.evaluate((b) => b.closest(".tag"))).toBeNull();
  const box = (await off.boundingBox())!;
  expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(32);
  expect((await callsOf(page, "sources_tree")).at(-1)).toEqual({
    gameKey: OPEN,
    release: commits[2].manifest,
  });
  await expect(
    sources.getByRole("list", { name: "Список папки" }).locator("> li"),
  ).toHaveCount(1);
  await sources.getByRole("button", { name: "Скачать в папку…" }).click();
  await expect
    .poll(async () => (await callsOf(page, "sources_save")).at(-1))
    .toEqual({ gameKey: OPEN, release: commits[2].manifest });
  await sources
    .getByRole("button", { name: "Вернуться к текущему релизу" })
    .click();
  await expect(chip).toHaveCount(0);
  await expect(
    sources.getByRole("list", { name: "Список папки" }).locator("> li"),
  ).toHaveCount(2);
  await expect(meta).toContainText("1.7");
  await expect(meta).toContainText("4 файла");
});

test("«Код этого релиза» ends with its tab: another tab's head and «Скачать в папку…» are the current release", async ({
  page,
}) => {
  const sources = await repository(page);
  await sources.getByRole("tab", { name: /История/ }).click();
  await sources.locator(`[data-manifest="${commits[2].manifest}"]`).click();
  await sources.getByRole("button", { name: "Код этого релиза" }).click();
  // The head of the card, not the facts of a release opened below it.
  const meta = sources.locator(".repo-meta").first();
  const save = sources.getByRole("button", { name: "Скачать в папку…" });
  const current = { gameKey: OPEN, release: commits[0].manifest };
  await expect(meta).toContainText("1 файл");
  // «№N» of a file of that release opens «История»: of the current release.
  await sources.getByRole("button", { name: "Изменение №7" }).click();
  await expect(sources.locator(".repo-commit-title")).toContainText("Релиз №7");
  await expect(meta).toContainText("1.7");
  await expect(meta).toContainText("4 файла");
  await save.click();
  await expect
    .poll(async () => (await callsOf(page, "sources_save")).at(-1))
    .toEqual(current);
  // A tab as well, and «Код» again is the current release, no chip.
  await sources.getByRole("tab", { name: /История/ }).click();
  await sources.locator(`[data-manifest="${commits[2].manifest}"]`).click();
  await sources.getByRole("button", { name: "Код этого релиза" }).click();
  await expect(meta).toContainText("1 файл");
  await sources.getByRole("tab", { name: /История/ }).click();
  await expect(meta).toContainText("1.7");
  await expect(meta).toContainText("4 файла");
  await sources.getByRole("tab", { name: /Код/ }).click();
  await expect(sources.locator(".repo-filter")).toHaveCount(0);
  await expect(meta).toContainText("4 файла");
  const before = (await callsOf(page, "sources_save")).length;
  await save.click();
  await expect
    .poll(async () => (await callsOf(page, "sources_save")).length)
    .toBe(before + 1);
  expect((await callsOf(page, "sources_save")).at(-1)).toEqual(current);
});

test("«Код этого релиза»: an answer late for the release opened before stays its own", async ({
  page,
}) => {
  // №5 answers only when the test lets it, after №6 is shown.
  const sources = await repository(page, () =>
    replaceAnswers(
      page,
      (mock, data) => {
        const given = mock.handlers.sources_tree;
        const w = window as unknown as { letGo?: () => void };
        mock.handlers.sources_tree = (args) =>
          args.release === data.slow
            ? new Promise((done) => {
                w.letGo = () => done(given(args));
              })
            : args.release === data.quick
              ? data.tree
              : given(args);
      },
      {
        slow: commits[2].manifest,
        quick: commits[1].manifest,
        tree: {
          release: commits[1].manifest,
          files: [
            { path: "README.md", size: 300 },
            { path: "b.rs", size: 300 },
            { path: "c.rs", size: 300 },
          ],
          bytes: 900,
        },
      },
    ),
  );
  const open = async (i: number) => {
    await sources.getByRole("tab", { name: /История/ }).click();
    await sources.locator(`[data-manifest="${commits[i].manifest}"]`).click();
    await sources.getByRole("button", { name: "Код этого релиза" }).click();
  };
  await open(2);
  await open(1);
  const rows = sources
    .getByRole("list", { name: "Список папки" })
    .locator("> li");
  await expect(rows).toHaveCount(3);
  await page.evaluate(() =>
    (window as unknown as { letGo: () => void }).letGo(),
  );
  await expect(sources.locator(".repo-filter .tag")).toContainText("Релиз №6");
  await expect(rows).toHaveCount(3);
  await expect(sources.locator(".repo-meta")).toContainText("3 файла");
});

test("«Код этого релиза»: an error late for the release opened before covers neither another one nor the current", async ({
  page,
}) => {
  // №5 fails only when the test lets it: once after №6 is shown, once
  // after × gave the current release back.
  const sources = await repository(page, () =>
    replaceAnswers(
      page,
      (mock, data) => {
        const w = window as unknown as { letGo?: () => void };
        const given = mock.handlers.sources_tree;
        mock.handlers.sources_tree = (args) =>
          args.release === data.slow
            ? new Promise((_, fail) => {
                w.letGo = () => fail("Не удалось прочитать релиз");
              })
            : args.release === data.quick
              ? data.tree
              : given(args);
      },
      {
        slow: commits[2].manifest,
        quick: commits[1].manifest,
        tree: {
          release: commits[1].manifest,
          files: [
            { path: "README.md", size: 300 },
            { path: "b.rs", size: 300 },
            { path: "c.rs", size: 300 },
          ],
          bytes: 900,
        },
      },
    ),
  );
  const open = async (i: number) => {
    await sources.getByRole("tab", { name: /История/ }).click();
    await sources.locator(`[data-manifest="${commits[i].manifest}"]`).click();
    await sources.getByRole("button", { name: "Код этого релиза" }).click();
  };
  const letGo = () =>
    page.evaluate(() => (window as unknown as { letGo: () => void }).letGo());
  const rows = sources
    .getByRole("list", { name: "Список папки" })
    .locator("> li");
  await open(2);
  await open(1);
  await expect(rows).toHaveCount(3);
  await letGo();
  await expect(sources.locator(".repo-filter .tag")).toContainText("Релиз №6");
  await expect(sources.locator(".notice.bad")).toHaveCount(0);
  await expect(rows).toHaveCount(3);

  await open(2);
  await sources
    .getByRole("button", { name: "Вернуться к текущему релизу" })
    .click();
  await letGo();
  await expect(sources.locator(".notice.bad")).toHaveCount(0);
  await expect(rows).toHaveCount(2);
});

test("«Код этого релиза»: its error leaves with ×, the current code is back", async ({
  page,
}) => {
  const sources = await repository(page);
  // №4 has no listing in the mock: its read fails.
  await sources.getByRole("tab", { name: /История/ }).click();
  await sources.locator(`[data-manifest="${commits[3].manifest}"]`).click();
  await sources.getByRole("button", { name: "Код этого релиза" }).click();
  await expect(sources.locator(".notice.bad")).toBeVisible();
  await sources
    .getByRole("button", { name: "Вернуться к текущему релизу" })
    .click();
  await expect(sources.locator(".notice.bad")).toHaveCount(0);
  await expect(
    sources.getByRole("list", { name: "Список папки" }).locator("> li"),
  ).toHaveCount(2);
});

test("a narrow card does not list the folder under the tree again", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 900 });
  const sources = await repository(page);
  await expect(
    sources.getByRole("navigation", { name: "Файлы исходников" }),
  ).toBeVisible();
  await expect(
    sources.getByRole("list", { name: "Список папки" }),
  ).toBeHidden();
  await expect(
    sources.getByRole("region", { name: "README.md" }),
  ).toBeVisible();
});
