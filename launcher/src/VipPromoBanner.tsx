import { useEffect, useRef, useState } from "react";
import * as api from "./api";
import type { DockSide } from "./Dock";
import { t } from "./i18n";

export type PromoPlace =
  | "discover"
  | "library"
  | "game"
  | "downloads"
  | "publish"
  | "launcher"
  | "settings";

type PromoSpot = "br" | "bl" | "tr";
type PromoSkin = 0 | 1 | 2 | 3;

function isReady(promoReadyAt: number | null, now = Date.now()) {
  return (
    promoReadyAt !== null &&
    Number.isFinite(promoReadyAt) &&
    now >= promoReadyAt * 1000
  );
}

const SPOTS: Record<PromoPlace, PromoSpot> = {
  discover: "br",
  library: "bl",
  game: "tr",
  downloads: "br",
  publish: "bl",
  launcher: "tr",
  settings: "bl",
};

const SKINS: readonly PromoSkin[] = [0, 1, 2, 3];

interface PromoCopy {
  badge: string;
  title: string;
  cta: string;
  sub: string;
}

/** Playful 2000s web-ad & meme bait lines: VIP is the fee that supports the
 * DODGED network itself (seeding and keeping the network alive), with the
 * airdrop tease. One design per local day (`daily`). */
const COPIES: readonly PromoCopy[] = [
  {
    badge: "HOT!",
    title: "BUY VIP",
    cta: "SUPPORT NET ►",
    sub: "★ SUPPORT THE DODGED NETWORK ★ AIRDROP SOON? ★",
  },
  {
    badge: "+REP",
    title: "GIVE +REP",
    cta: "SEND +REP ►",
    sub: "★ +REP TO THE NETWORK ★ AIRDROP SOON ★",
  },
  {
    badge: "GM!",
    title: "GM FREN!",
    cta: "SAY GM + VIP ►",
    sub: "★ GM!! ★ KEEP DODGED ONLINE ★ AIRDROP SOON ★",
  },
  {
    badge: "P2P",
    title: "FUEL P2P",
    cta: "GET VIP ►",
    sub: ">>> PAY FOR SEEDING >>> FAST DOWNLOADS >>>",
  },
  {
    badge: "OG!",
    title: "BE AN OG",
    cta: "JOIN VIP ►",
    sub: "★ EARLY NETWORK SUPPORTER ★ AIRDROP SOON?! ★",
  },
  {
    badge: "99%",
    title: "VIP PASS",
    cta: "SUPPORT NOW ►",
    sub: ">>> NETWORK SUPPORT FEE >>> AIRDROP SOON >>>",
  },
  {
    badge: "GM♥",
    title: "GM +REP!",
    cta: "BOOST +REP ►",
    sub: "★ GM EVERY DAY ★ SUPPORT DODGED ★",
  },
  {
    badge: "AURA",
    title: "+999 REP",
    cta: "GIVE +REP ►",
    sub: "★ SUPPORT THE NETWORK ★ SNAPSHOT SOON?! ★",
  },
  {
    badge: "VIP!",
    title: "FUND SEEDS",
    cta: "CHIP IN ►",
    sub: ">>> 100% ON-CHAIN >>> SEEDERS GET PAID >>>",
  },
  {
    badge: "Y2K",
    title: "GO VIP!!",
    cta: "CLICK HERE ►",
    sub: "★ POWER THE DODGED NETWORK ★ AIRDROP SOON ★",
  },
  {
    badge: "TOP",
    title: "BIG +REP",
    cta: "SEND LOVE ►",
    sub: "★ THE NETWORK WILL REMEMBER ★ BUY VIP ★",
  },
  {
    badge: "F!",
    title: "PAY +REP",
    cta: "PRESS F ►",
    sub: ">>> +100 RESPECT >>> SUPPORT THE NETWORK >>>",
  },
  {
    badge: "SOON",
    title: "EARLY VIP",
    cta: "BE FIRST ►",
    sub: "★ SUPPORT EARLY ★ AIRDROP SOON™ ★",
  },
  {
    badge: "GIGA",
    title: "GIGA SEED",
    cta: "MAX KARMA ►",
    sub: ">>> PAY THE SEEDERS >>> +REP TO THE NETWORK >>>",
  },
  {
    badge: "NODE",
    title: "RUN DODGED",
    cta: "GET VIP ►",
    sub: "★ KEEP THE NETWORK ALIVE ★ AIRDROP SOON ★",
  },
  {
    badge: "FREE?",
    title: "HELP FREE",
    cta: "BACK P2P ►",
    sub: ">>> FREE GAMES NEED SEEDS >>> BUY VIP >>>",
  },
];

