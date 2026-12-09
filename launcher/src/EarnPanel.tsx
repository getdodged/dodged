import { t } from "./i18n";
import { useEffect, useRef } from "react";
import DhtNotice from "./DhtNotice";
import { pct } from "./format";
import Icon from "./Icon";
import type { SharingStatus, VipSplit } from "./api";

export function EarnButton({
  status,
  busy,
  onToggle,
  onDetails,
}: {
  status: SharingStatus;
  busy: boolean;
  onToggle: () => void;
  onDetails: () => void;
}) {
  return (
    <section className="earn-control">
      <button
        className="earn-toggle"
        role="switch"
        aria-checked={status.requested}
        aria-label={t("Раздавать")}
        disabled={busy}
        onClick={onToggle}
        title={t("Участие в раздаче")}
      >
        <Icon name="hotspot" size={23} />
        <span>
          <strong>{t("Раздавать")}</strong>
          <small>
            {status.active
              ? t("Раздача включена")
              : status.requested
                ? t("Ожидание сети")
                : t("Раздача выключена")}
          </small>
        </span>
        <i className="switch-track" />
      </button>
      <button
        className="token-quote"
        onClick={onDetails}
        aria-label={t("Условия раздачи")}
      >
        <span>{t("Условия")}</span>
        <Icon name="info" size={13} />
      </button>
    </section>
  );
}

export default function EarnPanel({
  status,
  vipSplit,
  busy,
  onToggle,
  onRetry,
  onOpenPayment,
  onClose,
}: {
  status: SharingStatus;
  vipSplit: VipSplit;
  busy: boolean;
  onToggle: () => void;
  onRetry: () => void;
  onOpenPayment?: () => void;
  onClose: () => void;
}) {
  const seederBps = vipSplit.seederBps;
  const seederPct = pct(seederBps);
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="dialog earn-dialog"
      aria-labelledby="earn-title"
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
        <button
          className="round-button small dialog-close"
          onClick={onClose}
          aria-label={t("Закрыть")}
        >
          <Icon name="close" size={16} />
        </button>
        <h2 id="earn-title">{t("Раздача")}</h2>
        <div className="group earn-summary">
          <div className="earn-rate">
            <strong>{t("10–15 %")}</strong>
            <span>
              {seederBps > 0
                ? t("с покупок игр, внутриигровых покупок и {seeder} % с VIP", {
                    seeder: seederPct,
                  })
                : t("с покупок игр и внутриигровых покупок")}
            </span>
          </div>
          <ul className="earn-points">
            <li>
              <strong>{t("За что:")}</strong>{" "}
              {t(
                "за переданные игроку файлы платных и бесплатных игр — доля делится пропорционально отданному объёму.",
              )}
            </li>
            <li>
              <strong>{t("Сколько:")}</strong>{" "}
              {seederBps > 0
                ? t(
                    "10–15 % с покупок и внутриигровых покупок (до 5 % забирают кураторы), плюс {seeder} % с VIP-подписок игроков бесплатных игр.",
                    { seeder: seederPct },
                  )
                : t(
                    "10–15 % с покупок и внутриигровых покупок (до 5 % забирают кураторы).",
                  )}
            </li>
            <li>
              <strong>{t("Куда:")}</strong>{" "}
              {seederBps > 0
                ? t(
                    "с покупок — сразу в TON, с VIP — по итогам 30 дней на кошелёк раздающего.",
                  )
                : t("сразу в TON в момент оплаты на кошелёк раздающего.")}{" "}
              {onOpenPayment && (
                <button
                  type="button"
                  className="text-button earn-wallet-link"
                  onClick={onOpenPayment}
                >
                  {t("Указать кошелёк")}
                </button>
              )}
            </li>
          </ul>
        </div>
        <dl className="rows network-state" aria-label={t("Состояние сети")}>
          <div className="row">
            <dt>{t("Сеть")}</dt>
            <dd className="row-value">
              {status.backendReady
                ? t(modeLabels[status.mode])
                : t("не запущена")}
            </dd>
          </div>
          <div className="row">
            <dt>{t("Пиры")}</dt>
            <dd className="row-value">{status.peers}</dd>
          </div>
          <div className="row">
            <dt>{t("Доступ")}</dt>
            <dd className="row-value">
              {t(reachabilityLabels[status.reachability])}
            </dd>
          </div>
        </dl>
        {status.error && (
          <div className="error-banner notice bad" role="alert">
            <strong>{t("Ошибка сетевой роли")}</strong>
            <p>{status.error}</p>
            {status.requested && (
              <button className="text-button" disabled={busy} onClick={onRetry}>
                {t("Перезапустить сетевую роль")}
              </button>
            )}
          </div>
        )}
        <DhtNotice unreachable={status.dhtUnreachable} />
        <div className="earn-action">
          <p className="field-hint" role="status">
            {status.active
              ? t("Раздача активна")
              : status.requested
                ? t("Ожидание сети")
                : t("Раздача выключена")}
          </p>
          <button className="primary-button" disabled={busy} onClick={onToggle}>
            <Icon name="hotspot" size={18} />
            {status.requested ? t("Выключить раздачу") : t("Включить раздачу")}
          </button>
        </div>
    </dialog>
  );
}

const modeLabels: Record<SharingStatus["mode"], string> = {
  unknown: "запускается",
  invisible: "только загрузка",
  public: "раздача",
};
const reachabilityLabels: Record<SharingStatus["reachability"], string> = {
  unknown: "проверяется",
  open: "открыт",
  upnp: "через роутер",
  closed: "только исходящие",
  registered: "через открытые узлы",
};
