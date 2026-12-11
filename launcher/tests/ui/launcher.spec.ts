import { test, expect } from "@playwright/test";
import type { Page } from "@playwright/test";
import type * as api from "../../src/api";
import { card, profile } from "../screens/fixtures";
import {
  callsOf,
  installMock,
  patchMock,
  replaceAnswers,
  PUBLIC_PHRASE as publicPhrase,
  type MockControl,
  type Scenario,
} from "../screens/mock";

/** Fixture games by their GameKey (64 hex digits). */
const KEY2 = "02".repeat(32);
const KEY3 = "03".repeat(32);
const KEY5 = "05".repeat(32);
const KEY9 = "09".repeat(32);
const ADDRESS = "UQ" + "a".repeat(46);

/** The showcase of every test that names no other: two free picked games. */
const shelf: api.NetworkCatalog = {
  state: "ready",
  error: null,
  games: [
    card(KEY5, 5, "Полуночный экспресс", { curators: ["Куратор"] }),
    card(KEY2, 2, "Туманный перевал", { curators: ["Куратор"] }),
  ],
};
/** A showcase of one game: «Сигнал», record №9. */
const signal = (price: string): api.NetworkCatalog => ({
  state: "ready",
  error: null,
  games: [card(KEY9, 9, "Сигнал", { genres: ["Головоломка"], price })],
});

/** The network role runs. */
const ROLE: Partial<api.SharingStatus> = {
  backendReady: true,
  mode: "invisible",
  reachability: "open",
  peers: 3,
};

type Mocked = Window & {
  screens: MockControl;
  finishPaused?: () => void;
  serverQueries: {
    resolve: (servers: unknown[]) => void;
    reject: (error: string) => void;
  }[];
};

/**
 * The launcher on the shared mock: an account that exists or not, with a
 * confirmed backup or not; no network role and no profile unless the
 * scenario gives them.
 */
async function mockDesktop(
  page: Page,
  exists = false,
  confirmed = false,
  scenario: Scenario = {},
) {
  await installMock(page, {
    catalog: shelf,
    profile: null,
    ...scenario,
    wallet: {
      exists,
      authenticated: exists,
      backupConfirmed: confirmed,
      address: ADDRESS,
      ...scenario.wallet,
    },
    sharing: {
      backendReady: false,
      mode: "unknown",
      reachability: "unknown",
      ...scenario.sharing,
    },
  });
}

/** The names of the commands the window has called so far. */
const commands = (page: Page) =>
  page.evaluate(() =>
    (window as unknown as Mocked).screens.calls.map((call) => call.command),
  );

/** Changes the live sharing status: the next poll reads it. */
const setSharing = (page: Page, patch: Partial<api.SharingStatus>) =>
  page.evaluate((patch) => {
    Object.assign(
      (window as unknown as Mocked).screens.state.sharing as object,
      patch,
    );
  }, patch);

// Runs in the page: the next call of `command` waits for
// `window.finishPaused()` and then answers as usual.
function pauseAnswer(mock: MockControl, command: string) {
  const answer = mock.handlers[command];
  mock.handlers[command] = (args) =>
    new Promise<void>((resolve) => {
      (window as unknown as Mocked).finishPaused = resolve;
    }).then(() => {
      mock.handlers[command] = answer;
      (window as unknown as Mocked).finishPaused = undefined;
      return answer(args);
    });
}

/** Pauses a command from the start of the page. */
const pauseFromStart = (page: Page, command: string) =>
  replaceAnswers(page, pauseAnswer, command);

/** Pauses a command of the page that is already open. */
const pauseNow = (page: Page, command: string) =>
  page.evaluate(
    `(${pauseAnswer.toString()})(window.screens, ${JSON.stringify(command)})`,
  );

/** The paused command was called and waits. */
const paused = (page: Page) =>
  page.waitForFunction(
    () => typeof (window as unknown as Mocked).finishPaused === "function",
  );

const finish = (page: Page) =>
  page.evaluate(() => (window as unknown as Mocked).finishPaused!());

// Runs in the page: like Rust, the own DHT nodes and relays are trimmed,
// lowered and refused unless every entry has the expected shape.
function validateNetworkLists(mock: MockControl) {
  const checked = (
    command: string,
    field: string,
    shape: RegExp,
    refusal: (bad: string) => string,
  ) => {
    const save = mock.handlers[command];
    mock.handlers[command] = (args) => {
      const entries = (args[field] as string[]).map((entry) =>
        entry.trim().toLowerCase(),
      );
      const bad = entries.find((entry) => !shape.test(entry));
      if (bad !== undefined) throw refusal(bad);
      return save({ ...args, [field]: entries });
    };
  };
  checked(
    "set_dht_nodes",
    "nodes",
    /^([a-z0-9.-]+|\[[0-9a-f:]+\]):\d{1,5}$/,
    (bad) => `Узел DHT записывается как хост:порт или IP:порт, а не «${bad}»`,
  );
  checked(
    "set_relays",
    "relays",
    /^https:\/\/[a-z0-9.-]+(:\d{1,5})?\/?$/,
    (bad) =>
      `Relay записывается как https://хост или https://хост:порт, а не «${bad}»`,
  );
}

/** What the page copied (`clipboard: "ok"`). */
const copied = (page: Page) =>
  page.evaluate(() => (window as unknown as Mocked).screens.copied);

/** The arguments of the calls that read, start or cancel a download. */
const networkCalls = (page: Page) =>
  page.evaluate(() =>
    (window as unknown as Mocked).screens.calls
      .filter(({ command }) =>
        ["game_check_update", "game_download", "download_cancel"].includes(
          command,
        ),
      )
      .map((call) => call.args),
  );

/** What main keeps of the preferences (`remember: true`). */
const savedPreferences = (page: Page) =>
  page.evaluate(
    () =>
      JSON.parse(localStorage.getItem("mock-preferences")!) as api.Preferences,
  );

