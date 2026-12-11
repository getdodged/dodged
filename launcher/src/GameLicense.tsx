import { useEffect, useRef, useState } from "react";
import Address from "./Address";
import * as api from "./api";
import { t } from "./i18n";
import Icon from "./Icon";
import { invalidate, invalidateBalanceAfterTx, useRpc } from "./rpcCache";

/**
 * The licence of this account for one paid game; `undefined` — the game needs
 * none. Display only: the launcher and server prove access again before
 * accepting it.
 */
export function useGameLicense(
  gameKey: string | undefined,
  onPurchased?: () => void,
  account?: string,
) {
  // The purchase of this game made in this window: the hash of its message.
  const [sent, setSent] = useState<api.Sent | null>(null);
  const [voteSent, setVoteSent] = useState(false);
  const [buying, setBuying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const generation = useRef(0);
  const currentGame = useRef(gameKey);
  currentGame.current = gameKey;
  const onPurchasedRef = useRef(onPurchased);
  onPurchasedRef.current = onPurchased;
  useEffect(() => {
    setSent(null);
    setVoteSent(false);
    setError(null);
    setBuying(false);
    return () => {
      ++generation.current;
    };
  }, [gameKey, account]);

  // The licence reads itself. A bought one never changes: it is kept for the
  // session. An unpaid one is read again after a short while, and while a
  // purchase or vote waits for TON — every 6 s, until it shows.
  const cacheKey =
    gameKey === undefined ? null : `license:${account ?? ""}:${gameKey}`;
  const rpc = useRpc<{ paid: boolean; voted: boolean }>(
    cacheKey,
    // Main knows the wallet of the launcher itself.
    async () => {
      const answer = await api.gameLicense(gameKey as string);
      return { paid: answer.paid, voted: Boolean(answer.voted) };
    },
    {
      ttl: (value) =>
        value.paid && value.voted
          ? Number.POSITIVE_INFINITY
          : value.paid
            ? voteSent
              ? 6_000
              : 60_000
            : 6_000,
      // 6 s stays above `HEAD_REFRESH` (5 s) so every active poll proves a new block.
      poll: (value) =>
        value?.paid
          ? voteSent && !value.voted
            ? 6_000
            : null
          : sent
            ? 6_000
            : 30_000,
      immediate: !sent && !voteSent,
      deps: [Boolean(sent), voteSent],
    },
  );

  useEffect(() => {
    if (rpc.value?.voted && voteSent) setVoteSent(false);
  }, [rpc.value?.voted, voteSent]);

  async function buy() {
    if (gameKey === undefined) return;
    const request = ++generation.current;
    const current = () =>
      generation.current === request && currentGame.current === gameKey;
    setBuying(true);
    setError(null);
    try {
      const message = await api.gameBuy(gameKey);
      // Sending a transaction does not prove that GameSale accepted the purchase.
      // Let the 6 s poll prove the post-send block cleanly instead of firing at t=0.
      if (current()) {
        setSent(message);
        invalidateBalanceAfterTx();
        onPurchasedRef.current?.();
      }
    } catch (e) {
      if (current()) setError(String(e));
    } finally {
      if (current()) setBuying(false);
    }
  }

  // A bought licence is proven for good. Any other answer that a later read
  // contradicts by a failure is not «unpaid»: it is unknown again.
  const paid =
    rpc.value?.paid === true
      ? true
      : rpc.error
        ? null
        : (rpc.value?.paid ?? null);
  const voted = paid === true ? Boolean(rpc.value?.voted) : false;
  return {
    paid,
    voted,
    noteVoteSent: () => {
      setVoteSent(true);
      if (cacheKey) invalidate(cacheKey);
    },
    busy: buying
      ? ("buy" as const)
      : rpc.value === undefined && rpc.loading
        ? ("check" as const)
        : null,
    sent,
    error: error ?? (paid === true ? null : rpc.error),
    retry: () => {
      setError(null);
      if (cacheKey) invalidate(cacheKey, { refetch: true });
    },
    buy,
  };
}

const LOW_BALANCE = /недостаточ|не хватает|пополн|balance|funds|insufficient/i;

/**
 * The state of the licence: one notice under the price (design-system §11) —
 * a plain one while it is needed or awaited, a green one once it is proven,
 * a red one with the refusal. A paid game can be bought right away (starting
 * its download in parallel); if files are already downloaded, the payment also
 * includes those who seeded them. Its button is `BuyButton`.
 */
export default function GameLicense({
  control,
  onWallet,
}: {
  control: ReturnType<typeof useGameLicense>;
  onWallet?: () => void;
}) {
  const { paid, busy, sent, error, retry } = control;
  const state =
    paid === true
      ? t("Лицензия подтверждена.")
      : sent
        ? t("Покупка отправлена в сеть TON. Ждём подтверждения.")
        : busy === "check"
          ? t("Проверяем лицензию…")
          : paid === false
            ? t("Для запуска нужна лицензия этого аккаунта.")
            : t("Не удалось проверить лицензию.");
  const needsTopUp = Boolean(onWallet && error && LOW_BALANCE.test(error));
  return (
    <div
      className={
        error
          ? "game-license notice bad"
          : paid === true
            ? "game-license notice good"
            : "game-license notice"
      }
      role={error ? "alert" : "status"}
    >
      <strong>{state}</strong>
      {error && <p>{error}</p>}
      {(needsTopUp || (error && !sent && paid === null)) && (
        <div className="actions">
          {needsTopUp && onWallet && (
            <button
              type="button"
              className="secondary-button small"
              onClick={onWallet}
            >
              <Icon name="wallet" size={14} />
              {t("Пополнить кошелёк")}
            </button>
          )}
          {error && !sent && paid === null && (
            <button
              type="button"
              className="secondary-button small"
              disabled={busy !== null}
              onClick={retry}
            >
              <Icon name="refresh" size={14} />
              {t("Повторить")}
            </button>
          )}
        </div>
      )}
      {sent && (
        <details className="license-tx">
          <summary>{t("Детали транзакции")}</summary>
          <p>
            {t("Сообщение покупки:")}{" "}
            <Address
              value={sent.hash}
              what={t("хеш сообщения")}
              kind="transaction"
            />
          </p>
        </details>
      )}
    </div>
  );
}

/** «Купить игру»: shown for an unowned paid game; clicking buys and starts
 * downloading automatically. */
export function BuyButton({
  control,
}: {
  control: ReturnType<typeof useGameLicense>;
}) {
  const { busy, buy } = control;
  return (
    <button
      className="primary-button large"
      disabled={!!busy}
      aria-busy={busy === "buy" || undefined}
      onClick={buy}
    >
      <Icon name="wallet" size={16} />
      {busy === "buy" ? t("Ожидаем подтверждения…") : t("Купить игру")}
    </button>
  );
}
