import { test, expect, type Page } from "@playwright/test";
import type * as api from "../../src/api";
import { card, launcherDiff } from "../screens/fixtures";
import { installMock } from "../screens/mock";

// «Код» and the diff: the path over a file is crumbs, the code is lightly
// highlighted (highlight.tsx) — and stays text.
const OPEN = "0e".repeat(32);
const RELEASE = "e2".repeat(32);
const EVIL = '<img src=x onerror="window.pwned=1">';
// A string with an escaped quote and markup in it: one token, as text.
const STR = '<b>x</b> \\"q\\"';

const sourceFile = (path: string, text: string, size?: number) => ({
  path,
  size: size ?? text.length,
  blake3: "ab".repeat(32),
  lines: text.split("\n").map((line, n): api.LauncherDiffLine => ({
    sign: "context",
    old: null,
    new: n + 1,
    text: line,
    long: false,
    hidden: [],
    noNewline: false,
  })),
  opaque: null,
});

const files: Record<string, api.SourceText> = {
  "README.md": sourceFile("README.md", "# Игра\n\nТекст."),
  "src/game/Player.cs": sourceFile(
    "src/game/Player.cs",
    `public class Player {\n  // ${EVIL}\n  string name = "${STR}";\n  int hp = 100; /* a\n  b */\n}`,
  ),
  "src/main.rs": sourceFile(
    "src/main.rs",
    "fn main<'a>(x: &'a str) {\n    let c = 'x';\n}",
  ),
  "src/big.rs": sourceFile("src/big.rs", "fn huge() {}", 300 * 1024),
  "notes.xyz": sourceFile("notes.xyz", "fn not_code() {}"),
};
const tree: api.SourceTree = {
  release: RELEASE,
  files: Object.values(files).map(({ path, size }) => ({ path, size })),
  bytes: 0,
};