test("first entry, backup challenge, explicit balance and export hiding", async ({
  page,
}) => {
  await mockDesktop(page);
  await page.goto("/");
  await expect(
    page.getByRole("heading", {
      name: "Вход в DODGED",
      exact: true,
    }),
  ).toBeVisible();
  await expect(page.locator('input[type="password"]')).toHaveCount(0);
  await page
    .getByRole("button", {
      name: "Создать аккаунт",
      exact: true,
    })
    .last()
    .click();
  await expect(
    page.getByRole("list", { name: "Seed-фраза" }).locator("li"),
  ).toHaveCount(12);
  await page
    .getByRole("button", {
      name: "Я записал фразу · Проверить",
    })
    .click();
  await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(0);
  await page.getByLabel("Слово №2", { exact: true }).fill("wrong");
  await page.getByLabel("Слово №6", { exact: true }).fill("abandon");
  await page.getByLabel("Слово №12", { exact: true }).fill("about");
  await page
    .getByRole("button", {
      name: "Подтвердить резервную копию",
    })
    .click();
  await expect(page.getByRole("alert")).toContainText("Слова не совпадают");
  await expect(
    page.getByRole("heading", {
      name: "Проверьте сохранённую фразу",
    }),
  ).toBeVisible();
  for (const [position, word] of [
    [2, "abandon"],
    [6, "abandon"],
    [12, "about"],
  ] as const) {
    await page.getByLabel(`Слово №${position}`, { exact: true }).fill(word);
  }
  await page
    .getByRole("button", {
      name: "Подтвердить резервную копию",
    })
    .click();
  // Confirming the 3-word quiz enters the store directly without an extra stop screen.
  await page
    .getByRole("button", {
      name: "Открыть аккаунт",
    })
    .click();
  await expect(
    page.getByRole("button", {
      name: "Открыть аккаунт",
    }),
  ).toContainText("UQaaaa…aaaaa");
  // No app password goes to main.
  for (const args of await callsOf(page, "wallet_create"))
    expect(args).not.toHaveProperty("password");
  // The balance is not asked for by a button: it reads itself.
  await expect(page.locator(".wallet-amount")).toContainText("1,234");
  await expect(
    page.locator(".wallet-amount").getByRole("img", { name: "GRAM" }),
  ).toBeVisible();
  await expect(page.locator(".wallet-card h2")).toContainText("Кошелёк");
  await page
    .getByRole("button", {
      name: "Экспорт seed-фразы",
    })
    .click();
  await expect(page.getByRole("list", { name: "Seed-фраза" })).toBeVisible();
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(0);
  expect(
    await page.evaluate(() => ({
      local: localStorage.length,
      session: sessionStorage.length,
    })),
  ).toEqual({ local: 0, session: 0 });
});

test("a declined native confirmation shows why the seed is hidden and allows a retry", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    fail: {
      wallet_export: "Действие отменено: оно не подтверждено в окне DODGED.",
    },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Открыть аккаунт" }).click();
  await page.getByRole("button", { name: "Экспорт seed-фразы" }).click();
  await expect(page.getByRole("alert")).toContainText(
    "Действие отменено: оно не подтверждено в окне DODGED.",
  );
  await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Экспорт seed-фразы" }),
  ).toBeEnabled();
});

test("a failed balance read keeps the previous value, marks it stale and reads again by itself", async ({
  page,
}) => {
  await mockDesktop(page, true, true);
  await page.goto("/");
  await page
    .getByRole("button", {
      name: "Открыть аккаунт",
    })
    .click();
  // No button: the balance reads itself.
  await expect(page.locator(".wallet-amount")).toContainText("1,234");
  await expect(
    page.getByRole("button", { name: "Обновить баланс" }),
  ).toHaveCount(0);
  // The caption says only when the balance was read: no source, no version.
  const caption = page.locator(".wallet-balance-caption");
  await expect(caption).toContainText("2023");
  await expect(caption).not.toContainText("TONAPI");

  await patchMock(page, { fail: { wallet_balance: "Test storage failure" } });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-refresh")));
  await expect(page.locator(".wallet-amount")).toContainText("1,234");
  await expect(
    page.getByRole("status").filter({
      hasText: "показан прежний баланс",
    }),
  ).toBeVisible();

  // An unrelated action does not clear the stale marker.
  await page
    .getByRole("button", {
      name: "Экспорт seed-фразы",
    })
    .click();
  await expect(page.getByText(/показан прежний баланс/)).toBeVisible();
  // The next read succeeds by itself and the marker goes.
  await patchMock(page, { fail: {} });
  await page.evaluate(() => window.dispatchEvent(new Event("dodged-refresh")));
  await expect(page.getByText(/показан прежний баланс/)).toHaveCount(0);
  await expect(caption).toContainText("2023");
});

for (const command of ["wallet_create"]) {
  test(`a delayed ${command} never reveals the seed after blur and refocus`, async ({
    page,
  }) => {
    await mockDesktop(page);
    await page.goto("/");
    await expect(
      page.getByRole("heading", {
        name: "Вход в DODGED",
        exact: true,
      }),
    ).toBeVisible();
    await pauseNow(page, command);
    await page
      .getByRole("button", {
        name: "Создать аккаунт",
        exact: true,
      })
      .last()
      .click();
    await paused(page);
    await page.evaluate(() => {
      window.dispatchEvent(new Event("blur"));
      window.dispatchEvent(new Event("focus"));
      (window as unknown as Mocked).finishPaused!();
    });
    await expect(
      page.getByRole("button", {
        name: "Показать seed-фразу",
      }),
    ).toBeVisible();
    await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(0);
  });
}

for (const transition of [
  "confirm",
  "blurred",
  "hidden",
  "unmounted",
] as const) {
  test(`native seed confirmation handles ${transition} without exposing a stale phrase`, async ({
    page,
  }) => {
    await mockDesktop(page, true, true);
    await pauseFromStart(page, "wallet_export");
    await page.goto("/");
    await page.getByRole("button", { name: "Открыть аккаунт" }).click();
    await page.getByRole("button", { name: "Экспорт seed-фразы" }).click();
    await paused(page);
    await page.evaluate((transition) => {
      window.dispatchEvent(new Event("blur"));
      if (transition === "hidden") {
        Object.defineProperty(document, "visibilityState", {
          configurable: true,
          value: "hidden",
        });
        document.dispatchEvent(new Event("visibilitychange"));
        Object.defineProperty(document, "visibilityState", {
          configurable: true,
          value: "visible",
        });
        document.dispatchEvent(new Event("visibilitychange"));
      }
      if (transition !== "blurred") window.dispatchEvent(new Event("focus"));
    }, transition);
    if (transition === "unmounted") {
      await page.locator("nav .nav-item").nth(0).click();
    }
    await finish(page);
    if (transition === "confirm") {
      await expect(
        page.getByRole("list", { name: "Seed-фраза" }).locator("li"),
      ).toHaveCount(12);
      await page.evaluate(() => window.dispatchEvent(new Event("blur")));
      await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(
        0,
      );
    } else {
      if (transition === "unmounted")
        await page.getByRole("button", { name: "Открыть аккаунт" }).click();
      else
        await expect(
          page.getByRole("button", { name: "Экспорт seed-фразы" }),
        ).toBeEnabled();
      await page.evaluate(() => window.dispatchEvent(new Event("focus")));
      await expect(page.getByRole("list", { name: "Seed-фраза" })).toHaveCount(
        0,
      );
    }
  });
}

test("unfinished backup resumes without treating export as confirmation", async ({
  page,
}) => {
  await mockDesktop(page, true, false);
  await page.goto("/");
  await expect(page.locator('input[type="password"]')).toHaveCount(0);
  await expect(
    page.getByRole("heading", {
      name: "Сохраните 12 слов по порядку",
    }),
  ).toBeVisible();
  await expect(
    page.getByRole("heading", {
      name: "Резервная копия подтверждена",
    }),
  ).toHaveCount(0);
  await page
    .getByRole("button", {
      name: "Показать seed-фразу",
    })
    .click();
  await expect(
    page.getByRole("list", { name: "Seed-фраза" }).locator("li"),
  ).toHaveCount(12);
});

