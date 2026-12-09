import { useEffect, useRef, useState } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import type { Game } from "./catalog";
import { day, pct, playTime } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";
import Price from "./Price";
import { invalidateBalanceAfterTx, prime, useRpc } from "./rpcCache";

/** How often a newly paid or closing VIP is polled until it lands in a TON block. */
const CONFIRM_POLL_MS = 12_000;
/** Stop polling if a BuyVip transaction has not confirmed within 3 minutes. */
const CONFIRM_TIMEOUT_MS = 3 * 60_000;
/** Custom USD input format: non-negative decimal with up to 2 fractional digits. */
const OWN_RE = /^\d+(?:\.\d{1,2})?$/;
const MAX_USD = 100_000;
/** Pending BuyVip confirmation state per `vipKey`, kept outside component state
 * so switching tabs away from Account does not lose the lock or allow a double BuyVip. */
const pendingConfirm = new Map<
  string,
  { waitingFrom: number; expiresAt: number }
>();

function readPending(vipKey: string | null): number | "timeout" | null {
  if (!vipKey) return null;
  const item = pendingConfirm.get(vipKey);
  if (!item) return null;
  if (Date.now() >= item.expiresAt) {
    pendingConfirm.delete(vipKey);
    return "timeout";
  }
  return item.waitingFrom;
}

/**
 * «VIP» (protocol §3.13, policy §4): the button of the wallet card and the
 * dialog it opens. `BuyVip` sends Treasury its upfront share (50 %) and locks
 * the remaining escrow (50 %) on the player's `VipPass` for 30 days. During
 * the period the launcher silently updates the payout plan by actually played
 * free games (`UpdatePlan`, signed by `vipKey`), and at the end of the month
 * any network participant triggers `Distribute`.
 */
