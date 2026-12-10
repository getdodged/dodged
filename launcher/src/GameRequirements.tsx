import { useState } from "react";
import type { RequirementsTier, SystemRequirements } from "./api";
import { t } from "./i18n";
import { cleanRequirements, REQ_FIELDS, type TierKey } from "./requirements";

function TierList({ tier }: { tier: RequirementsTier }) {
  const rows = REQ_FIELDS.filter(({ key }) => Boolean(tier[key]?.trim()));
  if (rows.length === 0) return null;
  return (
    <dl className="rows">
      {rows.map(({ key, label }) => (
        <div className="row" key={key}>
          <dt>{t(label)}</dt>
          <dd>{tier[key]}</dd>
        </div>
      ))}
    </dl>
  );
}

/**
 * Карточка «Системные требования» на странице игры (design-system §7).
 * Не рисуется, если требований нет. Когда заполнены оба уровня, на широкой
 * карточке они стоят двумя колонками рядом, а на узкой переключаются `.tabs`.
 */
export default function GameRequirements({
  requirements,
}: {
  requirements?: SystemRequirements | null;
}) {
  const [tab, setTab] = useState<TierKey>("minimum");
  const cleaned = cleanRequirements(requirements);
  if (!cleaned) return null;

  const { minimum, recommended } = cleaned;
  const both = Boolean(minimum && recommended);

  return (
    <section
      className="detail-card game-requirements"
      aria-label={t("Системные требования")}
    >
      <div className="card-head">
        <h2>{t("Системные требования")}</h2>
        {both && (
          <div
            className="tabs game-req-tabs"
            role="tablist"
            aria-label={t("Уровень требований")}
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab === "minimum"}
              className={tab === "minimum" ? "current" : undefined}
              onClick={() => setTab("minimum")}
            >
              {t("Минимальные")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "recommended"}
              className={tab === "recommended" ? "current" : undefined}
              onClick={() => setTab("recommended")}
            >
              {t("Рекомендуемые")}
            </button>
          </div>
        )}
      </div>
      {both ? (
        <div className="game-req-columns">
          <div className={tab === "minimum" ? "game-req-col active" : "game-req-col"}>
            <h3>{t("Минимальные")}</h3>
            <TierList tier={minimum!} />
          </div>
          <div
            className={tab === "recommended" ? "game-req-col active" : "game-req-col"}
          >
            <h3>{t("Рекомендуемые")}</h3>
            <TierList tier={recommended!} />
          </div>
        </div>
      ) : (
        <TierList tier={(minimum ?? recommended)!} />
      )}
    </section>
  );
}
