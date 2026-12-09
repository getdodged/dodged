import { expect, test } from "@playwright/test";
import { showcase, SIGNAL } from "../screens/fixtures";
import { callsOf, installMock } from "../screens/mock";
import { nav } from "../screens/stand";

const WALLET_ADDRESS = "UQFixture_player_k3J9xQ2mZ7fT1vB8nR4cW6yH5dS0aGe";

async function fillPin(
  root: ReturnType<import("@playwright/test").Page["locator"]>,
  digits: string,
) {
  for (let i = 0; i < digits.length; i++) {
    await root.locator("input.pin-cell").nth(i).fill(digits[i]);
  }
}

test("5-digit PIN referral modal without [x] resolves via iroh, applies 60/10/24/6 VIP split, and lets user edit own code in Wallet cabinet", async ({
  page,
}) => {
  await installMock(page, {
    wallet: { address: WALLET_ADDRESS },
    view: {
      referralAsked: false,
      referralCode: null,
      referralInviter: null,
      ownReferralCode: "73910",
      referralPublishedPeers: 3,
    },
    catalog: showcase,
    clipboard: "ok",
    income: {
      seeding: { total: "0", recent: "0" },
      curator: { total: "1500000000", recent: "1500000000" },
      sales: { total: "0", recent: "0" },
      vip: { total: "0", recent: "0" },
      payouts: [
        {
          at: 1_796_000_000,
          group: "curator",
          gameId: 0,
          amount: "1500000000",
        },
      ],
      error: null,
    },
  });
  await page.goto("/");

  // Open free game «Сигнал» and click «Установить».
  await page.getByRole("button", { name: /Сигнал/ }).first().click();
  await page.getByRole("button", { name: "Установить", exact: true }).click();

  // 5-digit PIN referral dialog appears BEFORE game_download starts, with NO [×] button.
  const dialog = page.locator("dialog.referral-dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog.locator(".dialog-close")).toHaveCount(0);
  await expect(dialog.locator("input.pin-cell")).toHaveCount(5);
  expect(await callsOf(page, "game_download")).toEqual([]);

  // Own 5-digit code and unknown 5-digit code are rejected inline.
  await fillPin(dialog, "73910");
  await dialog.getByRole("button", { name: "Применить и скачать" }).click();
  await expect(dialog.getByRole("alert")).toContainText(
    "собственный реферальный код",
  );
  expect(await callsOf(page, "game_download")).toEqual([]);

  await fillPin(dialog, "99999");
  await dialog.getByRole("button", { name: "Применить и скачать" }).click();
  await expect(dialog.getByRole("alert")).toContainText("не найден в сети DODGED");

  // Editing a middle PIN cell preserves later slots (no left-shift) and disables submit until all 5 digits are filled.
  await fillPin(dialog, "40291");
  await dialog.locator("input.pin-cell").nth(1).fill("");
  await expect(dialog.locator("input.pin-cell").nth(2)).toHaveValue("2");
  await expect(dialog.locator("input.pin-cell").nth(3)).toHaveValue("9");
  await expect(dialog.locator("input.pin-cell").nth(4)).toHaveValue("1");
  await expect(
    dialog.getByRole("button", { name: "Применить и скачать" }),
  ).toBeDisabled();
  await dialog.locator("input.pin-cell").nth(1).fill("8");

  // Valid 5-digit inviter code "48291" binds inviter, closes modal, and starts download.
  await dialog.getByRole("button", { name: "Применить и скачать" }).click();
  await expect(dialog).toHaveCount(0);
  expect(await callsOf(page, "set_referral")).toContainEqual({ code: "48291" });
  expect(await callsOf(page, "game_download")).toEqual([{ gameKey: SIGNAL }]);

  // Account → Wallet shows own 5-digit code + inviter code and opens «Кабинет рефералки».
  await nav(page, "Аккаунт");
  const walletCard = page.locator(".wallet-card");
  await expect(walletCard).toContainText("Код 73910");
  await expect(walletCard).toContainText("Пригласивший: 48291");
  await walletCard.getByRole("button", { name: /Рефералка/ }).click();

  const cabinet = page.locator("dialog.referral-cabinet");
  await expect(cabinet).toBeVisible();
  await expect(cabinet).toContainText("Кабинет рефералки");
  await expect(cabinet).toContainText("Сеть DODGED (iroh)");
  await expect(cabinet).toContainText("Код 48291");
  await expect(cabinet).toContainText("Реферал VIP");
  await cabinet.getByRole("button", { name: "Скопировать код" }).click();
  const copied = await page.evaluate(
    () => (window as unknown as { screens: { copied: string[] } }).screens.copied,
  );
  expect(copied).toContain("73910");

  // User edits own 5-digit code: taken code "48291" is refused, free code "55120" saves & publishes.
  await cabinet.getByRole("button", { name: "Изменить код" }).click();
  await fillPin(cabinet, "48291");
  await cabinet.getByRole("button", { name: "Сохранить" }).click();
  await expect(cabinet.getByRole("alert")).toContainText("уже занят");

  await fillPin(cabinet, "55120");
  await cabinet.getByRole("button", { name: "Сохранить" }).click();
  expect(await callsOf(page, "set_own_referral_code")).toContainEqual({
    code: "55120",
  });
  await expect(cabinet.locator(".referral-code-digits")).toHaveAttribute(
    "aria-label",
    "55120",
  );
  await cabinet.getByRole("button", { name: "Закрыть" }).click();
  await expect(cabinet).toHaveCount(0);

  // VIP dialog shows 60 % Treasury / 40 % escrow (10 % inviter + 24 % authors + 6 % seeders).
  await walletCard.getByRole("button", { name: /^VIP/ }).click();
  const vipDialog = page.locator("dialog.vip-dialog");
  await expect(vipDialog).toBeVisible();
  await expect(vipDialog).toContainText(
    "60 % — казне сети сразу; 40 % блокируется на 30 дней и распределяется в конце срока: 10 % — пригласившему, 24 % — авторам бесплатных игр, 6 % — раздающим их файлы.",
  );
  await expect(vipDialog).toContainText("Код 48291");
});

test("clicking empty backdrop skips 5-digit modal, and dialogs scroll cleanly on short/narrow viewports", async ({
  page,
}) => {
  await page.setViewportSize({ width: 420, height: 640 });
  await installMock(page, {
    wallet: { address: WALLET_ADDRESS },
    view: {
      referralAsked: false,
      referralCode: null,
      referralInviter: null,
      ownReferralCode: "73910",
    },
    catalog: showcase,
  });
  await page.goto("/");

  await page.getByRole("button", { name: /Сигнал/ }).first().click();
  await page.getByRole("button", { name: "Установить", exact: true }).click();

  const dialog = page.locator("dialog.referral-dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog.locator(".dialog-close")).toHaveCount(0);
  // Fits within 420 px viewport with no horizontal overflow.
  const pinBox = await dialog.boundingBox();
  expect(pinBox!.width).toBeLessThanOrEqual(420);

  // Clicking empty space outside the modal skips and downloads immediately.
  await page.mouse.click(4, 4);
  await expect(dialog).toHaveCount(0);
  expect(await callsOf(page, "set_referral")).toEqual([{ code: null }]);
  expect(await callsOf(page, "game_download")).toEqual([{ gameKey: SIGNAL }]);

  // Open VIP dialog on short 420x640 viewport: verify scrollable container & zero horizontal clipping.
  await nav(page, "Аккаунт");
  await page.locator(".wallet-card").getByRole("button", { name: /^VIP/ }).click();
  const vipDialog = page.locator("dialog.vip-dialog");
  await expect(vipDialog).toBeVisible();
  const metrics = await vipDialog.evaluate((el) => ({
    overflowY: getComputedStyle(el).overflowY,
    clientWidth: el.clientWidth,
    scrollWidth: el.scrollWidth,
    clientHeight: el.clientHeight,
    scrollHeight: el.scrollHeight,
  }));
  expect(metrics.overflowY).toBe("auto");
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.clientWidth + 2);
  expect(metrics.scrollHeight).toBeGreaterThan(metrics.clientHeight);
  // Scrolling down reaches «Другие способы покупки».
  const moreBtn = vipDialog.getByRole("button", {
    name: "Другие способы покупки",
  });
  await moreBtn.scrollIntoViewIfNeeded();
  await expect(moreBtn).toBeVisible();
});
