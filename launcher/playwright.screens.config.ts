import { defineConfig } from "@playwright/test";
import { testServer } from "./tests/server";

// The screenshot stand (`npm run screens`): every screen and state of the
// launcher as a PNG in SCREENS_OUT (default `test-results/screens/`).
// It is not a part of `npm run test:ui`; see `tests/screens/stand.ts`.

// SCREENS_URL: a copy of the interface that already runs somewhere else.
const url = process.env.SCREENS_URL;
const server = testServer();

export default defineConfig({
  testDir: "./tests/screens",
  // Only the run's own leftovers; the PNGs go to SCREENS_OUT.
  outputDir: "test-results/.screens-run",
  fullyParallel: true,
  workers: Number(process.env.SCREENS_WORKERS ?? 4),
  timeout: 45_000,
  reporter: [["list"]],
  use: {
    baseURL: url ?? server.url,
    browserName: "chromium",
    channel: "msedge",
    headless: true,
    viewport: { width: 1280, height: 900 },
    deviceScaleFactor: 1,
    // Dates and numbers of the fixtures read the same on every machine.
    locale: "ru-RU",
    timezoneId: "Europe/Moscow",
    // Fixtures only; still keep credential surfaces out of traces.
    trace: "off",
    screenshot: "off",
    video: "off",
  },
  webServer: url ? undefined : server.webServer,
});
