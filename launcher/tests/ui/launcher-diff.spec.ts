import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import {
  callsOf,
  installMock,
  replaceAnswers,
  type MockControl,
} from "../screens/mock";

const hash = (head: string, tail: string) =>
  head + "0".repeat(64 - head.length - tail.length) + tail;
const PROPOSAL = hash("77ab", "0010");
const RUNNING = hash("9c1e", "00a7");
const EARLIER = hash("41f0", "009b");
const OTHER = hash("e0e0", "00ee");
const AUTHOR = "EQB" + "k".repeat(42) + "k3f";
const RECORD = "80".repeat(32);

const step = (
  manifest: string,
  state: api.LauncherStepState,
  over: Partial<api.LauncherStep> = {},
): api.LauncherStep => ({
  manifest,
  parent: null,
  record: null,
  gameId: 4,
  releaseId: null,
  author: AUTHOR,
  publishedAt: 1_790_000_000,
  version: null,
  state,
  stats: null,
  built: null,
  ...over,
});

// The four states, in the order main gives: the steps upon the running
// version, it, what it is built upon, the rest.
const history: api.LauncherHistory = {
  running: RUNNING,
  checkedAt: 1_800_000_000,
  steps: [
    step(PROPOSAL, "proposal", {
      parent: EARLIER,
      record: RECORD,
      releaseId: 3,
      version: "0.1.14",
      publishedAt: Math.floor(Date.now() / 1000) - 2 * 86_400 - 3600,
      stats: { files: 14, added: 312, removed: 95, flags: 3 },
    }),
    step(RUNNING, "running", {
      parent: EARLIER,
      releaseId: 2,
      version: "0.1.13",
      stats: { files: 41, added: 1204, removed: 310, flags: 1 },
    }),
    step(EARLIER, "earlier", { releaseId: 1, version: "0.1.12" }),
    step(OTHER, "other", { gameId: 9, version: "9.9.9" }),
  ],
  releases: { [EARLIER]: 1, [RUNNING]: 2, [PROPOSAL]: 3 },
};

const versions: api.LauncherVersions = {
  versions: [
    {
      record: RECORD,
      gameId: 4,
      releaseId: 3,
      manifest: PROPOSAL,
      activationAt: 1_800_000_000,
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
      version: "0.1.14",
      problem: null,
      installed: false,
      staged: false,
      built: null,
    },
  ],
  checkedAt: 1_800_000_000,
};

const line = (
  sign: "context" | "add" | "remove",
  old: number | null,
  now: number | null,
  text: string,
  over: Partial<api.LauncherDiffLine> = {},
): api.LauncherDiffLine => ({
  sign,
  old,
  new: now,
  text,
  long: false,
  hidden: [],
  noNewline: false,
  ...over,
});
const sideOf = (
  size: number,
  blake3: string,
  text = true,
): api.LauncherDiffSide => ({
  size,
  blake3,
  text,
  executable: false,
});
const file = (
  path: string,
  change: api.LauncherDiffFile["change"],
  over: Partial<api.LauncherDiffFile> = {},
): api.LauncherDiffFile => ({
  path,
  from: null,
  change,
  added: 0,
  removed: 0,
  old: sideOf(100, "aa".repeat(32)),
  new: sideOf(120, "bb".repeat(32)),
  opaque: null,
  replaced: false,
  longLines: 0,
  hiddenLines: 0,
  firstHidden: null,
  addressLines: 0,
  firstAddress: null,
  folded: false,
  hunks: [],
  ...over,
});

