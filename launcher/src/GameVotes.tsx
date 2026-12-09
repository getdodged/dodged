import { useEffect, useState } from "react";
import { useAction } from "./actions";
import Address from "./Address";
import * as api from "./api";
import { paid as isPaidGame, type Game } from "./catalog";
import { t } from "./i18n";
import { invalidate, invalidateBalanceAfterTx } from "./rpcCache";

/**
 * The votes of a paid game, on its page and nowhere else: the two numbers
 * and the player's own vote — one per bought license, a like or a dislike,
 * never changed. A vote can be bought (at a price of 1 nanoGRAM it costs the
 * gas alone), so the numbers are not on the cards of the showcase, stand here
 * with that warning, and order and decide nothing. Main checks the license
 * and asks in its native window before it sends the vote. With no votes and
 * no vote to give the card is not drawn.
 */
export default function GameVotes({
  game,
  paid,
  voted,
  onVoted,
}: {
  game: Game;
  paid?: boolean | null;
  voted?: boolean;
  onVoted?: () => void;
}) {
  const { busy, error, run } = useAction();
  const [sent, setSent] = useState<api.Sent | null>(null);
  useEffect(() => {
    if (voted && sent) setSent(null);
  }, [voted, sent]);
  if (!api.desktop || !isPaidGame(game)) return null;
  const [likes, dislikes] = [game.likes ?? 0, game.dislikes ?? 0];
  const counted = likes + dislikes > 0;
  // Nothing to show and nothing to do: no card (design-system §11).
  const canVote = paid === true && !voted;
  if (!counted && !canVote && !sent) return null;
  const vote = (like: boolean) =>
    run(async () => {
      setSent(await api.gameVote(game.id, like));
      invalidateBalanceAfterTx();
      if (onVoted) onVoted();
      else invalidate(`license:`);
    });
  const summary = t("Нравится: {likes} · Не нравится: {dislikes}.", {
    likes,
    dislikes,
  });
  return (
    <section
      className="detail-card game-votes"
      aria-label={t("Оценки игроков")}
    >
      <div className="card-head">
        <h2>{t("Оценки игроков")}</h2>
      </div>
      {counted ? (
        <>
          <p className="votes-summary">{summary}</p>
          <div className="votes-bar" role="img" aria-label={summary}>
            <span className="up" style={{ flex: likes }} />
            <span className="down" style={{ flex: dislikes }} />
          </div>
          {/* The numbers order nothing: a vote can be bought. */}
          <p className="field-note">
            {t("Голоса покупателей.")}
          </p>
        </>
      ) : (
        <p>{t("Оценок пока нет.")}</p>
      )}
      {sent ? (
        <p className="notice" role="status">
          {t("Голос отправлен: число обновится, когда сеть его запишет.")}{" "}
          {t("Сообщение:")}{" "}
          <Address
            value={sent.hash}
            what={t("хеш сообщения")}
            kind="transaction"
          />
        </p>
      ) : voted ? (
        <p className="field-note">{t("Вы уже оценили эту игру.")}</p>
      ) : (
        canVote && (
          <div className="actions">
            <button
              className="secondary-button"
              disabled={busy}
              onClick={() => void vote(true)}
            >
              {t("Нравится")}
            </button>
            <button
              className="secondary-button"
              disabled={busy}
              onClick={() => void vote(false)}
            >
              {t("Не нравится")}
            </button>
          </div>
        )
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