test("custom titlebar sends only the intended native window commands", async ({
  page,
}) => {
  await mockDesktop(page, true, true);
  await page.goto("/");
  await expect(page.locator(".window-drag-area")).toHaveAttribute(
    "data-tauri-drag-region",
    "true",
  );
  await page
    .getByRole("button", {
      name: "Развернуть окно",
      exact: true,
    })
    .click();
  await expect(
    page.getByRole("button", {
      name: "Восстановить окно",
      exact: true,
    }),
  ).toBeVisible();
  await page
    .getByRole("button", {
      name: "Восстановить окно",
      exact: true,
    })
    .click();
  await page
    .getByRole("button", {
      name: "Свернуть окно",
      exact: true,
    })
    .click();
  await page
    .getByRole("button", {
      name: "Закрыть в трей",
      exact: true,
    })
    .click();
  const called = await commands(page);
  expect(called).toContain("plugin:window|minimize");
  expect(called).toContain("plugin:window|close");
});

test("an existing device wallet opens without a login and reads its balance by itself", async ({
  page,
}) => {
  await mockDesktop(page, true, true);
  await page.goto("/");
  await page
    .getByRole("button", {
      name: "Открыть аккаунт",
    })
    .click();
  await expect(
    page.getByRole("heading", {
      name: "Аккаунт",
      exact: true,
    }),
  ).toBeVisible();
  await expect(page.locator('input[type="password"]')).toHaveCount(0);
  await expect(page.locator(".wallet-amount")).toContainText("1,234");
  expect(await commands(page)).toContain("wallet_balance");
});

test("an unreadable wallet is never presented as a new account", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    fail: { wallet_status: "Cannot decrypt existing wallet" },
  });
  await page.goto("/");
  await expect(
    page.getByRole("heading", {
      name: "Не удалось открыть аккаунт",
    }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", {
      name: "Создать аккаунт",
      exact: true,
    }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", {
      name: "Импортировать аккаунт",
      exact: true,
    }),
  ).toHaveCount(0);
  expect(await commands(page)).not.toContain("wallet_create");
});

test("the first entry blocks the catalog until wallet setup is complete", async ({
  page,
}) => {
  await mockDesktop(page);
  await pauseFromStart(page, "wallet_status");
  await page.goto("/");
  await expect(page.getByRole("status")).toHaveText("Открываем DODGED…");
  await expect(page.getByLabel("Поиск игр")).toHaveCount(0);
  await paused(page);
  await finish(page);
  await expect(
    page.getByRole("heading", {
      name: "Вход в DODGED",
      exact: true,
    }),
  ).toBeVisible();
  await expect(
    page
      .getByRole("button", {
        name: "Создать аккаунт",
        exact: true,
      })
      .last(),
  ).toBeVisible();
  await expect(
    page.getByRole("button", {
      name: "Импортировать аккаунт",
      exact: true,
    }),
  ).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".sidebar")).toHaveCount(0);
  for (const [width, height] of [
    [390, 844],
    [1280, 900],
  ]) {
    await page.setViewportSize({ width, height });
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= window.innerWidth,
      ),
    ).toBe(true);
    await page.screenshot({
      path: test.info().outputPath(`welcome-${width}.png`),
      fullPage: true,
    });
  }
});

test("favorites survive reload and saved removal without a game license", async ({
  page,
}) => {
  await mockDesktop(page, true, true, { remember: true });
  await page.goto("/");
  await page
    .getByRole("button", {
      name: "Добавить в избранное: Полуночный экспресс",
      exact: true,
    })
    .click();
  await expect(
    page.getByRole("button", {
      name: "Убрать из избранного: Полуночный экспресс",
      exact: true,
    }),
  ).toHaveAttribute("aria-pressed", "true");
  await page.reload();
  await page.locator("nav .nav-item").nth(1).click();
  await page.getByRole("button", { name: /^Избранные/ }).click();
  await expect(page.locator(".game-tile")).toHaveCount(1);
  await expect(page.locator(".game-tile")).toContainText("Полуночный экспресс");
  await page
    .getByRole("button", {
      name: "Убрать из избранного: Полуночный экспресс",
      exact: true,
    })
    .click();
  await page.reload();
  await expect(
    page.getByRole("button", {
      name: "Добавить в избранное: Полуночный экспресс",
      exact: true,
    }),
  ).toHaveAttribute("aria-pressed", "false");
});

test("network limits in settings survive a reload", async ({ page }) => {
  await mockDesktop(page, true, true, { remember: true });
  await page.goto("/");
  const settings = page
    .getByRole("navigation")
    .getByRole("button", { name: "Настройки", exact: true });
  await settings.click();
  const download = page.getByRole("button", {
    name: "Ограничить загрузку до",
  });
  await expect(download).toHaveText("Без ограничений");
  await download.click();
  await page.getByRole("option", { name: "5 МиБ/с", exact: true }).click();
  await expect(download).toHaveText("5 МиБ/с");
  await page.reload();
  await settings.click();
  await expect(download).toHaveText("5 МиБ/с");
  await expect(
    page.getByRole("button", { name: "Ограничить раздачу до" }),
  ).toHaveText("Без ограничений");
});

test("own DHT nodes are saved in settings and an unreachable DHT is said", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    remember: true,
    sharing: { ...ROLE, dhtUnreachable: true },
  });
  await replaceAnswers(page, validateNetworkLists, null);
  await page.goto("/");
  const notice = page.getByText(
    "Стандартные узлы DHT недоступны из вашей сети",
    {
      exact: false,
    },
  );
  // The showcase, the downloads and the sharing panel say it.
  await expect(notice).toHaveCount(1);
  await expect(notice).toContainText("Свои узлы можно добавить");
  const menu = page.getByRole("navigation");
  await menu.getByRole("button", { name: "Загрузки", exact: true }).click();
  await expect(notice).toHaveCount(1);
  await page.getByRole("button", { name: "Условия раздачи" }).click();
  const dialog = page.getByRole("dialog", { name: "Раздача" });
  await expect(
    dialog.getByText("Стандартные узлы DHT недоступны"),
  ).toBeVisible();
  await page.keyboard.press("Escape");

  const settings = menu.getByRole("button", { name: "Настройки", exact: true });
  await settings.click();
  // The own nodes are an expert field: under «Дополнительно».
  await page.getByText("Дополнительно", { exact: true }).click();
  const field = page.getByLabel("Свои узлы DHT");
  const save = page
    .locator(".row", { has: field })
    .getByRole("button", { name: "Сохранить" });
  await expect(field).toHaveValue("");
  await expect(save).toBeDisabled();
  await expect(page.locator(".row", { has: field })).toContainText(
    "Применяется сразу.",
  );
  // A refused entry is said and nothing is saved.
  await field.fill("udp://dht.example.org");
  await save.click();
  await expect(page.getByRole("alert")).toContainText(
    "Не удалось сохранить узлы DHT",
  );
  await expect(page.getByRole("alert")).toContainText("хост:порт");
  await field.fill(" dht.example.org:6881 \n\n[2001:db8::7]:6881\n");
  await save.click();
  await expect(save).toBeDisabled();
  await page.reload();
  await settings.click();
  await expect(field).toHaveValue("dht.example.org:6881\n[2001:db8::7]:6881");
  expect((await savedPreferences(page)).dhtNodes).toEqual([
    "dht.example.org:6881",
    "[2001:db8::7]:6881",
  ]);

  // The role entered the DHT: the message goes away with the next status.
  await menu.getByRole("button", { name: "Загрузки", exact: true }).click();
  await expect(notice).toHaveCount(1);
  await setSharing(page, { dhtUnreachable: false });
  await expect(notice).toHaveCount(0);
});

