import type { AssetNotice } from "./api";
import { t } from "./i18n";

/** A catalog notice is visible before installation. Verified release metadata
 * replaces it once available; names are rendered as text, never publisher HTML. */
export default function GameAssetNotice({
  notice,
}: {
  notice?: AssetNotice | null;
}) {
  if (!notice?.sources.length) return null;
  return (
    <section
      className="game-asset-notice detail-card"
      aria-label={t("Источники ресурсов")}
    >
      <div className="card-head">
        <h2>{t("Используемые ресурсы")}</h2>
      </div>
      <ul className="rows">
        {notice.sources.map(({ product, title, studio }) => {
          // One form for every row: the name, then what it is and whose.
          const meta = [
            product.provider === "steam-workshop"
              ? t("Дополнение Steam Workshop")
              : null,
            studio,
          ].filter(Boolean);
          return (
            <li
              key={`${product.provider}:${product.appId}:${"itemId" in product ? product.itemId : ""}`}
              className="row"
            >
              <div>
                <strong>{title}</strong>
                {meta.length > 0 && <p>{meta.join(" · ")}</p>}
              </div>
            </li>
          );
        })}
      </ul>
      {notice.independentProject && (
        <p className="field-note">
          {t(
            "Это независимый проект, не связанный с разработчиками и издателями перечисленных игр. Он не является их официальным продуктом.",
          )}
        </p>
      )}
    </section>
  );
}
