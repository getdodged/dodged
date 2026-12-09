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

/** Playful 2000s web-ad & meme bait lines about supporting the project (+REP / GM / VIP),
 * randomized together with the 4 retro skins. */
const COPIES: readonly PromoCopy[] = [
  {
    badge: "HOT!",
    title: "BUY VIP",
    cta: "SUPPORT US ►",
    sub: "★ SUPPORT DEVS ★ AIRDROP SOON? ★",
  },
  {
    badge: "+REP",
    title: "GIVE +REP",
    cta: "SEND +REP ►",
    sub: "★ SUPPORT THE PROJECT ★ AIRDROP SOON ★",
  },
  {
    badge: "GM!",
    title: "GM FREN!",
    cta: "SAY GM + VIP ►",
    sub: "★ GM!! ★ BACK FREE GAMES ★ AIRDROP SOON ★",
  },
  {
    badge: "DEV♥",
    title: "BACK DEVS",
    cta: "GET VIP ►",
    sub: ">>> SUPPORT INDIE GAMES >>> +1000 KARMA >>>",
  },
  {
    badge: "OG!",
    title: "BE AN OG",
    cta: "JOIN VIP ►",
    sub: "★ EARLY SUPPORTER ★ AIRDROP SOON?! ★",
  },
  {
    badge: "99%",
    title: "VIP PASS",
    cta: "SUPPORT NOW ►",
    sub: ">>> HELP FREE GAMES >>> AIRDROP SOON >>>",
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
    sub: "★ SUPPORT STORE ★ SNAPSHOT SOON?! ★",
  },
  {
    badge: "VIP!",
    title: "FUND DEVS",
    cta: "CHIP IN ►",
    sub: ">>> 100% ON-CHAIN >>> SUPPORT FREE GAMES >>>",
  },
  {
    badge: "Y2K",
    title: "GO VIP!!",
    cta: "CLICK HERE ►",
    sub: "★ SUPPORT THE STORE ★ AIRDROP SOON ★",
  },
  {
    badge: "TOP",
    title: "BIG +REP",
    cta: "SEND LOVE ►",
    sub: "★ DEVS WILL REMEMBER THIS ★ BUY VIP ★",
  },
  {
    badge: "F!",
    title: "PAY +REP",
    cta: "PRESS F ►",
    sub: ">>> +100 RESPECT >>> SUPPORT PROJECT >>>",
  },
  {
    badge: "SOON",
    title: "EARLY VIP",
    cta: "BE FIRST ►",
    sub: "★ SUPPORT EARLY ★ AIRDROP SOON™ ★",
  },
  {
    badge: "GIGA",
    title: "GIGA +REP",
    cta: "MAX KARMA ►",
    sub: ">>> SUPPORT CREATORS >>> +REP TO DEVS >>>",
  },
  {
    badge: "TIP!",
    title: "TIP DEVS",
    cta: "GET VIP ►",
    sub: "★ KEEP STORE ALIVE ★ AIRDROP SOON ★",
  },
  {
    badge: "FREE?",
    title: "HELP FREE",
    cta: "BACK THEM ►",
    sub: ">>> FREE GAMES NEED U >>> BUY VIP >>>",
  },
];

function pickRandom<T>(items: readonly T[], exclude?: T): T {
  const pool =
    exclude !== undefined && items.length > 1
      ? items.filter((item) => item !== exclude)
      : items;
  return pool[Math.floor(Math.random() * pool.length)];
}

/**
 * The ad of VIP drawn as a randomized 2000s web banner (4 retro skins ×
 * 12 meme/bait copies): bevelled Win98/XP frame, starburst sticker, rainbow/
 * terminal headline, blinking CTA button and marquee ticker. Shown 12 hours
 * after first launch, chases corners across pages, and opens the VIP dialog.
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
  const [skin, setSkin] = useState<PromoSkin>(() => pickRandom(SKINS));
  const [copyIndex, setCopyIndex] = useState<number>(() =>
    Math.floor(Math.random() * COPIES.length),
  );
  const prevPlace = useRef(place);
  const reportedRef = useRef(false);
  const [ready, setReady] = useState(() => isReady(promoReadyAt));

  useEffect(() => {
    if (prevPlace.current === place) return;
    prevPlace.current = place;
    setSkin((prev) => pickRandom(SKINS, prev));
    setCopyIndex((prev) =>
      pickRandom(
        COPIES.map((_, i) => i),
        prev,
      ),
    );
  }, [place]);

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
  const design = COPIES[copyIndex];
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