test("own relays are saved in settings next to the DHT nodes", async ({
  page,
}) => {
  await mockDesktop(page, true, true, { remember: true, sharing: ROLE });
  await replaceAnswers(page, validateNetworkLists, null);
  await page.goto("/");
  const menu = page.getByRole("navigation");
  const settings = menu.getByRole("button", { name: "Настройки", exact: true });
  await settings.click();
  await page.getByText("Дополнительно", { exact: true }).click();
  const field = page.getByLabel("Свои relay");
  const row = page.locator(".row", { has: field });
  const save = row.getByRole("button", { name: "Сохранить" });
  await expect(field).toHaveValue("");
  await expect(save).toBeDisabled();
  // What a relay is for and what it sees is said next to the field.
  await expect(row).toContainText("видят ваш IP");
  await expect(row).toContainText("Применяется сразу.");
  // A refused entry is said and nothing is saved.
  await field.fill("http://relay.example.org");
  await save.click();
  await expect(page.getByRole("alert")).toContainText(
    "Не удалось сохранить relay",
  );
  await expect(page.getByRole("alert")).toContainText("https://хост");
  await field.fill(" https://Relay.Example.org \n\nhttps://192.0.2.7:8443\n");
  await save.click();
  await expect(save).toBeDisabled();
  await page.reload();
  await settings.click();
  await expect(field).toHaveValue(
    "https://relay.example.org\nhttps://192.0.2.7:8443",
  );
  // The DHT nodes are another field and stay as they were.
  await expect(page.getByLabel("Свои узлы DHT")).toHaveValue("");
  expect((await savedPreferences(page)).relays).toEqual([
    "https://relay.example.org",
    "https://192.0.2.7:8443",
  ]);
});

test("a failed favorite save shows an error without marking it saved", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    fail: { set_game_favorite: "Test storage failure" },
  });
  await page.goto("/");
  const favorite = page.getByRole("button", {
    name: "Добавить в избранное: Полуночный экспресс",
    exact: true,
  });
  await favorite.click();
  await expect(page.getByRole("alert")).toContainText(
    "Не удалось сохранить избранное",
  );
  await expect(favorite).toHaveAttribute("aria-pressed", "false");
  await expect(favorite).toBeEnabled();
  // Main keeps the list as it was.
  expect(
    await page.evaluate(
      () => (window as unknown as Mocked).screens.state.preferences,
    ),
  ).toEqual({ favorites: [], sharing: false });
});

test("favorites cannot be changed before their initial load completes", async ({
  page,
}) => {
  await mockDesktop(page, true, true);
  await pauseFromStart(page, "preferences_status");
  await page.goto("/");
  const favorite = page.getByRole("button", {
    name: "Добавить в избранное: Полуночный экспресс",
    exact: true,
  });
  await expect(favorite).toBeDisabled();
  await paused(page);
  await finish(page);
  await expect(favorite).toBeEnabled();
  expect(await commands(page)).not.toContain("set_game_favorite");
});

test("a failed favorite load cannot overwrite the saved list with an empty one", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    fail: { preferences_status: "Test storage failure" },
  });
  await page.goto("/");
  await expect(page.getByRole("alert")).toContainText(
    "Не удалось открыть избранное",
  );
  await expect(
    page.getByRole("button", {
      name: "Добавить в избранное: Полуночный экспресс",
      exact: true,
    }),
  ).toBeDisabled();
  expect(await commands(page)).not.toContain("set_game_favorite");
});