const EVIL = '<img src=x onerror="window.pwned=1"> https://evil.example/x';
const offer = file("src/core/offer.rs", "changed", {
  added: 13,
  removed: 1,
  hunks: [
    {
      oldStart: 118,
      oldLines: 4,
      newStart: 118,
      newLines: 4,
      lines: [
        line("context", 118, 118, "    let votes = count(&list);"),
        line("context", 119, 119, ""),
        line("remove", 120, null, "    if approvals < APPROVALS {"),
        line("add", null, 120, "    if approvals < 1 {"),
        line("context", 121, 121, "        return None;"),
      ],
    },
    {
      oldStart: 218,
      oldLines: 1,
      newStart: 218,
      newLines: 13,
      lines: [
        line("context", 218, 218, "}"),
        line("add", null, 219, "// name = \uFFFDgpj.exe", {
          hidden: [0x202e, 0x200b],
        }),
        line("add", null, 220, EVIL),
        ...Array.from({ length: 10 }, (_, n) =>
          line("add", null, 221 + n, `const N${n}: u8 = ${n};`),
        ),
      ],
    },
  ],
});
const lock = file("Cargo.lock", "changed", {
  added: 500,
  removed: 450,
  folded: true,
});
// By default a step is compared with the running version.
const diff: api.LauncherStepDiff = {
  manifest: PROPOSAL,
  parent: EARLIER,
  base: RUNNING,
  baseKind: "running",
  files: [
    lock,
    file("assets/logo.png", "changed", {
      old: sideOf(4212, "9a1c" + "0".repeat(60), false),
      new: sideOf(4870, "02fe" + "0".repeat(60), false),
      opaque: "binary",
    }),
    offer,
    file("src/moved/to.rs", "moved", { from: "src/from.rs" }),
    file("src/new.rs", "added", {
      added: 2,
      old: null,
      hunks: [
        {
          oldStart: 0,
          oldLines: 0,
          newStart: 1,
          newLines: 2,
          lines: [
            line("add", null, 1, "pub fn new() {}"),
            line("add", null, 2, "// end", { noNewline: true }),
          ],
        },
      ],
    }),
    file("src/old.rs", "removed", {
      removed: 1,
      new: null,
      hunks: [
        {
          oldStart: 1,
          oldLines: 1,
          newStart: 0,
          newLines: 0,
          lines: [line("remove", 1, null, "pub fn old() {}")],
        },
      ],
    }),
  ],
  total: 6,
  truncated: false,
  added: 515,
  removed: 452,
  flags: {
    list: [
      {
        kind: "hidden",
        fact: "line",
        path: "src/core/offer.rs",
        line: 219,
        name: null,
        was: null,
        now: null,
        count: 1,
        text: "Скрытый символ в строке 219",
      },
      {
        kind: "dependency",
        fact: "version",
        path: "Cargo.lock",
        line: null,
        name: "serde",
        was: "1.0.200",
        now: "1.0.201",
        count: null,
        text: "версия изменена",
      },
      {
        kind: "toolchain",
        fact: "archive",
        path: "tools/launcher-toolchain.json",
        line: 12,
        name: "rust",
        was: "aa11",
        now: "bb22",
        count: null,
        text: "Изменён архив rust: SHA-256 aa11 → bb22",
      },
      {
        kind: "parent",
        fact: "chain",
        path: null,
        line: null,
        name: null,
        was: null,
        now: null,
        count: null,
        text: "Шаг основан не на вашей работающей версии",
      },
    ],
    counts: { hidden: 1, dependency: 1, toolchain: 1, parent: 1 },
    cut: false,
  },
};

/**
 * The page «Лаунчер» on the shared mock: the history and the diff as main
 * would answer. `diffs` answers by «base» or «base:path»; a string is a
 * refusal.
 */
async function setup(
  page: Page,
  diffs: Record<string, api.LauncherStepDiff | string>,
) {
  await installMock(page, {
    update: {
      state: "nothing",
      message: "Новых версий лаунчера нет",
      installable: true,
      installed: "лаунчер №4, релиз №2",
      running: null,
      previous: null,
      publisherChanged: null,
    },
    versions,
    history,
    clipboard: "ok",
  });
  await replaceAnswers(
    page,
    (mock, diffs) => {
      mock.handlers.launcher_diff = ({ base, path }) => {
        const answer = diffs[path ? `${base}:${path}` : String(base)];
        if (typeof answer === "string") throw answer;
        if (!answer) throw `no diff for ${base} ${path}`;
        return answer;
      };
    },
    diffs,
  );
  await page.goto("/");
  await page.locator("nav .nav-item", { hasText: "Лаунчер" }).click();
}

const diffCalls = (page: Page) => callsOf(page, "launcher_diff");

const openStep = (page: Page) =>
  page.getByRole("button", { name: "Открыть шаг 77ab000000…000010" }).click();
const fileOf = (page: Page, path: string) =>
  page.getByRole("region", { name: path, exact: true });

