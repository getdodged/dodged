import { expect, test } from "@playwright/test";
import { showcase } from "../screens/fixtures";
import { callsOf, installMock } from "../screens/mock";
import { nav } from "../screens/stand";

const WALLET_ADDRESS = "UQFixture_player_k3J9xQ2mZ7fT1vB8nR4cW6yH5dS0aGe";

test("fresh install and exhausted cap suppress VIP promo banner", async ({
  page,
}) => {
  await installMock(page, {
    wallet: { address: WALLET_ADDRESS },
    catalog: showcase,
  });
  await page.goto("/");

  await expect(page.getByRole("heading", { name: "Главная" })).toBeVisible();
  await expect(page.locator(".vip-promo")).toHaveCount(0);
  expect(await callsOf(page, "app_promo_seen")).toEqual([]);
});

test("chasing 2000s VIP promo banner opens VIP modal, records impression, and Buy GRAM triggers TON onramps", async ({
  page,
}) => {
  await installMock(page, {
    wallet: { address: WALLET_ADDRESS },
    view: { promoReadyAt: 0 },
    catalog: showcase,
    clipboard: "ok",
  });
  await page.goto("/");

  // Home (`discover`): promo banner starts in bottom-right corner (`data-spot="br"`)
  // with one of the 4 randomized 2000s retro skins (`data-skin="0..3"`) and a meme tagline.
  const promo = page.locator(".vip-promo");
  await expect(promo).toBeVisible();
  await expect(promo).toHaveAttribute("data-spot", "br");
  await expect(promo).toHaveAttribute("data-skin", /^[0-3]$/);
  await expect(promo.locator(".vip-promo-burst")).not.toBeEmpty();
  await expect(promo.locator(".vip-promo-title")).not.toBeEmpty();
  await expect(promo.locator(".vip-promo-click")).not.toBeEmpty();
  await expect(promo.locator(".vip-promo-ticker")).not.toBeEmpty();
  const homeSkin = await promo.getAttribute("data-skin");

  // Clicking the promo banner on Home opens the VIP modal dialog directly.
  await promo.locator(".vip-promo-btn").click();
  const vipDialog = page.locator("dialog.vip-dialog");
  await expect(vipDialog).toBeVisible();
  await expect(vipDialog).toContainText("VIP на 30 дней");

  // Inside VIP dialog, «Купить GRAM» renders the address copy bar + 4 service rows + «Другие способы покупки».
  await expect(vipDialog.locator(".topup-addr")).toBeVisible();
  await vipDialog
    .locator(".topup-addr")
    .getByRole("button", { name: "Копировать" })
    .click();
  const copied = await page.evaluate(
    () => (window as unknown as { screens: { copied: string[] } }).screens.copied,
  );
  expect(copied).toContain(WALLET_ADDRESS);
  await expect(vipDialog.locator(".topup-row")).toHaveCount(4);
  await expect(vipDialog.locator(".topup-row img.topup-logo")).toHaveCount(4);
  await vipDialog.getByRole("button", { name: /Paybis/ }).click();
  await vipDialog.getByRole("button", { name: /ChangeNOW/ }).click();
  await vipDialog.getByRole("button", { name: /CryptoBot/ }).click();
  await vipDialog.getByRole("button", { name: /Wallet/ }).click();
  await vipDialog
    .getByRole("button", { name: "Другие способы покупки" })
    .click();
  expect(await callsOf(page, "app_open_buy_ton")).toEqual([
    { provider: "paybis", address: WALLET_ADDRESS },
    { provider: "changenow", address: WALLET_ADDRESS },
    { provider: "cryptobot", address: WALLET_ADDRESS },
    { provider: "wallet", address: WALLET_ADDRESS },
    { provider: "more", address: WALLET_ADDRESS },
  ]);

  // Close VIP modal.
  await vipDialog.getByRole("button", { name: "Закрыть" }).click();
  await expect(vipDialog).toHaveCount(0);

  // Chasing behavior: switching to Library moves the banner to bottom-left (`bl`)
  // while keeping the same design all day (one skin and copy per local day).
  const homeTitle = await promo.locator(".vip-promo-title").innerText();
  await nav(page, "Библиотека");
  await expect(promo).toHaveAttribute("data-spot", "bl");
  expect(await promo.getAttribute("data-skin")).toBe(homeSkin);
  expect(await promo.locator(".vip-promo-title").innerText()).toBe(homeTitle);
  // Impression is recorded once per session even across page transitions.
  expect(await callsOf(page, "app_promo_seen")).toHaveLength(1);

  // Account page hides the promo banner and shows «Купить GRAM» button in wallet card.
  await nav(page, "Аккаунт");
  await expect(promo).toHaveCount(0);
  const walletCard = page.locator(".wallet-card");
  await walletCard.getByRole("button", { name: "Купить GRAM" }).click();

  const topupDialog = page.locator("dialog.topup-dialog");
  await expect(topupDialog).toBeVisible();
  await expect(topupDialog).toContainText("Купить GRAM");
  await topupDialog.getByRole("button", { name: /Wallet/ }).click();
  expect(await callsOf(page, "app_open_buy_ton")).toEqual([
    { provider: "paybis", address: WALLET_ADDRESS },
    { provider: "changenow", address: WALLET_ADDRESS },
    { provider: "cryptobot", address: WALLET_ADDRESS },
    { provider: "wallet", address: WALLET_ADDRESS },
    { provider: "more", address: WALLET_ADDRESS },
    { provider: "wallet", address: WALLET_ADDRESS },
  ]);
  await topupDialog.getByRole("button", { name: "Закрыть" }).click();
  await expect(topupDialog).toHaveCount(0);

  // Return to Home and verify the close button dismisses the banner.
  await nav(page, "Главная");
  await expect(promo).toBeVisible();
  await promo.locator(".vip-promo-close").click();
  await expect(promo).toHaveCount(0);
});