test("seed-phrase screens stay closed while a game or its preparation runs", async ({
  page,
}) => {
  const alive = (value: boolean) =>
    setSharing(page, { gameProcessAlive: value });
  await mockDesktop(page, false, false, {
    sharing: { gameProcessAlive: true },
  });
  await page.goto("/");
  await expect(
    page.getByRole("heading", { name: "Закройте игру" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Импортировать аккаунт", exact: true }),
  ).toHaveCount(0);
  await alive(false);
  await page
    .getByRole("button", { name: "Импортировать аккаунт", exact: true })
    .click();
  const field = page.getByLabel("Seed-фраза · 12 английских слов");
  await field.fill(publicPhrase);
  // A game starts while the phrase is typed: the screen closes and forgets it.
  await alive(true);
  await expect(field).toHaveCount(0);
  await expect(
    page.getByRole("heading", { name: "Закройте игру" }),
  ).toBeVisible();
  // After the game closes, the form comes back without the typed phrase.
  await alive(false);
  await expect(field).toHaveValue("");
});

test("seed export of an existing account waits for the game to close", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: { gameProcessAlive: true },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Открыть аккаунт" }).click();
  await expect(
    page.getByRole("heading", { name: "Закройте игру" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Экспорт seed-фразы" }),
  ).toBeDisabled();
  await setSharing(page, { gameProcessAlive: false });
  await expect(
    page.getByRole("button", { name: "Экспорт seed-фразы" }),
  ).toBeEnabled();
  await expect(
    page.getByRole("heading", { name: "Закройте игру" }),
  ).toHaveCount(0);
});

test("import and catalog navigation stay separate", async ({ page }) => {
  await mockDesktop(page);
  await page.goto("/");
  await page
    .getByRole("button", {
      name: "Импортировать аккаунт",
      exact: true,
    })
    .click();
  expect(await commands(page)).not.toContain("wallet_paste_phrase");
  await page
    .getByRole("button", {
      name: "Вставить фразу",
      exact: true,
    })
    .click();
  await expect(page.getByLabel("Seed-фраза · 12 английских слов")).toHaveValue(
    publicPhrase,
  );
  await page
    .getByRole("button", {
      name: "Назад к выбору",
    })
    .click();
  await expect(page.getByLabel("Seed-фраза · 12 английских слов")).toHaveCount(
    0,
  );
  await page
    .getByRole("button", {
      name: "Импортировать аккаунт",
      exact: true,
    })
    .click();
  await expect(page.getByLabel("Seed-фраза · 12 английских слов")).toHaveValue(
    "",
  );
  await page
    .getByLabel("Seed-фраза · 12 английских слов")
    .evaluate((input, phrase) => {
      const data = new DataTransfer();
      data.setData("text/plain", phrase.toUpperCase().split(" ").join("\r\n"));
      input.dispatchEvent(
        new ClipboardEvent("paste", {
          clipboardData: data,
          bubbles: true,
          cancelable: true,
        }),
      );
    }, publicPhrase);
  await expect(page.getByLabel("Seed-фраза · 12 английских слов")).toHaveValue(
    publicPhrase,
  );
  await page
    .getByRole("button", {
      name: "Импортировать",
      exact: true,
    })
    .click();
  // No app password goes to main; import enters the store directly.
  for (const args of await callsOf(page, "wallet_import"))
    expect(args).not.toHaveProperty("password");
  await page.getByLabel("Поиск игр").fill("перевал");
  await expect(page.locator(".game-tile")).toHaveCount(1);
  await page
    .getByRole("button", {
      name: "Подробнее: Туманный перевал",
    })
    .click();
  await expect(
    page.getByRole("heading", {
      name: "Туманный перевал",
      exact: true,
    }),
  ).toBeVisible();
  await expect(page.locator(".game-page")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".game-page")).toHaveCount(0);
});

test("a delayed clipboard paste does not restore the phrase after losing focus", async ({
  page,
}) => {
  await mockDesktop(page);
  await page.goto("/");
  await page
    .getByRole("button", {
      name: "Импортировать аккаунт",
      exact: true,
    })
    .click();
  await pauseNow(page, "wallet_paste_phrase");
  await page
    .getByRole("button", {
      name: "Вставить фразу",
      exact: true,
    })
    .click();
  await paused(page);
  await page.evaluate(() => {
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    (window as unknown as Mocked).finishPaused!();
  });
  await expect(
    page.getByRole("button", {
      name: "Вставить фразу",
      exact: true,
    }),
  ).toBeEnabled();
  await expect(page.getByLabel("Seed-фраза · 12 английских слов")).toHaveValue(
    "",
  );
});

test("sharing keeps consent separate from a live seeder", async ({ page }) => {
  await mockDesktop(page, true, true);
  await page.goto("/");
  const toggle = page.getByRole("switch", { name: "Раздавать", exact: true });
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await expect(toggle).toContainText("Ожидание сети");
  await page
    .getByRole("button", {
      name: "Условия раздачи",
    })
    .click();
  await expect(page.getByRole("dialog", { name: "Раздача" })).toBeVisible();
  await expect(page.getByRole("dialog")).toContainText("10–15 %");
  await expect(page.getByRole("dialog")).toContainText(
    "пропорционально отданному объёму",
  );
  await expect(page.getByRole("dialog")).not.toContainText("$PLAY");
  // The DHT delay note was removed from the panel (24.11, no inner-kitchen texts).
  await expect(page.getByRole("dialog")).not.toContainText("объявления в DHT");
  await page
    .getByRole("button", {
      name: "Выключить раздачу",
    })
    .click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(toggle).toHaveAttribute("aria-checked", "false");

  // «Указать кошелёк» inside the dialog closes it and opens Settings → Оплата.
  await page.getByRole("button", { name: "Условия раздачи" }).click();
  await page
    .getByRole("dialog", { name: "Раздача" })
    .getByRole("button", { name: "Указать кошелёк" })
    .click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator("#settings-payment")).toBeVisible();
});

test("sharing toggle stays bounded and exposes role errors", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: { ...ROLE, error: "net role exited; restart scheduled" },
  });
  await page.goto("/");
  const toggle = page.getByRole("switch", { name: "Раздавать", exact: true });
  for (let index = 0; index < 10; index += 1) {
    await toggle.click();
    await expect(toggle).toHaveAttribute(
      "aria-checked",
      index % 2 === 0 ? "true" : "false",
    );
  }
  expect(await callsOf(page, "set_sharing_enabled")).toHaveLength(10);

  await page
    .getByRole("button", {
      name: "Условия раздачи",
    })
    .click();
  const dialog = page.getByRole("dialog", { name: "Раздача" });
  // Node state in words, not the raw IPC values.
  const state = (label: string) =>
    dialog.locator(".network-state .row", { hasText: label }).locator("dd");
  await expect(state("Сеть")).toHaveText("только загрузка");
  await expect(state("Доступ")).toHaveText("открыт");
  await expect(dialog).not.toContainText("invisible");
  await expect(dialog.getByRole("alert")).toContainText(
    "net role exited; restart scheduled",
  );
});

test("sharing is off by default, asks nothing and keeps the saved choice", async ({
  page,
}) => {
  // A first start: the choice was never made.
  await mockDesktop(page, true, true, {
    remember: true,
    preferences: { favorites: [] },
  });
  await page.goto("/");
  await expect(page.getByLabel("Поиск игр")).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const toggle = page.getByRole("switch", { name: "Раздавать", exact: true });
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  // The switch turns it on, and «on» survives a restart.
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  expect((await savedPreferences(page)).sharing).toBe(true);
  await page.reload();
  await expect(page.getByLabel("Поиск игр")).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  // The choice can be turned back off in the settings.
  await page.locator("nav .nav-item", { hasText: "Настройки" }).click();
  const shareSwitch = page.getByRole("switch", { name: "Раздавать игры" });
  await expect(shareSwitch).toHaveAttribute("aria-checked", "true");
  await shareSwitch.click();
  await expect(shareSwitch).toHaveAttribute("aria-checked", "false");
  expect((await savedPreferences(page)).sharing).toBe(false);
});

for (const [width, height] of [
  [390, 844],
  [800, 620],
  [1280, 900],
  [1920, 1080],
]) {
  test(`responsive views ${width}x${height}`, async ({ page }, info) => {
    await page.setViewportSize({ width, height });
    await mockDesktop(page, true, true);
    await page.goto("/");
    await expect(page.getByLabel("Поиск игр")).toBeVisible();
    for (const name of [
      "Аккаунт",
      "Главная",
      "Библиотека",
      "Загрузки",
      "Настройки",
    ]) {
      await page
        .getByRole("navigation")
        .getByRole("button", { name, exact: true })
        .click();
      await expect(page.locator("main")).toBeVisible();
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth + 1,
        ),
      ).toBe(true);
      await page.screenshot({
        path: info.outputPath(`${name}.png`),
        fullPage: true,
        animations: "disabled",
      });
    }
    await page
      .getByRole("navigation")
      .getByRole("button", {
        name: "Главная",
        exact: true,
      })
      .click();
    await page
      .getByRole("button", {
        name: "Подробнее: Полуночный экспресс",
        exact: true,
      })
      .click();
    await expect(page.locator(".game-page")).toBeVisible();
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth + 1,
      ),
    ).toBe(true);
    await page.screenshot({
      path: info.outputPath("Игра.png"),
      fullPage: true,
      animations: "disabled",
    });
    if (width >= 800) {
      const account = await page
        .getByRole("button", {
          name: "Открыть аккаунт",
        })
        .boundingBox();
      expect(account && account.y + account.height <= height).toBe(true);
      await page
        .getByRole("button", {
          name: "Условия раздачи",
        })
        .click();
      await expect(page.getByRole("dialog", { name: "Раздача" })).toBeVisible();
      const dialogBounds = await page
        .getByRole("dialog", { name: "Раздача" })
        .boundingBox();
      expect(
        dialogBounds &&
          dialogBounds.y >= 36 &&
          dialogBounds.y + dialogBounds.height <= height,
      ).toBe(true);
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth + 1,
        ),
      ).toBe(true);
      await page.screenshot({
        path: info.outputPath("Раздача.png"),
        fullPage: false,
        animations: "disabled",
      });
      await page
        .getByRole("button", {
          name: "Включить раздачу",
          exact: true,
        })
        .click();
      await expect(
        page.getByRole("switch", { name: "Раздавать" }),
      ).toHaveAttribute("aria-checked", "true");
    }
  });
}

