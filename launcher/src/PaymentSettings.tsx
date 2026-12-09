import { t } from "./i18n";
import Price from "./Price";
import { useEffect, useState } from "react";
import { useAction } from "./actions";
import Address from "./Address";
import * as api from "./api";
import { day } from "./format";
import { invalidate } from "./rpcCache";
import { useIncome } from "./useIncome";
import { Section } from "./SettingsPage";

/** Seeding payouts listed under the sums, the latest. */
const SHOWN = 5;

/**
 * Money settings of policy §4: the public wallet a sharing node's seeder
 * share is paid to, and what seeding brought (`payment_income`). `sharing`:
 * the node shares now — without a wallet it earns nothing, and the section
 * says so. The payment itself is confirmed only in the launcher's native
 * window.
 */
export default function PaymentSettings({
  sharing,
  accountAddress,
}: {
  sharing: boolean;
  accountAddress?: string;
}) {
  const [settings, setSettings] = useState<api.PaymentSettings | null>(null);
  const [seederWallet, setSeederWallet] = useState("");
  const { busy, error, run } = useAction();

  useEffect(() => {
    let live = true;
    api
      .paymentStatus()
      .then((value) => {
        if (!live) return;
        setSettings(value);
        setSeederWallet(value.seederWallet ?? "");
      })
      // Without the backend the section stays disabled.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, []);

  const save = (change: () => Promise<api.PaymentSettings>) =>
    run(async () => {
      const value = await change();
      setSettings(value);
      setSeederWallet(value.seederWallet ?? "");
      invalidate("income", { refetch: true });
    });

  // What seeding brought, read anew when the wallet changes; with no wallet
  // nothing is read or shown.
  const income = useIncome(settings?.seederWallet);
  const seeding = (income?.payouts ?? [])
    .filter((payout) => payout.group === "seeding")
    .slice(0, SHOWN);
  const disabled = !settings || busy;
  // Sharing without a wallet earns nothing: the one notice of the field
  // turns from a warning into an alarm and says both.
  const missing = sharing && settings && !settings.seederWallet;
  return (
    <Section id="settings-payment" title={t("Оплата")}>
      <div className="seeder-wallet">
        <h3>{t("Кошелёк раздающего")}</h3>
        <p className="field-note">
          {t("Адрес TON для начислений за раздачу (укажите отдельный публичный кошелёк).")}
        </p>
        {missing && (
          <p className="notice bad" role="alert">
            {t("Раздача включена, а кошелёк раздающего не указан: без кошелька вы ничего не получите.")}
          </p>
        )}
        <div className="field-row">
          <input
            className="mono"
            aria-label={t("Кошелёк раздающего")}
            value={seederWallet}
            placeholder={t("Адрес кошелька TON")}
            spellCheck={false}
            disabled={disabled}
            onChange={(event) => setSeederWallet(event.target.value)}
          />
          <button
            className="secondary-button"
            disabled={
              disabled || seederWallet === (settings?.seederWallet ?? "")
            }
            onClick={() =>
              void save(() => api.setSeederWallet(seederWallet || null))
            }
          >
            {t("Сохранить")}
          </button>
        </div>
        {accountAddress && seederWallet.trim() !== accountAddress && (
          <div className="actions">
            <button
              type="button"
              className="secondary-button small"
              disabled={disabled}
              onClick={() => void save(() => api.setSeederWallet(accountAddress))}
            >
              {t("Взять кошелёк аккаунта")}
            </button>
          </div>
        )}
        {settings?.seederWallet && (
          <p className="field-note">
            {t("Сохранён:")}{" "}
            <Address
              value={settings.seederWallet}
              what={t("адрес раздающего")}
              kind="address"
            />
          </p>
        )}
        {error && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )}
      </div>
      {settings?.seederWallet && (
        <div className="seeder-income">
          <h3>{t("Получено за раздачу")}</h3>
          {income?.error && (
            <p className="notice warn" role="status">
              {t("Не удалось прочитать новые выплаты, показаны сохранённые:")}{" "}
              {income.error}
            </p>
          )}
          {seeding.length && income ? (
            <>
              <dl className="rows">
                <div className="row">
                  <dt>{t("За 30 дней")}</dt>
                  <dd>
                    <Price nano={income.seeding.recent} />
                  </dd>
                </div>
                <div className="row">
                  <dt>{t("За всё время")}</dt>
                  <dd>
                    <Price nano={income.seeding.total} />
                  </dd>
                </div>
              </dl>
              <ul className="rows">
                {seeding.map((payout, index) => (
                  <li className="row" key={index}>
                    <div>
                      <h3>{t("Игра №{id}", { id: payout.gameId })}</h3>
                      <p>{day(payout.at)}</p>
                    </div>
                    <span className="row-value">
                      <Price nano={payout.amount} />
                    </span>
                  </li>
                ))}
              </ul>
              <p className="field-note">
                {t(
                  "Суммы — поступления на этот кошелёк и кошелёк аккаунта, прочитанные из TON с проверкой.",
                )}
              </p>
            </>
          ) : (
            <p>
              {t(
                "Выплат за раздачу пока не было. Выплаты с покупок приходят сразу, с VIP — по итогам 30 дней.",
              )}
            </p>
          )}
        </div>
      )}
    </Section>
  );
}