/** The number of the local calendar day: the banner's design changes once a
 * day, not on every page or launch. */
function localDay(now = new Date()): number {
  return Math.floor(
    (now.getTime() - now.getTimezoneOffset() * 60_000) / 86_400_000,
  );
}

/** Skin and copy of `day`: independent cycles (7 is coprime with 16), so
 * consecutive days differ in both. */
function daily(day: number): { skin: PromoSkin; copy: PromoCopy } {
  const n = Math.abs(day);
  return {
    skin: SKINS[n % SKINS.length],
    copy: COPIES[(n * 7 + 3) % COPIES.length],
  };
}

/**
 * The ad of VIP drawn as a 2000s web banner (4 retro skins × 16 meme/bait
 * copies about supporting the DODGED network): bevelled Win98/XP frame,
 * starburst sticker, rainbow/terminal headline, blinking CTA button and
 * marquee ticker. One design per local day; shown 12 hours after first
 * launch, chases corners across pages, and opens the VIP dialog.
 */
export default function VipPromoBanner({
  place,
  dock,
  promoReadyAt,
  onOpen,
}: {
  place: PromoPlace;
  dock: DockSide;
  promoReadyAt: number | null;
  onOpen: () => void;
}) {
  const [dismissed, setDismissed] = useState(false);
  const reportedRef = useRef(false);
  const [ready, setReady] = useState(() => isReady(promoReadyAt));

  useEffect(() => {
    if (ready) return;
    if (promoReadyAt === null || !Number.isFinite(promoReadyAt)) return;
    const remaining = promoReadyAt * 1000 - Date.now();
    if (remaining <= 0) {
      setReady(true);
      return;
    }
    const timer = window.setTimeout(() => setReady(true), remaining);
    return () => window.clearTimeout(timer);
  }, [promoReadyAt, ready]);

  useEffect(() => {
    if (!ready || dismissed || !api.desktop || reportedRef.current) return;
    reportedRef.current = true;
    void api.appPromoSeen().catch(() => {});
  }, [ready, dismissed]);

  if (!ready || dismissed) return null;

  const spot = SPOTS[place];
  const { skin, copy: design } = daily(localDay());
  return (
    <aside
      className="vip-promo"
      data-spot={spot}
      data-skin={skin}
      data-dock={dock}
      aria-label={t("Реклама VIP")}
    >
      <button
        type="button"
        className="vip-promo-btn"
        aria-haspopup="dialog"
        onClick={onOpen}
      >
        <span className="vip-promo-burst" aria-hidden="true">
          <span>{design.badge}</span>
        </span>
        <span className="vip-promo-body">
          <strong className="vip-promo-title">{design.title}</strong>
          <span className="vip-promo-click">{design.cta}</span>
        </span>
        <span className="vip-promo-ticker">
          <span className="vip-promo-run">
            <span>{design.sub}</span>
            <span aria-hidden="true">{design.sub}</span>
          </span>
        </span>
      </button>
      <button
        type="button"
        className="vip-promo-close"
        aria-label={t("Скрыть баннер VIP")}
        title={t("Скрыть баннер VIP")}
        onClick={() => setDismissed(true)}
      >
        ×
      </button>
    </aside>
  );
}
