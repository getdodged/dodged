import { paid, type Game } from "./catalog";
import * as api from "./api";
import { dollars, gram, gramShort, pluralForm, usd as inDollars } from "./format";
import { useRpc } from "./rpcCache";
import { t } from "./i18n";

/** The mark of the GRAM coin (the owner's Gram Diamond Mark): a diamond in
 * the colour of the text around it with a white spark, so it stands by a
 * number of any colour: «1,5 ◆». The path data is the owner's file. */
export function GramMark({ decorative = false }: { decorative?: boolean }) {
  return (
    <svg
      className="gram-mark"
      viewBox="0 0 100 100"
      role={decorative ? undefined : "img"}
      aria-label={decorative ? undefined : "GRAM"}
      aria-hidden={decorative ? true : undefined}
    >
      <path
        d="M66.523 11.333H33.477c-4.401 0-6.601 0-8.592.616a13.792 13.792 0 0 0-4.808 2.625c-1.594 1.341-2.784 3.192-5.164 6.894L4.408 37.81c-1.572 2.446-2.358 3.67-2.572 4.956a6.322 6.322 0 0 0 .362 3.37c.482 1.212 1.51 2.24 3.567 4.296l39.033 39.034c1.821 1.82 2.731 2.731 3.781 3.072.924.3 1.918.3 2.842 0 1.05-.34 1.96-1.251 3.78-3.072l39.035-39.034c2.056-2.056 3.084-3.084 3.566-4.296a6.32 6.32 0 0 0 .362-3.37c-.214-1.287-1-2.51-2.572-4.956L85.087 21.47c-2.38-3.703-3.57-5.554-5.164-6.895a13.792 13.792 0 0 0-4.808-2.625c-1.99-.616-4.191-.616-8.592-.616z"
        fill="currentColor"
      />
      <path
        className="gram-spark"
        d="M60.268 24.224c.537-1.45 2.59-1.45 3.126 0l3.71 10.027a2.2 2.2 0 0 0 1.3 1.3l10.027 3.71c1.451.537 1.451 2.59 0 3.126l-10.027 3.71a2.2 2.2 0 0 0-1.3 1.3l-3.71 10.027c-.537 1.451-2.59 1.451-3.126 0l-3.71-10.027a2.2 2.2 0 0 0-1.3-1.3l-10.027-3.71c-1.451-.537-1.451-2.589 0-3.126l10.027-3.71a2.2 2.2 0 0 0 1.3-1.3l3.71-10.027z"
      />
    </svg>
  );
}

/** The rate of GRAM in dollars: one read for every price of the window, read
 * again every ten minutes once known, or every 30 s while still unknown (e.g.
 * after an offline start). */
export function useRate(enabled = true) {
  return (
    useRpc("rate", api.rateStatus, {
      enabled,
      ttl: (r) => (r.usd === null ? 30_000 : 10 * 60_000),
      poll: (r) => (r?.usd === null ? 30_000 : null),
    }).value?.usd ?? null
  );
}

/**
 * A sum of GRAM: the number and the mark, and in small type its worth in
 * dollars once the rate is known (`usd={false}` leaves it out). `nano` is the
 * sum in the smallest units, as the record holds it; `text`, when given, is
 * only how the number is written (e.g. cut short), its worth is of `nano`.
 * A price in dollars (`priceUsd`, micro-USD₮) is the main figure, and
 * `nano` beside it in small type is its GRAM at the rate of the network,
 * cut to three decimals (the exact sum is in the native payment window).
 */
export default function Price({
  nano,
  text,
  className = "",
  usd = true,
  priceUsd,
}: {
  nano?: string;
  text?: string;
  className?: string;
  usd?: boolean;
  priceUsd?: string | null;
}) {
  const rate = useRate(usd && !priceUsd && nano !== undefined);
  if (priceUsd)
    return (
      <span className={`price ${className}`}>
        <span className="price-amount">
          <span className="price-value">{inDollars(priceUsd)}</span>
        </span>
        {nano !== undefined && (
          <span className="price-usd">
            ≈ {gramShort(nano)} <GramMark />
          </span>
        )}
      </span>
    );
  const value = text ?? (nano === undefined ? "—" : gram(nano));
  const worth = usd && nano !== undefined ? dollars(nano, rate) : "";
  return (
    <span className={`price ${className}`}>
      <span className="price-amount">
        <span className="price-value">{value}</span>
        <GramMark />
      </span>
      {worth && <span className="price-usd">{worth}</span>}
    </span>
  );
}

/** A price of a record as TON holds it: in dollars, or in GRAM for a price
 * in GRAM only. `nano` of a price in dollars is its fallback, not its GRAM at
 * the rate, so it is said only in the native window. */
export function RecordPrice({
  nano,
  usd,
}: {
  nano: string;
  usd?: string | null;
}) {
  return usd ? <Price priceUsd={usd} /> : <Price nano={nano} />;
}

/** What a card says of the price: «Бесплатно», a sum with the mark, or
 * nothing while the record has not been read. */
export function GamePrice({ game }: { game: Game }) {
  // A card of one game with several builds: each build has its own price.
  if (game.builds)
    return (
      <span className="game-price-tag">
        {game.builds}{" "}
        {pluralForm(game.builds, "сборка", "сборки", "сборок")}
      </span>
    );
  if (game.price === null) return null;
  return paid(game) ? (
    <Price
      className="game-price-tag"
      nano={game.price}
      priceUsd={game.priceUsd}
    />
  ) : (
    <span className="game-price-tag free">{t("Бесплатно")}</span>
  );
}
