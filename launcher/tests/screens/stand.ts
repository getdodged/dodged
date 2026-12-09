import { expect, test, type Locator, type Page } from "@playwright/test";
import { mkdirSync, rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { installMock, unknownCommands, type Scenario } from "./mock";

/**
 * The screenshot stand: every screen and state of the launcher as a PNG.
 *
 *   npm run screens                       all shots → test-results/screens/
 *   SCREENS_OUT=<folder> npm run screens  another folder
 *   npm run screens -- -g 07-settings     one screen (a test is named as its PNG)
 *   SCREENS_URL=<address> npm run screens another running copy of the interface
 *                                         (an older tree served by its own Vite)
 *
 * A shot is one test: it starts the app on a fixture of the Tauri commands
 * (`mock.ts`), brings the screen to its state and saves `<name>.png`.
 * Names are `NN-screen-SS-state`: NN — the screen (the number of its spec
 * file), SS — the state inside it. The numbers are written by hand and never
 * computed, so a new state does not rename the old ones.
 */

/** The folder of the PNGs; relative paths start at `launcher/`. */
export const OUT = path.resolve(
  fileURLToPath(new URL("../../", import.meta.url)),
  process.env.SCREENS_OUT ?? "test-results/screens",
);

// SCREENS_WIDTH, SCREENS_HEIGHT: the same shots in another window size
// (adaptivity checks: 800×620 is the smallest window, 1366×768, 1920×1080);
// point SCREENS_OUT at a folder of its own.
export const DESKTOP = {
  width: Number(process.env.SCREENS_WIDTH ?? 1280),
  height: Number(process.env.SCREENS_HEIGHT ?? 900),
};
export const MOBILE = { width: 390, height: 844 };

export interface Shot {
  /** `NN-screen-SS-state`: the test and its PNG. */
  name: string;
  /** The backend's answers; `{ desktop: false }` — no backend at all. */
  scenario?: Scenario;
  /** Brings the started app to the state: clicks, input, waits. */
  steps?: (page: Page) => Promise<void>;
  /** A part of the page to cut out, with a margin; otherwise the whole page. */
  target?: (page: Page) => Locator;
  /** The window exactly as the player sees it (dialogs, the shell). */
  viewport?: boolean;
  /** One more PNG at 390×844: `<name>-390.png`. */
  mobile?: boolean;
  /** Another window than 1280×900. */
  size?: { width: number; height: number };
  /** The first entry: there is no shell with its side menu to wait for. */
  entry?: boolean;
  /** Windows high contrast (`forced-colors: active`). */
  forcedColors?: boolean;
  /** Keep the keyboard focus where the steps left it. */
  keepFocus?: boolean;
}

/** Registers the shots of one screen; `prefix` is its `NN-screen`. */
export function shots(prefix: string, list: Shot[]) {
  const seen = new Set<string>();
  let previous = "";
  for (const shot of list) {
    if (!new RegExp(`^${prefix}-\\d\\d-[a-z0-9-]+$`).test(shot.name))
      throw new Error(
        `${shot.name}: a shot of ${prefix} is «${prefix}-SS-state»`,
      );
    if (seen.has(shot.name) || shot.name < previous)
      throw new Error(`${shot.name}: names are unique and ascending`);
    seen.add(shot.name);
    previous = shot.name;
    register(shot, shot.name, shot.size ?? DESKTOP);
    if (shot.mobile) register(shot, `${shot.name}-390`, MOBILE);
  }
}

function register(
  shot: Shot,
  file: string,
  size: { width: number; height: number },
) {
  test(file, async ({ page }) => {
    const out = path.join(OUT, `${file}.png`);
    // A failed shot leaves no PNG of an earlier run behind.
    rmSync(out, { force: true });
    mkdirSync(OUT, { recursive: true });
    await page.setViewportSize(size);
    if (shot.forcedColors) await page.emulateMedia({ forcedColors: "active" });
    await installMock(page, shot.scenario);
    await page.goto("/");
    // The side menu exists only in the shell, whatever the window width.
    if (!shot.entry) await expect(page.locator("nav")).toBeAttached();
    await shot.steps?.(page);
    await settle(page, shot);
    if (shot.viewport) {
      await page.screenshot({ path: out, animations: "disabled" });
    } else {
      await fit(page, size);
      const clip = shot.target
        ? await around(page, shot.target(page).first())
        : undefined;
      await page.screenshot({ path: out, clip, animations: "disabled" });
    }
    // A command without a fixture means the mock is behind `src/api.ts`.
    expect
      .soft(await unknownCommands(page), "commands without a fixture")
      .toEqual([]);
  });
}

/** Fonts, pictures and one more frame; the pointer and the focus rest. */
async function settle(page: Page, shot: Shot) {
  await page.mouse.move(0, 0);
  await page.evaluate(async (keepFocus) => {
    if (!keepFocus && document.activeElement instanceof HTMLElement)
      document.activeElement.blur();
    await document.fonts.ready;
    await Promise.all(
      Array.from(document.images, (image) =>
        image.complete
          ? null
          : new Promise((done) => {
              image.addEventListener("load", done, { once: true });
              image.addEventListener("error", done, { once: true });
            }),
      ),
    );
    await new Promise((done) =>
      requestAnimationFrame(() => requestAnimationFrame(done)),
    );
  }, Boolean(shot.keepFocus));
}

/**
 * Grows the window to the height of the page, so one PNG holds the whole
 * screen with its fixed parts (sidebar, background) drawn to the bottom.
 * Works for a page that scrolls as a document and for one that scrolls
 * inside a container.
 */
async function fit(page: Page, size: { width: number; height: number }) {
  for (let pass = 0; pass < 3; pass += 1) {
    const height = await page.evaluate(() => {
      let inner = 0;
      for (const element of document.querySelectorAll<HTMLElement>("body *")) {
        // A scroller that fills the window is the page; smaller ones are lists.
        if (element.clientHeight < innerHeight * 0.6) continue;
        if (!/auto|scroll/.test(getComputedStyle(element).overflowY)) continue;
        inner = Math.max(inner, element.scrollHeight - element.clientHeight);
      }
      return (
        Math.max(document.documentElement.scrollHeight, innerHeight) + inner
      );
    });
    const wanted = Math.min(Math.max(height, size.height), 15000);
    if (wanted === page.viewportSize()?.height) break;
    await page.setViewportSize({ width: size.width, height: wanted });
    await page.evaluate(
      () =>
        new Promise((done) =>
          requestAnimationFrame(() => requestAnimationFrame(done)),
        ),
    );
  }
  await page.evaluate(() => {
    window.scrollTo(0, 0);
    document.getElementById("root")?.scrollTo(0, 0);
  });
}

/** The rectangle of `target` with a margin: its neighbours stay in sight. */
async function around(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  const box = await target.boundingBox();
  if (!box) throw new Error("the target of the shot has no box");
  const view = page.viewportSize()!;
  const margin = 28;
  const x = Math.max(0, Math.floor(box.x - margin));
  const y = Math.max(0, Math.floor(box.y - margin));
  return {
    x,
    y,
    width: Math.min(view.width, Math.ceil(box.x + box.width + margin)) - x,
    height: Math.min(view.height, Math.ceil(box.y + box.height + margin)) - y,
  };
}

// --- Steps shared by the screens -------------------------------------------
// They use only what the scenarios of `tests/ui` already rely on: roles,
// accessible names and the texts of the buttons.

/** A page of the side menu by its label. */
export async function nav(page: Page, name: string) {
  await page
    .getByRole("navigation")
    .getByRole("button", { name, exact: true })
    .click();
}

/** «Публикация»: not in the dock — «Опубликовать игру» of «Главная». */
export async function openPublish(page: Page) {
  await nav(page, "Главная");
  await page
    .getByRole("button", { name: "Опубликовать игру", exact: true })
    .click();
}

/** The page of a game from its tile. */
export async function openGame(page: Page, title: string) {
  await page
    .getByRole("button", { name: `Подробнее: ${title}`, exact: true })
    .first()
    .click();
  await expect(
    page.getByRole("heading", { name: title, exact: true, level: 1 }),
  ).toBeVisible();
}

/** A card: the innermost `<section>` with this heading. */
export function card(page: Page, heading: string | RegExp) {
  return page
    .locator("section", {
      has: page.getByRole("heading", { name: heading, exact: true }),
    })
    .last();
}

/** A labelled region (`<section aria-label>`). */
export function region(page: Page, name: string | RegExp) {
  return page.getByRole("region", { name });
}

/** Opens a `<details>` by the text of its summary. */
export async function expand(scope: Page | Locator, summary: string | RegExp) {
  await scope.locator("summary", { hasText: summary }).click();
}