async function setup(page: Page) {
  const diff: api.LauncherStepDiff = {
    ...launcherDiff,
    manifest: RELEASE,
    parent: null,
  };
  await installMock(page, {
    sources: {
      tree,
      files,
      saved: null,
      commits: [
        {
          manifest: RELEASE,
          parent: null,
          version: "1.0",
          files: 5,
          otherRecord: false,
          releaseId: null,
          activationAt: null,
          stats: null,
        },
      ],
      diffs: { [RELEASE]: diff },
    },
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
  return page.getByRole("region", { name: "Исходники" });
}

test("«Код»: the path is crumbs; a folder crumb opens and marks it in the tree", async ({
  page,
}) => {
  const sources = await setup(page);
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  await nav.getByRole("button", { name: /^▸?\s*src\// }).click();
  await nav.getByRole("button", { name: /game\// }).click();
  await nav.getByRole("button", { name: /Player\.cs/ }).click();
  const code = sources.getByRole("region", { name: "src/game/Player.cs" });
  const crumbs = code.getByRole("navigation", { name: "Путь к файлу" });
  await expect(crumbs.getByRole("listitem")).toHaveText([
    "Код",
    "src",
    "game",
    "Player.cs",
  ]);
  await expect(crumbs.locator('[aria-current="page"]')).toHaveText("Player.cs");
  await expect(crumbs.getByRole("button")).toHaveCount(3);
  // Close the tree, then a crumb opens it down to its folder and marks it.
  await nav.getByRole("button", { name: /^▾?\s*src\// }).click();
  await expect(nav.getByRole("button", { name: /game\// })).toHaveCount(0);
  await crumbs.getByRole("button", { name: "game" }).click();
  const folder = nav.getByRole("button", { name: /game\// });
  await expect(folder).toHaveAttribute("aria-current", "location");
  await expect(folder).toBeFocused();
  await expect(
    nav.getByRole("button", { name: /^▾?\s*src\// }),
  ).toHaveAttribute("aria-expanded", "true");
  // The folder is shown with its own crumbs; «Код» — the root: the first
  // row of the tree.
  const shown = sources.getByRole("region", { name: "src/game/", exact: true });
  await shown
    .getByRole("navigation", { name: "Путь к файлу" })
    .getByRole("button", { name: "Код" })
    .click();
  await expect(nav.locator("button").first()).toBeFocused();
  await expect(nav.locator('[aria-current="location"]')).toHaveCount(0);
});

test("«Код»: keywords, strings, numbers and comments are coloured; the text stays text", async ({
  page,
}) => {
  const sources = await setup(page);
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  const readme = sources.getByRole("region", { name: "README.md" });
  await expect(readme.locator(".diff-text .tok-kw").first()).toHaveText(
    "# Игра",
  );
  await nav.getByRole("button", { name: /^▸?\s*src\// }).click();
  await nav.getByRole("button", { name: /game\// }).click();
  await nav.getByRole("button", { name: /Player\.cs/ }).click();
  const cs = sources.getByRole("region", { name: "src/game/Player.cs" });
  const line = (n: number) => cs.locator(`.diff-line[data-line="${n}"]`);
  await expect(line(1).locator(".tok-kw")).toHaveText(["public", "class"]);
  await expect(line(2).locator(".tok-com")).toHaveText(`// ${EVIL}`);
  await expect(line(3).locator(".tok-str")).toHaveText(`"${STR}"`);
  await expect(line(4).locator(".tok-num")).toHaveText("100");
  // A comment over two lines is carried to the next one.
  await expect(line(5).locator(".tok-com")).toHaveText("  b */");
  await expect(line(3).locator(".diff-text")).toHaveText(
    `  string name = "${STR}";`,
  );
  await expect(sources.locator("img, a")).toHaveCount(0);
  expect(
    await page.evaluate(() => (window as unknown as { pwned?: number }).pwned),
  ).toBeUndefined();
  // The colour is a token of the design system, not the text's own.
  const colours = await line(1)
    .locator(".tok-kw")
    .first()
    .evaluate((element) => ({
      kw: getComputedStyle(element).color,
      text: getComputedStyle(element.parentElement!).color,
    }));
  expect(colours.kw).not.toBe(colours.text);

  // Rust: a lifetime is not a string, a char is.
  await nav.getByRole("button", { name: /main\.rs/ }).click();
  const rs = sources.getByRole("region", { name: "src/main.rs" });
  await expect(rs.locator('.diff-line[data-line="1"] .tok-kw')).toHaveText([
    "fn",
    "str",
  ]);
  await expect(rs.locator('.diff-line[data-line="1"] .tok-str')).toHaveCount(0);
  await expect(rs.locator('.diff-line[data-line="2"] .tok-str')).toHaveText(
    "'x'",
  );
});

test("«Код»: a file over 200 KiB and an unknown extension are plain", async ({
  page,
}) => {
  const sources = await setup(page);
  const nav = sources.getByRole("navigation", { name: "Файлы исходников" });
  await nav.getByRole("button", { name: /^▸?\s*src\// }).click();
  await nav.getByRole("button", { name: /big\.rs/ }).click();
  const big = sources.getByRole("region", { name: "src/big.rs" });
  await expect(big.locator(".diff-text")).toHaveText("fn huge() {}");
  await expect(big.locator("[class^='tok-']")).toHaveCount(0);
  await nav.getByRole("button", { name: /notes\.xyz/ }).click();
  const other = sources.getByRole("region", { name: "notes.xyz" });
  await expect(other.locator(".diff-text")).toHaveText("fn not_code() {}");
  await expect(other.locator("[class^='tok-']")).toHaveCount(0);
});

test("the diff is highlighted in its lines; the + / − backgrounds stay", async ({
  page,
}) => {
  const sources = await setup(page);
  await sources.getByRole("tab", { name: /История/ }).click();
  await sources.locator(".repo-commit").first().click();
  const file = sources.getByRole("region", {
    name: "launcher/src-tauri/src/core/updater/offer.rs",
  });
  const added = file.locator(".diff-line.add").first();
  const removed = file.locator(".diff-line.remove").first();
  await expect(added.locator(".tok-kw").first()).toHaveText("if");
  await expect(added.locator(".tok-num")).toHaveText("1");
  await expect(removed.locator(".tok-kw").first()).toHaveText("if");
  const background = (line: typeof added) =>
    line.evaluate((element) => getComputedStyle(element).backgroundColor);
  const context = file.locator(".diff-line.context").first();
  expect(await background(added)).not.toBe(await background(context));
  expect(await background(removed)).not.toBe(await background(added));
});

test("carry: the two sides of a hunk apart, a JS template over lines, a YAML apostrophe", async ({
  page,
}) => {
  await page.goto("/?mock");
  const kinds = await page.evaluate(async () => {
    const path = "/src/highlight.tsx";
    const { highlightHunk, highlightLines, langOf } = await import(
      /* @vite-ignore */ path
    );
    type Piece = string | { props: { className: string } };
    // Each line as the classes of its pieces ("" — plain text).
    const classes = (lines: (Piece | Piece[])[]) =>
      lines.map((line) =>
        (Array.isArray(line) ? line : [line]).map((piece) =>
          typeof piece === "string" ? "" : piece.props.className,
        ),
      );
    return {
      hunk: classes(
        highlightHunk(
          [
            { sign: "remove", text: "x = 1; /* old" },
            { sign: "add", text: "x = 2;" },
            { sign: "context", text: "y = 3;" },
          ],
          langOf("a.cs"),
        ),
      ),
      js: classes(highlightLines(["s = `a", "b` + 1;"], langOf("a.ts"))),
      yaml: classes(
        highlightLines(["note: don't stop", "next: 'q'"], langOf("a.yaml")),
      ),
    };
  });
  // The removed line opens a comment; the added and common lines are not in it.
  expect(kinds.hunk[0]).toContain("tok-com");
  expect(kinds.hunk[1]).not.toContain("tok-com");
  expect(kinds.hunk[1]).toContain("tok-num");
  expect(kinds.hunk[2]).not.toContain("tok-com");
  // A template string runs over lines and closes on the next one.
  expect(kinds.js[1][0]).toBe("tok-str");
  expect(kinds.js[1]).toContain("tok-num");
  // `don't` is not a string; the next line's 'q' is.
  expect(kinds.yaml[0]).not.toContain("tok-str");
  expect(kinds.yaml[1]).toContain("tok-str");
});