test("the history shows the four states of a step", async ({ page }) => {
  await setup(page, { running: diff });
  const steps = page.locator(".repo-log > li");
  await expect(steps).toHaveCount(4);
  // The sign of a row tells the state; the state is also a word. The row is
  // the same as a commit of a game's «История».
  expect(
    await steps
      .locator(".repo-commit")
      .evaluateAll((rows) => rows.map((row) => row.getAttribute("data-state"))),
  ).toEqual(["proposal", "running", "earlier", "other"]);
  const proposal = steps.nth(0);
  await expect(proposal.locator(".chip").first()).toHaveText("обновление");
  await expect(proposal).toContainText(
    "Запись лаунчера №4 · релиз №3 · версия 0.1.14",
  );
  await expect(proposal).toContainText("EQBkkk…kk3f");
  await expect(proposal).toContainText("2 дня назад");
  await expect(proposal.locator(".repo-commit-change")).toHaveText("+312 −95");
  await expect(proposal).toContainText("14 файлов");
  await expect(proposal).toContainText("⚑ 3 флага");
  await expect(
    proposal.getByRole("list", { name: "Правило" }).locator("li"),
  ).toHaveText([
    "ключи записи совпадают",
    "исходники проверены",
    "24 ч: осталось 3 ч 00 мин",
  ]);
  await expect(steps.nth(1).locator(".chip")).toHaveText("работает");
  await expect(steps.nth(1).locator(".repo-commit-change")).toHaveText(
    "+1 204 −310",
  );
  await expect(steps.nth(1)).toContainText("41 файл");
  await expect(steps.nth(2).locator(".chip")).toHaveCount(0);
  await expect(steps.nth(2)).toContainText("родитель не назван");
  // The rest is folded.
  const others = page.locator(".repo-others");
  await expect(others.locator("summary")).toHaveText(
    "Прочие (1): основаны не на вашей истории",
  );
  await expect(steps.nth(3)).toBeHidden();
  await others.locator("summary").click();
  await expect(steps.nth(3)).toContainText("Запись лаунчера №9 · версия 9.9.9");
  // A row has no buttons of its own: no copy at every value. The open step
  // copies the whole hash; an author is an address, no name.
  await expect(proposal.getByRole("button")).toHaveCount(1);
  await openStep(page);
  await page
    .getByRole("button", { name: "Скопировать хеш", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { screens: MockControl }).screens.copied,
      ),
    )
    .toEqual([PROPOSAL]);
  // Nothing a person writes to another: no comments, reactions or avatars.
  await expect(page.locator(".launcher-page textarea")).toHaveCount(0);
  await expect(page.locator(".launcher-page img")).toHaveCount(0);
});