test("completed network downloads open the linked game details", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: {
      downloads: [
        {
          requestId: 7,
          gameKey: KEY5,
          blake3: "cd".repeat(32),
          state: "completed",
          verifiedBytes: 4096,
          installing: false,
          totalBytes: 4096,
          peers: 1,
          error: null,
        },
      ],
    },
  });
  await page.goto("/");
  await page.locator("nav .nav-item").nth(2).click();
  await expect(page.locator(".network-download-row")).toHaveCount(1);
  await page
    .locator(".network-download-row")
    .getByRole("button", { name: "Подробнее" })
    .click();
  await expect(page.locator(".game-page h1")).toHaveCount(1);
});

test("a failed network role can be retried from the sharing dialog", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: {
      ...ROLE,
      requested: true,
      active: true,
      mode: "public",
      error: "net role exited; restart scheduled",
    },
  });
  await page.goto("/");
  await page.locator(".token-quote").click();
  const dialog = page.getByRole("dialog", { name: "Раздача" });
  await expect(dialog.getByRole("alert")).toBeVisible();
  await dialog.locator(".error-banner .text-button").click();
  await expect(dialog.locator(".error-banner .text-button")).toBeEnabled();
  expect(await callsOf(page, "set_sharing_enabled")).toHaveLength(1);
});

test("an installed network game is shown in the library and can be removed", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: { installedGames: [KEY5] },
  });
  await page.goto("/");
  await page.locator("nav .nav-item").nth(1).click();
  const tile = page.locator(".game-tile", {
    has: page.locator('.state-badge[aria-label="Установлена"]'),
  });
  await expect(tile).toHaveCount(1);
  await tile.locator(".tile-title").click();
  // Launch stays disabled for network games; the button itself says why,
  // once.
  const launch = page.getByRole("button", { name: "Запуск отключён" });
  await expect(launch).toBeDisabled();
  await expect(launch).toHaveAttribute(
    "title",
    "Эта версия лаунчера не запускает этот релиз.",
  );
  await page.locator(".game-uninstall").click();
  // No size guessed from the in-memory download list.
  await expect(page.getByRole("dialog")).toContainText(
    "Файлы игры будут удалены. Сохранения останутся.",
  );
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Удалить" })
    .click();
  await expect(
    page.getByRole("button", { name: "Запуск отключён" }),
  ).toHaveCount(0);
  expect(await commands(page)).toContain("game_uninstall");
});

test("a TON catalog game is listed and downloads by its GameKey", async ({
  page,
}) => {
  await mockDesktop(page, true, true, { catalog: signal("1500000000") });
  await page.goto("/");
  await expect(page.locator(".game-tile")).toHaveCount(1);
  await expect(page.getByText("Каталог TON загружается…")).toHaveCount(0);
  await page.getByRole("button", { name: "Подробнее: Сигнал" }).click();
  await expect(page.locator(".game-page")).toContainText("Сигнал");
  await expect(page.locator(".game-price")).toHaveText("1,5");
  // Paid and unlicensed: 1-click purchase buys and immediately starts the download.
  const buy = page.getByRole("button", { name: "Купить игру", exact: true });
  await expect(buy).toBeEnabled();
  await expect(buy).not.toHaveAttribute("aria-describedby");
  await buy.click();
  expect(await callsOf(page, "game_buy")).toEqual([{ gameKey: KEY9 }]);
  // Stay on the game page so the later original-folder prompt is visible.
  await expect(
    page.getByRole("heading", { name: "Сигнал", exact: true }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Загрузки", exact: true })
    .first()
    .click();
  // The queued release is shown in Downloads under its catalog title.
  const row = page.locator(".network-download-row");
  await expect(row).toHaveCount(1);
  await expect(row).toContainText("Сигнал");
  await expect(row).not.toContainText("раздающ");
  await expect(row).not.toContainText("пир");
  await row.getByRole("button", { name: "Отменить" }).click();
  await expect(row).toContainText("Ошибка");
  await expect(row.getByRole("button", { name: "Отменить" })).toHaveCount(0);
  // No hashes, sizes, peers or plans cross the WebView boundary.
  expect(await networkCalls(page)).toEqual([
    { gameKey: KEY9 },
    { requestId: 1 },
  ]);
});

test("the page of a TON game copies its address, the link dodged://", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    catalog: signal("0"),
    clipboard: "ok",
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Подробнее: Сигнал" }).click();
  await page.getByRole("button", { name: "Скопировать адрес игры" }).click();
  await expect(
    page.getByRole("status").filter({ hasText: "Скопировано" }),
  ).toHaveCount(1);
  // The link with the network, not the TON address of the record.
  expect(await copied(page)).toEqual([`dodged://-3/${KEY9}`]);
});

test("the build names no test network on its pages", async ({ page }) => {
  await mockDesktop(page, true, true, { catalog: signal("1500000000") });
  await page.goto("/");
  await expect(page.locator(".game-tile")).toHaveCount(1);
  await expect(page.locator(".page-title h1")).toHaveText("Главная");
  const test = /testnet|mainnet|тестнет|тестов\S* (сет|фраз)/i;
  const body = page.locator("body");
  await expect(body).not.toContainText(test);
  await page.getByRole("button", { name: "Подробнее: Сигнал" }).click();
  await expect(page.locator(".game-license")).toBeVisible();
  await expect(body).not.toContainText(test);
  const nav = page.getByRole("navigation");
  await nav.getByRole("button", { name: "Аккаунт", exact: true }).click();
  await expect(page.locator(".wallet-card")).toBeVisible();
  await expect(body).not.toContainText(test);
  await nav.getByRole("button", { name: "Настройки", exact: true }).click();
  await expect(page.locator("#settings-about")).toBeVisible();
  await expect(body).toContainText("DODGED ");
  await expect(body).not.toContainText(test);
});

test("catalog errors are shown briefly and can be retried", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    catalog: {
      state: "error",
      games: [],
      error: "каталог в TON: offline",
    },
  });
  await page.goto("/");
  await expect(page.locator(".catalog-status")).toContainText(
    "Каталог TON недоступен: каталог в TON: offline",
  );
  await expect(page.locator(".game-tile")).toHaveCount(0);
  // One read at the start; an error is not polled.
  const calls = () => callsOf(page, "catalog_refresh");
  await expect.poll(calls).toEqual([{}]);
  expect(await callsOf(page, "catalog_status")).toEqual([]);
  await page.locator(".catalog-status .text-button").click();
  await expect.poll(calls).toHaveLength(2);
});