export default function Vip({
  games,
  account,
}: {
  games: Game[];
  account?: string;
}) {
  const [shown, setShown] = useState(false);
  const vipKey = api.desktop ? `vip:${account ?? ""}` : null;
  /** `until` before the last `supportPay` (0 when inactive) while awaiting
   * TON confirmation, `"timeout"` if 3 minutes pass unconfirmed, or `null`. */
  const [confirm, setConfirm] = useState<number | "timeout" | null>(() =>
    readPending(vipKey),
  );
  const [own, setOwn] = useState("");
  const { busy, error, run } = useAction();
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    setConfirm(readPending(vipKey));
  }, [vipKey]);
  const waitingFrom = typeof confirm === "number" ? confirm : null;
  const waitingConfirm = (v: api.Support | undefined) =>
    waitingFrom !== null && !(v && v.until !== null && v.until > waitingFrom);
  const rpc = useRpc<api.Support>(vipKey, api.supportStatus, {
    ttl: (v) =>
      v.error ? 15_000 : waitingConfirm(v) ? CONFIRM_POLL_MS : 60_000,
    focusTtl: (v) => (waitingConfirm(v) ? CONFIRM_POLL_MS : 15_000),
    poll: (v) =>
      waitingConfirm(v) || (v !== undefined && v.until === null && v.end !== null)
        ? CONFIRM_POLL_MS
        : null,
    events: ["dodged-vip"],
    deps: [waitingFrom],
  });
  const view = rpc.value ?? null;
  const hasView = view !== null;
  // Backend compares `until` / `end` against proven shard `gen_utime`.
  const active = Boolean(view && view.until !== null);
  const closing = Boolean(view && view.until === null && view.end !== null);
  const open = active || closing;
  const paid = waitingConfirm(view ?? undefined);

  useEffect(() => {
    if (waitingFrom === null) return;
    if (!paid) {
      if (vipKey) pendingConfirm.delete(vipKey);
      setConfirm(null);
      return;
    }
    const remaining = vipKey
      ? Math.max(0, (pendingConfirm.get(vipKey)?.expiresAt ?? 0) - Date.now())
      : CONFIRM_TIMEOUT_MS;
    const timer = window.setTimeout(() => {
      if (vipKey) pendingConfirm.delete(vipKey);
      setConfirm("timeout");
    }, remaining || CONFIRM_TIMEOUT_MS);
    return () => window.clearTimeout(timer);
  }, [vipKey, waitingFrom, paid]);

  useEffect(() => {
    const element = dialog.current;
    if (!shown || !element) return;
    if (!element.open) element.showModal();
    void rpc.refresh();
    return () => {
      if (element.open) element.close();
    };
  }, [shown, hasView]);

  if (!view) return null;

  const knownFree: { key: string; title: string; seconds: number }[] = [];
  let unresolved = 0;
  for (const item of view.played) {
    const game = games.find((g) => g.id === item.gameKey);
    if (game && game.price === "0") {
      knownFree.push({ key: game.id, title: game.title, seconds: item.seconds });
    } else if (!game || game.price === null) {
      unresolved += 1;
    }
  }
  const recipients = knownFree.slice(0, view.maxGames);
  const hasUnresolved = recipients.length === 0 && unresolved > 0;

  const pay = (sum: string) => {
    if (locked) return;
    if (confirm === "timeout") setConfirm(null);
    void run(async () => {
      const next = await api.supportPay(sum);
      const anchor = next.until ?? 0;
      if (vipKey) {
        pendingConfirm.set(vipKey, {
          waitingFrom: anchor,
          expiresAt: Date.now() + CONFIRM_TIMEOUT_MS,
        });
        prime(vipKey, next);
      }
      setConfirm(anchor);
      setOwn("");
      invalidateBalanceAfterTx();
    });
  };
  const ownNum = OWN_RE.test(own) ? Number(own) : NaN;
  const ownValid =
    Number.isFinite(ownNum) &&
    Math.round(ownNum * 1e6) >= Number(view.min) &&
    ownNum <= MAX_USD;
  const locked = busy || paid || !api.desktop || open || Boolean(view.error);
  const split = view.split;
  const escrowBps = Math.max(0, 10_000 - split.treasuryBps);
  const escrowParts = [
    split.authorBps > 0 &&
      t("{pct} % — авторам бесплатных игр", { pct: pct(split.authorBps) }),
    split.seederBps > 0 &&
      t("{pct} % — раздающим их файлы", { pct: pct(split.seederBps) }),
    split.curatorBps > 0 &&
      t("{pct} % — кураторам", { pct: pct(split.curatorBps) }),
  ].filter((part): part is string => Boolean(part));
  const splitNote =
    escrowBps > 0 && escrowParts.length > 0
      ? t(
          "{treasury} % — казне сети сразу; {escrow} % блокируется на {days} дней и в конце срока распределяется по сыгранным бесплатным играм: {parts}.",
          {
            treasury: pct(split.treasuryBps),
            escrow: pct(escrowBps),
            days: view.days,
            parts: escrowParts.join(t(", ")),
          },
        )
      : t("Вся сумма идёт казне сети сразу.");

  return (
    <>
      <button
        className="secondary-button small vip-button"
        aria-haspopup="dialog"
        onClick={() => setShown(true)}
      >
        VIP
        {active && ` ${t("до {day}", { day: day(view.until!) })}`}
        {closing && ` · ${t("распределяется")}`}
        <span aria-hidden="true">›</span>
      </button>
      {shown && (
        <dialog
          ref={dialog}
          className="dialog vip-dialog"
          aria-labelledby="vip-title"
          onClick={(event) => {
            if (event.target === event.currentTarget && !busy) setShown(false);
          }}
          onCancel={(event) => {
            event.preventDefault();
            if (!busy) setShown(false);
          }}
        >
          <button
            className="round-button small dialog-close"
            aria-label={t("Закрыть")}
            disabled={busy}
            onClick={() => setShown(false)}
          >
            <Icon name="close" size={16} />
          </button>
          <h2 id="vip-title">{t("VIP на {days} дней", { days: view.days })}</h2>
          <p>{splitNote}</p>
          <dl className="rows" role="status">
            <div className="row">
              <dt>{t("Статус")}</dt>
              <dd>
                {view.error
                  ? "—"
                  : active
                    ? t("активен до {day}", { day: day(view.until!) })
                    : closing
                      ? t("распределяется")
                      : t("не оформлен")}
              </dd>
            </div>
            {open && !view.error && view.pot !== "0" && (
              <div className="row">
                <dt>{t("К распределению")}</dt>
                <dd>
                  <Price nano={view.pot} />
                </dd>
              </div>
            )}
          </dl>
          {view.error && (
            <p className="notice warn" role="status">
              {view.error.includes("заморожен")
                ? t("Контракт VIP заморожен: сначала разморозьте его пополнением.")
                : t("TON сейчас не читается: срок VIP не показан.")}
            </p>
          )}
          {closing && !view.error && (
            <p className="notice" role="status">
              {t(
                "Срок VIP закончился: выплаты распределяются в TON, это займёт до минуты.",
              )}
            </p>
          )}
          {open && !view.error && (
            recipients.length > 0 ? (
              <p className="vip-games" aria-label={t("Игры этого периода")}>
                {recipients.map(({ key, title, seconds }) => (
                  <span className="chip" key={key}>
                    {`${title} · ${playTime(seconds)}`}
                  </span>
                ))}
              </p>
            ) : (
              <p className="field-note" role="status">
                {hasUnresolved
                  ? t("Бесплатные игры этого периода проверяются в TON.")
                  : closing
                    ? t(
                        "Бесплатных игр в этом периоде не было — вся заблокированная сумма уйдёт казне сети.",
                      )
                    : t(
                        "Пока нет сыгранных бесплатных игр — если не появится, вся заблокированная сумма уйдёт казне сети.",
                      )}
              </p>
            )
          )}
          {!open && (
            <>
              <section className="vip-sums" aria-label={t("Сумма VIP")}>
                {api.VIP_SUMS.map((sum) => (
                  <button
                    key={sum}
                    className="secondary-button vip-sum"
                    disabled={locked}
                    aria-label={t("VIP за {sum} $", { sum })}
                    onClick={() => pay(sum)}
                  >
                    <Price priceUsd={String(Number(sum) * 1e6)} />
                  </button>
                ))}
              </section>
              <form
                className="field-row"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (locked || !ownValid) return;
                  pay(own);
                }}
              >
                <input
                  className="mono"
                  inputMode="decimal"
                  disabled={locked}
                  aria-label={t("Своя сумма, $")}
                  placeholder={t("Своя сумма, $")}
                  value={own}
                  onChange={(e) => setOwn(e.target.value.replace(",", ".").trim())}
                />
                <button
                  className={
                    ownValid && !locked ? "primary-button" : "secondary-button"
                  }
                  disabled={locked || !ownValid}
                >
                  {t("Оформить")}
                </button>
              </form>
              <p className="field-note">
                {t(
                  "Возврата нет, само не продлевается. Неиспользованный запас на газ вернётся сдачей.",
                )}
              </p>
            </>
          )}
          {paid && (
            <p className="notice good" role="status">
              {t("Оплата отправлена: срок VIP появится здесь через минуту.")}
            </p>
          )}
          {confirm === "timeout" && (
            <p className="notice warn" role="status">
              {t(
                "Транзакция ещё не подтвердилась в TON: проверьте баланс и повторите позже.",
              )}
            </p>
          )}
          {error && (
            <p className="notice bad" role="alert">
              {error}
            </p>
          )}
        </dialog>
      )}
    </>
  );
}
