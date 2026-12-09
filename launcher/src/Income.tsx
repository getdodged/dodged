import { t } from "./i18n";
import type { IncomePayout } from "./api";
import type { Game } from "./catalog";
import { day } from "./format";
import { useIncome } from "./useIncome";
import Price from "./Price";

/** Payouts listed on the page, the latest. */
const SHOWN = 10;

/** The role a payout was for, by its group. */
const ROLE: Record<IncomePayout["group"], string> = {
  seeding: "Раздача",
  curator: "Куратор",
  sales: "Продажа",
  vip: "VIP",
};

/** The split of every payment: the thin bar and its one-line legend. */
const SPLIT = [
  ["s-dev", 85, "Разработчик", "не меньше 85 %"],
  ["s-cur", 5, "Кураторы", "до 5 %"],
  ["s-seed", 10, "Раздающие игру", "10–15 %"],
] as const;

/**
 * «Доход» — one tracker card: the three sums («Получено» first), the latest
 * payouts one line each (date · game · role · sum) and the split of every
 * payment as a thin bar. Everything is read from the wallet's proven history
 * (`payment_income`); nothing is kept or claimed. The address is not
 * repeated here: it is in the wallet card. A section, not a screen: its
 * heading is an h2 with the id `income` (links and «Заработать» lead there).
 */
export default function Income({
  address,
  games,
  onOpenPublish,
}: {
  /** The account address the payouts arrive at: they are read for it. */
  address: string;
  /** The games the app knows: a payout names its game by `gameId`. */
  games: Game[];
  onOpenPublish: () => void;
}) {
  const income = useIncome(address);
  const groups = income
    ? [income.seeding, income.curator, income.sales, income.vip]
    : [];
  const sum = (key: "total" | "recent") =>
    String(groups.reduce((all, group) => all + BigInt(group[key]), 0n));
  const total = sum("total");
  const received = income && BigInt(total) > 0n ? income : null;
  const payouts = (income?.payouts ?? []).slice(0, SHOWN);
  const gameTitle = (payout: IncomePayout) =>
    payout.gameId === 0 && payout.group === "curator"
      ? t("Реферал VIP")
      : (games.find((game) => game.gameId === payout.gameId)?.title ??
        t("Игра №{id}", { id: payout.gameId }));
  const roleLabel = (payout: IncomePayout) =>
    payout.gameId === 0 && payout.group === "curator"
      ? t("Реферал")
      : t(ROLE[payout.group]);
  const stats = [
    ["Получено", received && total],
    ["За 30 дней", received && sum("recent")],
    ["Подборкам", received && received.curator.total],
  ] as const;
  return (
    <section className="detail-card income-page" aria-labelledby="income">
      <div className="card-head">
        <h2 id="income">{t("Доход")}</h2>
        {/* «Публикация» (игра и подборка) — не пункт дока: вход здесь и
            «Опубликовать игру» в шапке Главной. */}
        <button type="button" className="text-button" onClick={onOpenPublish}>
          {t("Публикация")}
        </button>
      </div>
      <div className="metrics income-stats" aria-label={t("Сводка дохода")}>
        {stats.map(([label, value]) => (
          <div className="metric small" key={label}>
            <strong>{value ? <Price nano={value} /> : "0"}</strong>
            <span>{t(label)}</span>
          </div>
        ))}
      </div>
      {income?.error && (
        <p className="notice warn" role="status">
          {t("Не удалось прочитать новые выплаты, показаны сохранённые:")}{" "}
          {income.error}
        </p>
      )}
      {payouts.length ? (
        <ul className="income-payouts" aria-label={t("Начисления")}>
          {payouts.map((payout, index) => (
            <li key={index}>
              <span className="income-day">{day(payout.at)}</span>
              <span className="income-game">{gameTitle(payout)}</span>
              <span className="tag">{roleLabel(payout)}</span>
              <Price nano={payout.amount} />
            </li>
          ))}
        </ul>
      ) : (
        <p className="income-empty">
          {t("Выплат пока не было")}.{" "}
          {t(
            "Здесь появятся выплаты за подборки, раздачу и ваши игры: дата, игра, за что и сумма.",
          )}
        </p>
      )}
      <div className="income-split">
        <div
          className="split-bar"
          role="img"
          aria-label={t(
            "Из оплаты: разработчик не меньше 85 процентов, кураторы до 5, раздающие от 10 до 15",
          )}
        >
          {SPLIT.map(([tone, share]) => (
            <span key={tone} className={tone} style={{ flex: share }} />
          ))}
        </div>
        <ul className="split-legend" aria-label={t("Из каждой оплаты")}>
          <li>{t("Из каждой оплаты")}:</li>
          {SPLIT.map(([tone, , who, part]) => (
            <li key={tone}>
              <i className={tone} />
              <b>{t(who)}</b> {t(part)}
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}
