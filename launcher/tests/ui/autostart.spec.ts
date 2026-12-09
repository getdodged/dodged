import { expect, test } from "@playwright/test";
import { callsOf, installMock } from "../screens/mock";

// «Запускать при входе в Windows» and «Лицензии» of the settings
// (`src/SettingsPage.tsx`; the entry itself is `src-tauri/src/autostart.rs`).

const settings = async (page: import("@playwright/test").Page) => {
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Настройки", exact: true })
    .click();
};

test("the start with Windows is one switch that shows the entry and sends the choice", async ({
  page,
}) => {
  await installMock(page, { autostart: true });
  await page.goto("/");
  await settings(page);

  const toggle = page.getByRole("switch", {
    name: "Запускать при входе в Windows",
  });
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await expect(toggle).toBeEnabled();

  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  expect(await callsOf(page, "set_autostart")).toEqual([{ enabled: false }]);

  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  expect(await callsOf(page, "set_autostart")).toEqual([
    { enabled: false },
    { enabled: true },
  ]);
});

test("a refusal of main shows under the switch and leaves it as it was", async ({
  page,
}) => {
  await installMock(page, {
    autostart: false,
    fail: { set_autostart: "Папка состояния недоступна" },
  });
  await page.goto("/");
  await settings(page);

  const toggle = page.getByRole("switch", {
    name: "Запускать при входе в Windows",
  });
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  await toggle.click();
  await expect(page.getByRole("alert")).toContainText(
    "Папка состояния недоступна",
  );
  await expect(toggle).toHaveAttribute("aria-checked", "false");
});

test("«Лицензии» asks main to open the folder of the licenses", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  await settings(page);
  await page
    .locator(".row", { has: page.getByText("Лицензии", { exact: true }) })
    .getByRole("button", { name: "Открыть" })
    .click();
  expect(await callsOf(page, "app_open_folder")).toEqual([
    { kind: "licenses" },
  ]);
});

test("«Обновлять лаунчер автоматически» is on by default and sends the choice", async ({
  page,
}) => {
  await installMock(page);
  await page.goto("/");
  await settings(page);

  const toggle = page.getByRole("switch", {
    name: "Обновлять лаунчер автоматически",
  });
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  expect(await callsOf(page, "set_launcher_auto_update")).toEqual([
    { enabled: false },
  ]);
});
