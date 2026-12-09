import { defineConfig } from "@playwright/test";
import { testServer } from "./tests/server";

const server = testServer();

export default defineConfig({
  testDir: "./tests/ui",
  outputDir: "test-results",
  fullyParallel: false,
  workers: 1,
  timeout: 30_000,
  use: {
    baseURL: server.url,
    browserName: "chromium",
    channel: "msedge",
    headless: true,
    viewport: { width: 1280, height: 900 },
    locale: "ru-RU",
    // Tests use only a public fixture. Still keep credential surfaces out of traces.
    trace: "off",
    screenshot: "off",
  },
  webServer: server.webServer,
});