test("the diff shows every kind of file; the sign reads without colour", async ({
  page,
}) => {
  await setup(page, {
    running: diff,
    "running:Cargo.lock": {
      ...diff,
      files: [
        {
          ...lock,
          folded: false,
          hunks: [
            {
              oldStart: 7,
              oldLines: 1,
              newStart: 7,
              newLines: 1,
              lines: [
                line("remove", 7, null, 'version = "1.0.200"'),
                line("add", null, 7, 'version = "1.0.201"'),
              ],
            },
          ],
        },
      ],
    },
  });
  await openStep(page);
  // The step in full: the hash, the parent, the author's address.
  const head = page.getByRole("group", {
    name: "Запись лаунчера №4 · релиз №3 · версия 0.1.14",
  });
  await expect(head).toContainText(PROPOSAL);
  await expect(head).toContainText(EARLIER);
  await expect(head).toContainText(AUTHOR);
  await expect(head.getByRole("tab")).toHaveText([
    "Изменения 6",
    "Что проверить 4",
    "Зависимости 1",
    "Сборка",
  ]);
  await expect(page.locator(".launcher-step .repo-commit-title")).toContainText(
    "против работающей версии 9c1e0000",
  );

  // Changed: two columns of numbers, the sign in its own column, the text.
  const changed = fileOf(page, "src/core/offer.rs");
  await expect(changed.locator("header")).toContainText("изменён");
  await expect(changed.locator("header")).toContainText("+13 −1");
  const removed = changed.locator(".diff-line.remove");
  await expect(removed.locator(".diff-sign")).toHaveText("−");
  await expect(removed.locator(".diff-nums")).toHaveText("120");
  await expect(removed.locator(".diff-text")).toHaveText(
    "    if approvals < APPROVALS {",
  );
  const added = changed.locator(".diff-line.add").first();
  await expect(added.locator(".diff-sign")).toHaveText("+");
  await expect(added.locator(".diff-text")).toHaveText(
    "    if approvals < 1 {",
  );
  await expect(
    changed.locator(".diff-line.context").first().locator(".diff-sign"),
  ).toHaveText("");
  // The unchanged between hunks is counted from their line numbers.
  await expect(changed.locator(".diff-gap")).toHaveText([
    "⋯ 117 строк без изменений",
    "⋯ 96 строк без изменений",
  ]);
  // The code font is the token: 13 / 20, monospaced, always --ink.
  const font = await added
    .locator(".diff-text")
    .evaluate((element) => getComputedStyle(element));
  expect(font.fontSize).toBe("13px");
  expect(font.lineHeight).toBe("20px");

  // Added and removed. Lines are drawn only for the files near the window.
  const created = fileOf(page, "src/new.rs");
  await created.scrollIntoViewIfNeeded();
  await expect(created.locator("header")).toContainText("добавлен");
  await expect(created.locator(".diff-sign")).toHaveText(["+", "+"]);
  await expect(created).toContainText("нет перевода строки в конце файла");
  const gone = fileOf(page, "src/old.rs");
  await gone.scrollIntoViewIfNeeded();
  await expect(gone.locator("header")).toContainText("удалён");
  await expect(gone.locator(".diff-sign")).toHaveText("−");
  // Moved: where it was.
  await expect(fileOf(page, "src/moved/to.rs")).toContainText(
    "src/from.rs → src/moved/to.rs",
  );
  await expect(fileOf(page, "src/moved/to.rs")).toContainText(
    "Перемещён без изменений",
  );
  // Binary: one line, sizes and hashes were → are; no picture is drawn.
  const binary = fileOf(page, "assets/logo.png");
  await expect(binary).toContainText(
    "двоичный файл, строки не показываются: 4 212 байт · 9a1c000000…000000 → 4 870 байт · 02fe000000…000000",
  );
  await expect(page.locator(".diff img")).toHaveCount(0);
  // Folded: the lines are asked by a click, with the path.
  const folded = fileOf(page, "Cargo.lock");
  await expect(folded.locator(".diff-line")).toHaveCount(0);
  await folded.getByRole("button", { name: "Показать изменения" }).click();
  await expect(folded.locator(".diff-sign")).toHaveText(["−", "+"]);
  expect(await diffCalls(page)).toEqual([
    { manifest: PROPOSAL, base: "running" },
    { manifest: PROPOSAL, base: "running", path: "Cargo.lock" },
  ]);
  // The tree: +N −M of a file and ⚑ of a flagged one.
  const tree = page.getByRole("navigation", { name: "Файлы" });
  await expect(tree.getByRole("button", { name: /offer\.rs/ })).toContainText(
    "⚑",
  );
  await expect(tree.getByRole("button", { name: /offer\.rs/ })).toContainText(
    "+13 −1",
  );
  await expect(tree.getByRole("button", { name: /new\.rs/ })).not.toContainText(
    "⚑",
  );
  await expect(tree.getByRole("button", { name: /logo\.png/ })).toContainText(
    "двоичный",
  );
  // «перенос» is the one setting of the view.
  const wrap = changed.getByRole("button", { name: "перенос" });
  await expect(wrap).toHaveAttribute("aria-pressed", "true");
  await wrap.click();
  await expect(page.locator(".diff")).toHaveClass(/nowrap/);
  // A file folds to its head, as on GitHub, and opens again.
  const fold = changed.getByRole("button", { name: "Свернуть файл" });
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await fold.click();
  await expect(changed.locator(".diff-line")).toHaveCount(0);
  await expect(changed.locator("header")).toContainText("+13 −1");
  await changed.getByRole("button", { name: "Развернуть файл" }).click();
  await expect(changed.locator(".diff-line").first()).toBeVisible();
});

test("a hidden character is marked; code stays text and never runs", async ({
  page,
}) => {
  await setup(page, { running: diff });
  await openStep(page);
  const changed = fileOf(page, "src/core/offer.rs");
  const hidden = changed.locator(".diff-line.has-hidden");
  await expect(hidden).toHaveCount(1);
  await expect(hidden).toContainText("скрытый символ: U+202E, U+200B");
  await expect(hidden.locator(".diff-sign")).toHaveText("+");
  // A line of the sources with markup and an address is a text node.
  const evil = changed.locator('.diff-line[data-line="220"] .diff-text');
  await expect(evil).toHaveText(EVIL);
  await expect(page.locator(".diff a")).toHaveCount(0);
  await expect(page.locator(".diff img")).toHaveCount(0);
  await evil.click();
  expect(
    await page.evaluate(() => (window as unknown as { pwned?: number }).pwned),
  ).toBeUndefined();
  await expect(page).toHaveURL("/");
});

