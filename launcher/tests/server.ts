// One rule for both Playwright configs: every run has its own Vite server
// that does not watch files, so another agent's edit never reloads a page in
// the middle of a test, and parallel runs do not share or stop a server. The
// preview on 1420 is left alone. The port is chosen once per run and handed
// to the workers through the environment (they load the config again).
export function testServer() {
  const port = (process.env.DODGED_TEST_PORT ??= String(
    20000 + Math.floor(Math.random() * 20000),
  ));
  const url = `http://127.0.0.1:${port}`;
  return {
    url,
    webServer: {
      command: `npx vite --port ${port} --strictPort`,
      url,
      reuseExistingServer: false,
      env: { DODGED_FROZEN_SERVER: "1" },
    },
  };
}
