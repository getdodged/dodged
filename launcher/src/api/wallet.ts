// The account: the wallet, the profile, the payment settings and the income.
import { invoke } from "@tauri-apps/api/core";
import type { Sent } from "./index";

export interface PaymentSettings {
  /** This node's public wallet for the seeder share while sharing. */
  seederWallet: string | null;
}

export function paymentStatus() {
  return invoke<PaymentSettings>("payment_status");
}

export function setSeederWallet(address: string | null) {
  return invoke<PaymentSettings>("set_seeder_wallet", { address });
}

/** The buttons of «Поблагодарить», dollars, beside «Своя сумма»; the limits
 * of a sum are main's (core/thank.rs). */
export const THANKS = ["1", "5", "20"] as const;

/** A transfer without a text: to the curator of `gameKey` (`wallet` null),
 * or to the participant `wallet` (raw, `0:` and 64 hex) of its offers; main
 * asks in its own window. */
export function thank(gameKey: string, wallet: string | null, amount: string) {
  return invoke<Sent>("thank", { gameKey, wallet, amount });
}

/** The rate of GRAM in US dollars, read by main from open price sources
 * (the window may not reach the network). `usd` is null while no source has
 * answered. A display only. */
export interface Rate {
  usd: number | null;
  /** Unix time it was read. */
  at: number;
}

export function rateStatus() {
  return invoke<Rate>("rate_status");
}

/** Configurable launcher VIP split in basis points (10 000 = 100 %). */
export interface VipSplit {
  treasuryBps: number;
  authorBps: number;
  seederBps: number;
  curatorBps: number;
}

/** Fallback VIP split before `app_status` resolves (matches `core::VIP_SPLIT`). */
export const DEFAULT_VIP_SPLIT: VipSplit = {
  treasuryBps: 7_000,
  authorBps: 2_400,
  seederBps: 600,
  curatorBps: 0,
};

/** «VIP» of this account (protocol §3.13): what the `VipPass` 30-day escrow
 * contract holds and what the launcher counted locally for this period. */
export interface Support {
  /** Unix time the active VIP runs out (`now < until`); null when inactive or
   * while an ended period is awaiting `Distribute`. */
  until: number | null;
  /** Unix end time of any open escrow period — set both while active
   * (`until !== null`) and while closing (`until === null && end !== null`). */
  end: number | null;
  /** Escrowed TON waiting for end-of-month distribution, nanoGRAM ("0" when none). */
  pot: string;
  /** Local games played >= 10 min during the active period, longest first. */
  played: { gameKey: string; seconds: number }[];
  /** Active split policy in basis points. */
  split: VipSplit;
  /** Friendly TON address (`UQ…`) of the bound inviter for this period / next buy. */
  referrer?: string | null;
  /** 5-digit referral code of the bound inviter, if any. */
  inviterCode?: string | null;
  days: number;
  /** Free games one period's escrow is split between, at most. */
  maxGames: number;
  /** The smallest sum offered, micro-USD₮. */
  min: string;
  /** TON was not read: `until` says nothing of the chain. */
  error: string | null;
}

/** Preset sums «VIP» offers, dollars; any sum in 10..=100000 $ is accepted
 * and paid in GRAM at the rate of the network (main asks in its window). */
export const VIP_SUMS = ["10", "15", "25", "50", "100", "250"] as const;

/** «VIP» as the `VipPass` contract and this launcher have it. */
export function supportStatus() {
  return invoke<Support>("support_status");
}

/** «VIP» for 30 days: `amount` opens a 30-day escrow period on `VipPass`
 * (70 % Treasury upfront + 30 % locked escrow, or 60 % / 10 % inviter / 30 %
 * when a referral code is bound); main asks in its own window.
 * The answer is the status before the payment lands in a block. */
export function supportPay(amount: string) {
  return invoke<Support>("support_pay", { amount });
}