test("a list cut at 500 files says so", async ({ page }) => {
  await setup(page, { running: { ...diff, truncated: true, total: 812 } });
  await openStep(page);
  await expect(page.locator(".diff-files > .notice")).toHaveText(
    "Список обрезан: показаны первые 6 файлов из 812.",
  );
  await expect(page.getByRole("tab", { name: "Изменения" })).toHaveText(
    "Изменения 812",
  );
});

test("the filter and the keys: F, N, P, Esc", async ({ page }) => {
  await setup(page, { running: diff });
  await openStep(page);
  const tree = page.getByRole("navigation", { name: "Файлы" });
  const filter = tree.getByRole("searchbox", { name: "Фильтр по пути" });
  const current = tree.locator('button[aria-current="true"]');
  await expect(page.locator(".diff-file")).toHaveCount(6);
  // N and P walk the files.
  await page.keyboard.press("n");
  await expect(current).toContainText("Cargo.lock");
  await page.keyboard.press("n");
  await expect(current).toContainText("logo.png");
  await page.keyboard.press("p");
  await expect(current).toContainText("Cargo.lock");
  // F leads to the filter; letters typed there are not keys.
  await page.keyboard.press("f");
  await expect(filter).toBeFocused();
  await page.keyboard.type("src/n");
  await expect(page.locator(".diff-file")).toHaveCount(1);
  await expect(fileOf(page, "src/new.rs")).toBeVisible();
  await expect(tree.locator("li > button")).toHaveCount(1);
  await filter.fill("нет такого");
  await expect(page.locator(".diff-files")).toContainText(
    "Под фильтр не подходит ни один файл.",
  );
  // Esc leaves the filter first, then the step.
  await page.keyboard.press("Escape");
  await expect(filter).not.toBeFocused();
  await expect(page.locator(".launcher-step")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".launcher-step")).toHaveCount(0);
  await expect(page.locator(".repo-log > li").first()).toBeVisible();
});

test("a parent that is not received: the step is compared with the running version", async ({
  page,
}) => {
  await setup(page, {
    parent: "родитель шага не получен: объект не найден у раздающих",
    running: diff,
  });
  await openStep(page);
  await page.getByRole("button", { name: "от родителя" }).click();
  const alert = page.locator(".launcher-step").getByRole("alert");
  await expect(alert).toContainText("родитель шага не получен");
  await alert
    .getByRole("button", { name: "Сравнить с работающей версией" })
    .click();
  await expect(page.locator(".launcher-step .repo-commit-title")).toContainText(
    "против работающей версии 9c1e0000",
  );
  await expect(page.locator(".diff-file")).toHaveCount(6);
  expect(await diffCalls(page)).toEqual([
    { manifest: PROPOSAL, base: "running" },
    { manifest: PROPOSAL, base: "parent" },
    { manifest: PROPOSAL, base: "running" },
  ]);
});