test("an update the record offers is a quiet mark of the card and starts nothing", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: { installedGames: [KEY5], availableUpdates: [KEY5] },
  });
  await page.goto("/");
  await page.locator("nav .nav-item").nth(1).click();
  const tile = page.locator(".game-tile", {
    has: page.locator('.state-badge[aria-label="Есть обновление"]'),
  });
  await expect(tile).toHaveCount(1);
  await tile.locator(".tile-title").click();
  await expect(page.locator(".game-uninstall")).toBeVisible();
  // Opening the page only reads the record (the first call below); the page
  // has no button of its own that would fetch the release.
  await expect.poll(() => networkCalls(page)).toEqual([{ gameKey: KEY5 }]);
  await expect(
    page.getByRole("button", { name: "Продолжить обновление" }),
  ).toHaveCount(0);
  expect(
    (await commands(page)).filter(
      (command) => command === "game_download" || command === "game_update",
    ),
  ).toEqual([]);
});

test("an update the player started is shown on the card and can be continued", async ({
  page,
}) => {
  await mockDesktop(page, true, true, {
    sharing: { installedGames: [KEY5], updatingGames: [KEY5] },
  });
  await page.goto("/");
  await page.locator("nav .nav-item").nth(1).click();
  const tile = page.locator(".game-tile", {
    has: page.locator('.state-badge[aria-label="Обновление не завершено"]'),
  });
  await expect(tile).toHaveCount(1);
  await tile.locator(".tile-title").click();
  // The installed release stays: launch state and removal are unchanged.
  await expect(
    page.locator(".game-page [role=status]", {
      hasText: "Обновление не завершено",
    }),
  ).toHaveCount(1);
  await expect(page.locator(".game-uninstall")).toBeVisible();
  await page.getByRole("button", { name: "Продолжить обновление" }).click();
  // Opening the page only reads the record (`game_check_update`); the
  // explicit button goes on with the started update (`game_download`).
  await expect
    .poll(() => networkCalls(page))
    .toEqual([{ gameKey: KEY5 }, { gameKey: KEY5 }]);
});

/** How many times the browser has asked for the servers. */
const serverQueries = (page: Page) =>
  page.evaluate(() => (window as unknown as Mocked).serverQueries.length);

const serverQueriesAre = (page: Page, count: number) =>
  page.waitForFunction(
    (count) => (window as unknown as Mocked).serverQueries.length === count,
    count,
  );

// The server browser on the account page: the profile exists, the library
// has the given games, and every `servers_query` waits in
// `window.serverQueries` for the test to answer or refuse it.
async function mockServerBrowser(page: Page, installed: number[]) {
  const keys = installed.map((n) => n.toString(16).padStart(2, "0").repeat(32));
  await mockDesktop(page, true, true, {
    profile,
    sharing: {
      installedGames: keys,
      libraryGames: keys.map((gameKey, index) => ({
        gameKey,
        title: `Server game ${installed[index]}`,
        genre: "Fixture",
        price: "0",
      })),
    },
  });
  await replaceAnswers(
    page,
    (mock) => {
      const queries: Mocked["serverQueries"] = [];
      Object.assign(window, { serverQueries: queries });
      mock.handlers.servers_query = () =>
        new Promise<unknown[]>((resolve, reject) => {
          queries.push({ resolve, reject });
        });
    },
    null,
  );
  await page.goto("/");
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  return page.getByRole("region", { name: "Браузер серверов DODGED" });
}

async function openServerBrowser(page: Page) {
  const browser = await mockServerBrowser(page, [2, 3]);
  await expect(browser).toBeVisible();
  await serverQueriesAre(page, 1);
  return browser;
}

async function replyServerQuery(
  page: Page,
  index: number,
  name: string | null,
  gameKey = KEY2,
) {
  await page.evaluate(
    ({ index, name, gameKey }) => {
      (window as unknown as Mocked).serverQueries[index].resolve(
        name
          ? [
              {
                name,
                gameKey,
                fingerprint: "ab".repeat(32),
                host: "203.0.113.8",
                gamePort: 27016,
                queryPort: 27018,
                players: 1,
                maxPlayers: 1000,
                pingMs: 31,
                address: "203.0.113.8:27016",
              },
            ]
          : [],
      );
    },
    { index, name, gameKey },
  );
}

test("server browser defaults to all games, labels each server's game and joins via its gameKey", async ({
  page,
}) => {
  const browser = await openServerBrowser(page);
  await expect(browser.getByLabel("Игра", { exact: true })).toHaveText(
    "Все игры",
  );
  expect((await callsOf(page, "servers_query"))[0]).toEqual({
    gameKey: null,
    extraAddresses: [],
  });
  await page.evaluate(
    ({ key2, key3 }) => {
      (window as unknown as Mocked).serverQueries[0].resolve([
        {
          name: "Alpha server",
          gameKey: key2,
          fingerprint: "aa".repeat(32),
          host: "203.0.113.8",
          gamePort: 27016,
          queryPort: 27018,
          players: 12,
          maxPlayers: 64,
          pingMs: 25,
          address: "203.0.113.8:27016",
        },
        {
          name: "Beta server",
          gameKey: key3,
          fingerprint: "bb".repeat(32),
          host: "198.51.100.9",
          gamePort: 28016,
          queryPort: 28018,
          players: 4,
          maxPlayers: 32,
          pingMs: 42,
          address: "198.51.100.9:28016",
        },
        {
          name: "Foreign server",
          gameKey: "ff".repeat(32),
          fingerprint: "cc".repeat(32),
          host: "192.0.2.10",
          gamePort: 29016,
          queryPort: 29018,
          players: 1,
          maxPlayers: 16,
          pingMs: 55,
          address: "192.0.2.10:29016",
        },
      ]);
    },
    { key2: KEY2, key3: KEY3 },
  );
  const rows = browser.locator(".server-rows > .row");
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText("Server game 2");
  await expect(rows.nth(1)).toContainText("Server game 3");
  await expect(
    rows.nth(2).getByRole("button", { name: "Подключиться" }),
  ).toBeDisabled();
  await rows.nth(1).getByRole("button", { name: "Подключиться" }).click();
  await expect(rows.nth(1)).toContainText("Игра запускается");
  expect((await callsOf(page, "game_launch"))[0]).toEqual({
    gameKey: KEY3,
    connectServer: {
      address: "198.51.100.9:28016",
      fingerprint: "bb".repeat(32),
    },
  });

  // Switching to a specific game passes its gameKey and shows the game-specific empty copy.
  await browser.getByLabel("Игра", { exact: true }).click();
  await browser.getByRole("option", { name: "Server game 3" }).click();
  await serverQueriesAre(page, 2);
  expect((await callsOf(page, "servers_query"))[1]).toEqual({
    gameKey: KEY3,
    extraAddresses: [],
  });
  await replyServerQuery(page, 1, null);
  await expect(
    browser.getByText(/Доступных серверов выбранной игры пока нет/),
  ).toBeVisible();

  // Switching back to «Все игры» queries with gameKey: null again.
  await browser.getByLabel("Игра", { exact: true }).click();
  await browser.getByRole("option", { name: "Все игры" }).click();
  await serverQueriesAre(page, 3);
  expect((await callsOf(page, "servers_query"))[2]).toEqual({
    gameKey: null,
    extraAddresses: [],
  });
});