/** Stored 5-digit VIP referral state returned by `set_referral` / `set_own_referral_code`. */
export interface ReferralView {
  asked: boolean;
  inviterCode: string | null;
  referrer: string | null;
  ownCode: string | null;
  publishedPeers: number;
}

/** Binds a 5-digit inviter code (resolved from DODGED's iroh network) or marks
 * the free-game download referral prompt skipped when `code` is `null`. */
export function setReferral(code: string | null) {
  return invoke<ReferralView>("set_referral", { code });
}

/** Changes this account's own 5-digit referral code and publishes the signed
 * `code -> wallet` binding to DODGED's iroh network. */
export function setOwnReferralCode(code: string) {
  return invoke<ReferralView>("set_own_referral_code", { code });
}

/** nanoGRAM of all time and of the last 30 days. */
interface IncomeSum {
  total: string;
  recent: string;
}

export interface IncomePayout {
  /** Unix time of the transaction. */
  at: number;
  /** `curator` — a curator's part of a payment that named this account. */
  group: "seeding" | "curator" | "sales" | "vip";
  /** The record's number as the sender of the payout wrote it. */
  gameId: number;
  /** nanoGRAM. */
  amount: string;
}

/** Payouts that arrived at the account wallet and the seeder wallet: the sums
 * are proven, the game and the group are the sender's claim. */
export interface Income {
  seeding: IncomeSum;
  curator: IncomeSum;
  sales: IncomeSum;
  vip: IncomeSum;
  /** Newest first. */
  payouts: IncomePayout[];
  /** The last read failed: the numbers are the saved ones. */
  error: string | null;
}

export function paymentIncome() {
  return invoke<Income>("payment_income");
}

export type WalletVersion = "v5r1" | "v4r2";

export interface WalletStatus {
  exists: boolean;
  authenticated: boolean;
  backupConfirmed: boolean;
  version?: WalletVersion;
  address?: string;
  /** The same wallet raw, `0:` and 64 hex: main is the one place of the
   * forms of an address. */
  rawAddress?: string;
  mnemonicScheme?: "bip39" | "ton";
  wordCount?: number;
  derivationPath?: string;
}

export interface WalletBalance {
  /** nanoGRAM. */
  balance: string;
  /** Block time of the proven read, Unix seconds. */
  checkedAt: number;
  /** The proven block the balance was read in. */
  source: string;
}

export interface BackupChallenge {
  challengeId: string;
  positions: number[];
  expiresAtUnix: number;
}

export function walletStatus() {
  return invoke<WalletStatus>("wallet_status");
}

export function walletCreate(version: WalletVersion) {
  return invoke<WalletStatus>("wallet_create", { version });
}

export function walletImport(
  phrase: string,
  version: WalletVersion,
  scheme: "bip39" | "ton" | null,
) {
  return invoke<WalletStatus>("wallet_import", {
    phrase,
    version,
    scheme,
  });
}

export function walletExport() {
  return invoke<string>("wallet_export");
}

export function walletPastePhrase() {
  return invoke<string>("wallet_paste_phrase");
}

export function walletBalance() {
  return invoke<WalletBalance>("wallet_balance");
}

export function walletBeginBackup() {
  return invoke<BackupChallenge>("wallet_begin_backup");
}

export function walletConfirmBackup(challengeId: string, answers: string[]) {
  return invoke<WalletStatus>("wallet_confirm_backup", {
    challengeId,
    answers,
  });
}

export interface ProfileView {
  account: string;
  nickname: string;
  avatarBlake3: string;
  avatarDataUrl: string | null;
  walletPubkey: string;
  /** Unix seconds. */
  delegationExpiresAt: number;
}

/** The profile games see. An action: main writes the SDK session anew. */
export function walletOpenProfile() {
  return invoke<ProfileView>("wallet_open_profile");
}

export function setProfile(nickname: string, avatarDataUrl: string | null) {
  return invoke<ProfileView>("set_profile", { nickname, avatarDataUrl });
}