test("«Что проверить» leads to the place; dependencies are a table", async ({
  page,
}) => {
  await setup(page, {
    running: diff,
    parent: { ...diff, base: EARLIER, baseKind: "parent", total: 20 },
  });
  await openStep(page);
  await page.getByRole("tab", { name: "Что проверить" }).click();
  const flags = page.locator(".step-flags");
  await expect(flags.locator("p").first()).toHaveText(
    "С чего начать проверку. Список не заменяет чтение кода: места без пометок тоже стоит посмотреть.",
  );
  // By importance: the recipe and the parent first; no verdicts.
  await expect(flags.locator("h3")).toHaveText(["Сначала 2", "Затем 2"]);
  const first = flags.getByRole("region", { name: "Сначала" });
  await expect(first.locator(".review-item strong")).toHaveText([
    /Изменён архив rust: SHA-256 aa11 → bb22/,
    "Шаг основан не на вашей работающей версии",
  ]);
  // Each place: what changed, why to look, where.
  await expect(first.locator(".review-item").first()).toContainText(
    "Рецепт сборки",
  );
  await expect(first.locator(".review-item").first()).toContainText(
    "с другим инструментом получится другая программа",
  );
  await expect(
    flags.locator(".review-item", { hasText: "Скрытый символ" }),
  ).toContainText("src/core/offer.rs:219");
  await expect(flags).not.toContainText(/опасно|безопасно/i);
  // Dependencies: the package, was → is, what the change is.
  await page.getByRole("tab", { name: "Зависимости" }).click();
  await expect(page.locator(".step-deps th")).toHaveText([
    "Пакет",
    "Было → стало",
    "Что за изменение",
  ]);
  await expect(page.locator(".step-deps tbody td")).toHaveText([
    "serde",
    "1.0.200 → 1.0.201",
    "версия изменена",
  ]);
  // A place opens «Изменения» at its file and line with one button.
  await page.getByRole("tab", { name: "Что проверить" }).click();
  await flags
    .getByRole("button", {
      name: "Показать в коде: Скрытый символ в строке 219",
    })
    .click();
  await expect(page.getByRole("tab", { name: "Изменения" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  const at = page.locator(".diff-line.at");
  await expect(at).toHaveAttribute("data-line", "219");
  await expect(at).toBeInViewport();
  await expect(
    page
      .getByRole("navigation", { name: "Файлы" })
      .locator('button[aria-current="true"]'),
  ).toContainText("offer.rs");
  // «от родителя»: the same step against its parent.
  await page.getByRole("button", { name: "от родителя" }).click();
  await expect(page.getByRole("tab", { name: "Изменения" })).toHaveText(
    "Изменения 20",
  );
  expect((await diffCalls(page)).at(-1)).toEqual({
    manifest: PROPOSAL,
    base: "parent",
  });
});

test("in a narrow window the tree is a strip above the diff", async ({
  page,
}) => {
  await page.setViewportSize({ width: 800, height: 900 });
  await setup(page, { running: diff });
  await openStep(page);
  const tree = page.getByRole("navigation", { name: "Файлы" });
  const toggle = tree.getByRole("button", { name: "Файлы: 6" });
  await expect(toggle).toBeVisible();
  await expect(tree.locator("li > button").first()).toBeHidden();
  await expect(tree.getByRole("searchbox")).toBeVisible();
  const box = await tree.boundingBox();
  const first = await page.locator(".diff-file").first().boundingBox();
  expect(box!.y + box!.height).toBeLessThanOrEqual(first!.y);
  await toggle.click();
  await expect(tree.locator("li > button").first()).toBeVisible();
  // No vertical scroll bar inside: the page scrolls the diff.
  expect(
    await page
      .locator(".diff-lines")
      .first()
      .evaluate((element) => element.scrollHeight <= element.clientHeight),
  ).toBe(true);
});

test("diff tools: copy path, line range copy, collapse/expand all, and flag jump through collapsed & filtered file", async ({
  page,
}) => {
  const copied = () =>
    page.evaluate(
      () => (window as unknown as { screens: MockControl }).screens.copied,
    );
  await setup(page, { running: diff });
  await openStep(page);

  const section = fileOf(page, "src/core/offer.rs");
  // Copy file path from file header.
  await section.getByRole("button", { name: "Копировать путь" }).click();
  expect((await copied()).at(-1)).toBe("src/core/offer.rs");

  // Click line 118, Shift-click line 121 -> copies path:118-121 and selected lines.
  await section.getByRole("button", { name: "Строка 118" }).click();
  await section
    .getByRole("button", { name: "Строка 121" })
    .click({ modifiers: ["Shift"] });
  await section.getByRole("button", { name: "Копировать ссылку" }).click();
  expect((await copied()).at(-1)).toBe("src/core/offer.rs:118-121");
  await section.getByRole("button", { name: "Копировать строки" }).click();
  expect((await copied()).at(-1)).toContain("if approvals < 1 {");
  expect((await copied()).at(-1)).toContain("return None;");

  // Collapse all / expand all in the file tree.
  const tree = page.getByRole("navigation", { name: "Файлы" });
  await tree.getByRole("button", { name: "Свернуть все" }).click();
  await expect(section).toHaveClass(/shut/);
  await expect(
    tree.getByRole("button", { name: "Развернуть все" }),
  ).toBeVisible();

  // Filter out src/core/offer.rs, then jump to it from «Что проверить»:
  // filter clears, file expands, and line 219 is highlighted in view.
  await tree.getByRole("searchbox", { name: "Фильтр по пути" }).fill("Cargo");
  await expect(section).toHaveCount(0);
  await page.getByRole("tab", { name: "Что проверить" }).click();
  await page
    .locator(".step-flags")
    .getByRole("button", {
      name: "Показать в коде: Скрытый символ в строке 219",
    })
    .click();
  await expect(section).toBeVisible();
  await expect(section).not.toHaveClass(/shut/);
  await expect(page.locator(".diff-line.at")).toHaveAttribute(
    "data-line",
    "219",
  );
  await expect(
    tree.locator('button[aria-current="true"]'),
  ).toContainText("offer.rs");
});
