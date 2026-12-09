import { useEffect, useState } from "react";
import { desktop, preferencesStatus, setGameMark } from "./api";
import type { Game } from "./catalog";
import { t } from "./i18n";

/**
 * The button «Flagged» of a game's page (policy §6, §8): the
 * user's own mark on a record of TON, kept next to the favorites and taken
 * back by one click. It reaches other people only inside the collection the
 * user publishes; there it moves the game to the end of the showcase of
 * those who subscribed to the user and hides or blocks nothing.
 */
export default function GameMark({
  game,
  marked: controlledMarked,
  locked = false,
  onToggle,
}: {
  game: Game;
  marked?: boolean;
  locked?: boolean;
  onToggle?: () => void;
}) {
  const gameKey = desktop ? game.id : undefined;
  const controlled = onToggle !== undefined && controlledMarked !== undefined;
  const [localMarked, setLocalMarked] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!gameKey || controlled) return;
    let shown = true;
    const read = () =>
      preferencesStatus()
        .then((saved) => {
          if (shown) setLocalMarked(saved.unacceptable?.includes(gameKey) ?? false);
        })
        .catch(() => undefined);
    setLocalMarked(null);
    void read();
    window.addEventListener("dodged-preferences", read);
    return () => {
      shown = false;
      window.removeEventListener("dodged-preferences", read);
    };
  }, [gameKey, controlled]);

  const marked = controlled ? controlledMarked : localMarked;
  if (!gameKey || marked === null) return null;
  const set = (enabled: boolean) => {
    if (controlled) {
      onToggle();
      return;
    }
    setError(null);
    setGameMark(gameKey, enabled).then(
      (saved) => setLocalMarked(saved.unacceptable?.includes(gameKey) ?? false),
      (e) => setError(String(e)),
    );
  };
  return (
    <div className="game-mark">
      {marked ? (
        <p className="notice warn small" role="status">
          {t(
            "Вы отметили игру: flagged. Отметка уйдёт подписчикам вместе с вашей подборкой, когда вы её опубликуете.",
          )}{" "}
          <button
            className="text-button"
            disabled={controlled && locked}
            onClick={() => set(false)}
          >
            {t("Отменить")}
          </button>
        </p>
      ) : (
        <button
          className="text-button"
          disabled={controlled && locked}
          title={t(
            "Отметка для вашей подборки: у тех, кто на вас подписан, игра уйдёт в конец витрины с плашкой. Отметку можно отменить.",
          )}
          onClick={() => set(true)}
        >
          {t("Flagged")}
        </button>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
