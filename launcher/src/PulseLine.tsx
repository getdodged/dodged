import { useState } from "react";
import { num } from "./format";
import { t } from "./i18n";
import { pulse, type PulseOffers, type PulseRelease } from "./pulse";

const DAYS = [7, 30] as const;

/** «ДД.ММ» of a Monday by UTC. */
const dayMonth = (at: number) => {
  const date = new Date(at * 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${two(date.getUTCDate())}.${two(date.getUTCMonth() + 1)}`;
};

/**
 * The activity of a repository over «История», one line and a strip: the
 * releases, the offers accepted and waiting, the participants and the files
 * changed in 7 or 30 days; under them the releases of 12 weeks. A part that
 * is zero is not shown; «ждут» opens «Предложения». No list of people.
 */
export default function Pulse({
  releases,
  offers,
  more = false,
  onWaiting,
}: {
  releases: PulseRelease[];
  /** The book of this disk and its events; null — none: no part about
   * offers. */
  offers: PulseOffers | null;
  /** Older pages of «История» are not read yet. */
  more?: boolean;
  onWaiting?: () => void;
}) {
  const [days, setDays] = useState<(typeof DAYS)[number]>(30);
  const now = Math.floor(Date.now() / 1000);
  const p = pulse(releases, offers, now, days, more);
  const most = Math.max(1, ...p.weeks.map((w) => w.count));
  const parts = [
    p.releases > 0 &&
      t("релизов {n}", {
        n: `${p.atLeast ? "≥ " : ""}${num(p.releases)}`,
      }),
    !!p.offers?.accepted &&
      t("принято предложений {n}", { n: num(p.offers.accepted) }),
    !!p.offers?.waiting && (
      <button className="repo-pulse-link" onClick={onWaiting}>
        {t("ждут {n}", { n: num(p.offers.waiting) })}
      </button>
    ),
    !!p.offers?.people && t("участников {n}", { n: num(p.offers.people) }),
    p.files > 0 && t("изменено файлов {n}", { n: num(p.files) }),
  ].filter(Boolean);
  // A quiet window still says so, not a bare «За N дней:».
  if (parts.length === 0) parts.push(t("релизов {n}", { n: num(0) }));
  return (
    <div className="repo-pulse">
      <div className="repo-pulse-line">
        <p className="repo-pulse-facts">
          <span className="repo-pulse-title">
            {t("За {n} дней", { n: days })}:
          </span>
          {parts.map((part, i) => (
            <span key={i}>{part}</span>
          ))}
        </p>
        <div
          className="tabs repo-pulse-days"
          role="group"
          aria-label={t("Активность")}
        >
          {DAYS.map((n) => (
            <button
              key={n}
              className={n === days ? "current" : ""}
              aria-pressed={n === days}
              onClick={() => setDays(n)}
            >
              {t(n === 7 ? "7 дней" : "30 дней")}
            </button>
          ))}
        </div>
      </div>
      <div className="repo-pulse-weeks">
        <span
          className="repo-pulse-bars"
          role="img"
          aria-label={t("релизы по неделям")}
        >
          {p.weeks.map((w) => (
            <span
              key={w.from}
              className="repo-pulse-week"
              data-count={w.count}
              title={t("неделя с {date}: {n}", {
                date: dayMonth(w.from),
                n: num(w.count),
              })}
            >
              <span style={{ height: `${(w.count / most) * 100}%` }} />
            </span>
          ))}
        </span>
        <span>{t("релизы по неделям")}</span>
      </div>
    </div>
  );
}
