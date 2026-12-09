import {
  createContext,
  useContext,
  useEffect,
  useState,
  type ReactNode,
} from "react";
import { useAction } from "./actions";
import * as api from "./api";
import Address from "./Address";
import { usd } from "./format";
import { t } from "./i18n";
import { invalidateBalanceAfterTx } from "./rpcCache";

/** The account's wallet, raw as main gives it (`rawAddress`), asked once
 * while there is one; cleared whenever the account changes. */
let account: Promise<string | null> | null = null;
export function resetThankAccount() {
  account = null;
}
function own(): Promise<string | null> {
  account ??= api
    .walletStatus()
    .then((wallet) => wallet.rawAddress?.toLowerCase() ?? null)
    .catch(() => null)
    .then((wallet) => {
      if (wallet === null) account = null;
      return wallet;
    });
  return account;
}

/** The one rule of the window for «Поблагодарить» a participant: not the
 * author of the record, not the account's own wallet (`wallet` raw, as the
 * rows give it). False until the account is asked, so nothing shows
 * meanwhile. Main checks both again (`core/thank.rs`). */
export function useCanThank(wallet: string, author: boolean): boolean {
  const [can, setCan] = useState(false);
  useEffect(() => {
    setCan(false);
    if (author) return;
    let active = true;
    void own().then((account) => {
      if (active) setCan(account !== wallet.toLowerCase());
    });
    return () => {
      active = false;
    };
  }, [wallet, author]);
  return can;
}

/** The record whose participants «Поблагодарить» thanks: «Исходники» give
 * it, of a game and of «Лаунчер» alike. */
export const ThankRecord = createContext<string | null>(null);

/** A line with «Поблагодарить» beside it for participant `wallet`, by
 * [`useCanThank`]; a click opens the sums under the line. The one layout of
 * «Поблагодарить» a participant and the one mark «автор записи»: «Люди», an
 * open offer, «Вошли в релиз», «История». */
export function ThankLine({
  wallet,
  author,
  children,
}: {
  wallet: string;
  author: boolean;
  children?: ReactNode;
}) {
  const gameKey = useContext(ThankRecord);
  const [open, setOpen] = useState(false);
  const can = useCanThank(wallet, author) && gameKey !== null;
  return (
    <>
      <div className="repo-thank-line">
        {children}
        {author && <span>{t("автор записи")}</span>}
        {can && (
          <button
            className="secondary-button small"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
          >
            {t("Поблагодарить")}
          </button>
        )}
      </div>
      {can && open && (
        <Thanks
          label={t("Поблагодарить:")}
          send={(sum) => api.thank(gameKey, wallet, sum)}
        />
      )}
    </>
  );
}

/**
 * «Поблагодарить»: 1, 5 or 20 $ in one click, or a sum of one's own. `send`
 * asks main, which checks the sum, pays it in GRAM at the network rate after
 * its own window (policy §4); no text goes with it. Who may be thanked is
 * decided before ([`useCanThank`]).
 */
export default function Thanks({
  label,
  send,
}: {
  label: string;
  send: (amount: string) => Promise<api.Sent>;
}) {
  const { busy, error, run } = useAction();
  const [sent, setSent] = useState<api.Sent | null>(null);
  const [open, setOpen] = useState(false);
  const [sum, setSum] = useState("");
  const pick = (amount: string) => {
    setSent(null);
    void run(async () => {
      setSent(await send(amount));
      invalidateBalanceAfterTx();
    });
  };
  return (
    <div className="thanks" role="group" aria-label={t("Поблагодарить")}>
      {label}{" "}
      {api.THANKS.map((one) => (
        <button
          className="secondary-button small"
          key={one}
          disabled={busy}
          onClick={() => pick(one)}
        >
          {usd(String(Number(one) * 1e6))}
        </button>
      ))}
      <button
        className="secondary-button small"
        aria-expanded={open}
        onClick={() => setOpen((was) => !was)}
      >
        {t("Своя сумма")}
      </button>
      {open && (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            pick(sum);
          }}
        >
          <input
            className="mono"
            inputMode="decimal"
            aria-label={t("Своя сумма, $")}
            placeholder={t("Своя сумма, $")}
            value={sum}
            onChange={(e) => setSum(e.target.value)}
          />
          <button
            className={sum.trim() ? "primary-button small" : "secondary-button small"}
            disabled={busy || !sum.trim()}
          >
            {t("Поблагодарить")}
          </button>
        </form>
      )}
      {sent && (
        <span className="notice small" role="status">
          {t("Перевод отправлен. Сообщение:")}{" "}
          <Address
            value={sent.hash}
            what={t("хеш сообщения")}
            kind="transaction"
          />
        </span>
      )}
      {error && (
        <span className="notice bad small" role="alert">
          {error}
        </span>
      )}
    </div>
  );
}
