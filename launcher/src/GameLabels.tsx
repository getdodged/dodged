import { markText, type Game } from "./catalog";
import { HiddenText } from "./TileParts";
import { t } from "./i18n";

/**
 * What the player's curators say of a game (policy §6): the mark
 * «flagged» and the mark of a copy. Nothing is hidden or
 * blocked by them. A page whose text the launcher does not show (policy §6)
 * says so here.
 */
export default function GameLabels({ game }: { game: Game }) {
  if (!game.marks?.length && game.copyOf == null)
    return <HiddenText text={game.hiddenText} />;
  return (
    <section
      className="detail-card game-labels"
      aria-label={t("Метки кураторов")}
    >
      <div className="card-head">
        <h2>{t("Метки кураторов")}</h2>
      </div>
      <HiddenText text={game.hiddenText} />
      {game.copyOf != null && (
        <p className="notice warn">
          {t(
            "Копия игры №{n}: те же файлы опубликованы раньше другим продавцом.",
            { n: game.copyOf },
          )}
        </p>
      )}
      <ul>
        {game.marks?.map((mark, i) => (
          <li key={i} className="notice warn">
            {markText(mark)}
          </li>
        ))}
      </ul>
    </section>
  );
}