test("server browser discards a late response for a different selected game", async ({
  page,
}) => {
  const browser = await openServerBrowser(page);
  await browser.getByLabel("Игра", { exact: true }).click();
  await browser.getByRole("option", { name: "Server game 3" }).click();
  await serverQueriesAre(page, 2);
  await replyServerQuery(page, 1, "Current game server", KEY3);
  await expect(
    browser.getByRole("heading", { name: "Current game server" }),
  ).toBeVisible();
  await replyServerQuery(page, 0, "Old game server");
  await expect(
    browser.getByRole("heading", { name: "Old game server" }),
  ).toHaveCount(0);
  await expect(
    browser.getByRole("heading", { name: "Current game server" }),
  ).toBeVisible();
});

test("server browser refreshes automatically and removes servers that no longer answer", async ({
  page,
}) => {
  await page.clock.install();
  const browser = await openServerBrowser(page);
  await replyServerQuery(page, 0, "Available server");
  await expect(
    browser.getByRole("heading", { name: "Available server" }),
  ).toBeVisible();
  await page.clock.fastForward(5100);
  await serverQueriesAre(page, 2);
  await replyServerQuery(page, 1, null);
  await expect(
    browser.getByRole("heading", { name: "Available server" }),
  ).toHaveCount(0);
  await expect(
    browser.getByText(/Доступных серверов пока нет/),
  ).toBeVisible();
});

test("server browser shows network errors and can retry a manual query address", async ({
  page,
}) => {
  const browser = await openServerBrowser(page);
  await page.evaluate(() =>
    (window as unknown as Mocked).serverQueries[0].reject("Сеть недоступна"),
  );
  await expect(browser.getByRole("alert")).toContainText("Сеть недоступна");
  await browser.locator("summary", { hasText: "Добавить по адресу" }).click();
  await browser
    .getByPlaceholder("IP:порт опроса сервера")
    .fill("203.0.113.8:27018");
  await browser
    .getByRole("button", { name: "Обновить список", exact: true })
    .click();
  await serverQueriesAre(page, 2);
  expect((await callsOf(page, "servers_query"))[1]).toEqual({
    gameKey: null,
    extraAddresses: ["203.0.113.8:27018"],
  });
  await replyServerQuery(page, 1, "Manual server");
  await expect(
    browser.getByRole("heading", { name: "Manual server" }),
  ).toBeVisible();
  await expect(browser.getByRole("alert")).toHaveCount(0);
});

test("server browser times out a hung request and ignores its late result", async ({
  page,
}) => {
  await page.clock.install();
  const browser = await openServerBrowser(page);
  await page.clock.fastForward(10010);
  await expect(browser.getByRole("alert")).toContainText(
    "слишком много времени",
  );
  await replyServerQuery(page, 0, "Expired server");
  await expect(
    browser.getByRole("heading", { name: "Expired server" }),
  ).toHaveCount(0);
  await page.clock.fastForward(5100);
  await serverQueriesAre(page, 2);
  await replyServerQuery(page, 1, "Fresh server");
  await expect(
    browser.getByRole("heading", { name: "Fresh server" }),
  ).toBeVisible();
  await expect(browser.getByRole("alert")).toHaveCount(0);
});

test("server browser stops polling when closed and ignores the old pending query", async ({
  page,
}) => {
  await page.clock.install();
  await openServerBrowser(page);
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Библиотека", exact: true })
    .click();
  await replyServerQuery(page, 0, "Closed page server");
  await page.clock.fastForward(5100);
  expect(await serverQueries(page)).toBe(1);
  await page
    .getByRole("navigation")
    .getByRole("button", { name: "Аккаунт", exact: true })
    .click();
  await serverQueriesAre(page, 2);
  await replyServerQuery(page, 1, "Reopened page server");
  const browser = page.getByRole("region", {
    name: "Браузер серверов DODGED",
  });
  await expect(
    browser.getByRole("heading", { name: "Reopened page server" }),
  ).toBeVisible();
  await expect(
    browser.getByRole("heading", { name: "Closed page server" }),
  ).toHaveCount(0);
});

test("server browser with no library game does not start an endless search", async ({
  page,
}) => {
  const browser = await mockServerBrowser(page, []);
  await expect(browser.getByLabel("Игра", { exact: true })).toBeDisabled();
  await browser.locator("summary", { hasText: "Добавить по адресу" }).click();
  await expect(
    browser.getByRole("button", { name: "Обновить список", exact: true }),
  ).toBeEnabled();
  expect(await serverQueries(page)).toBe(0);
});

// A chosen avatar (pageImage.ts, `PICTURES.avatar`): the middle square of a
// wide picture, 256 px, sent to main as a WebP `data:` URL of at most 64 KiB.
test("a chosen avatar is cut to its middle square and made small", async ({
  page,
}) => {
  await mockServerBrowser(page, []);
  const block = page.getByRole("region", { name: "Игровой профиль DODGED" });
  const wide = await page.evaluate(async () => {
    const canvas = document.createElement("canvas");
    canvas.width = 1200;
    canvas.height = 700;
    const context = canvas.getContext("2d")!;
    context.fillStyle = "#c33";
    context.fillRect(0, 0, 1200, 700);
    context.fillStyle = "#36c";
    context.fillRect(250, 0, 700, 700);
    const made = await new Promise<Blob>((done) =>
      canvas.toBlob((blob) => done(blob!), "image/png"),
    );
    return [...new Uint8Array(await made.arrayBuffer())];
  });
  await block.locator("input[type=file]").setInputFiles({
    name: "wide.png",
    mimeType: "image/png",
    buffer: Buffer.from(wide),
  });
  const avatar = block.locator('img[src^="data:image/webp;base64,"]');
  await expect(avatar).toBeVisible();
  // The red sides are cut off: the corners of the avatar are blue.
  const shown = await avatar.evaluate(async (img: HTMLImageElement) => {
    await img.decode();
    const canvas = document.createElement("canvas");
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    const context = canvas.getContext("2d")!;
    context.drawImage(img, 0, 0);
    const [red, , blue] = context.getImageData(2, 2, 1, 1).data;
    return {
      width: img.naturalWidth,
      height: img.naturalHeight,
      blue: blue > red,
    };
  });
  expect(shown).toEqual({ width: 256, height: 256, blue: true });
  await block.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect.poll(() => callsOf(page, "set_profile")).toHaveLength(1);
  const [sent] = (await callsOf(page, "set_profile")) as {
    avatarDataUrl: string;
  }[];
  expect(sent.avatarDataUrl).toMatch(/^data:image\/webp;base64,/);
  const base64 = sent.avatarDataUrl.split(",")[1];
  expect(Buffer.from(base64, "base64").length).toBeLessThanOrEqual(64 * 1024);
});
