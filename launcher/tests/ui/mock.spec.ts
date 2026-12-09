import { expect, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { installMock, type MockControl } from "../screens/mock";

/** The commands main registers: the list of `src-tauri/build.rs`, as text. */
function registered() {
  const text = readFileSync(
    fileURLToPath(new URL("../../src-tauri/build.rs", import.meta.url)),
    "utf8",
  );
  const list = text.slice(text.indexOf(".commands(&["), text.indexOf("]);"));
  return [...list.matchAll(/"([a-z_]+)"/g)].map((match) => match[1]).sort();
}

test("the mock answers exactly the commands main registers", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  const mocked = await page.evaluate(() =>
    Object.keys(
      (window as unknown as { screens: MockControl }).screens.handlers,
    )
      // The window's own commands belong to the Tauri plugin, not to main.
      .filter((command) => !command.startsWith("plugin:"))
      .sort(),
  );
  expect(mocked).toEqual(registered());
});
