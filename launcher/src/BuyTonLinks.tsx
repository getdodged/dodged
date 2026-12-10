import { useEffect, useRef } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import CopyButton from "./CopyButton";
import { short } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";

/** The services that sell GRAM (Toncoin / TON), as rows of «Купить GRAM».
 * Logos are shipped locally (`public/brand/onramp/`): nothing is loaded from
 * the network. */
const PROVIDERS: readonly {
  id: Exclude<api.BuyTonProvider, "more">;
  name: string;
  logo: string;
  note: string;
}[] = [
  {
    id: "paybis",
    name: "Paybis",
    logo: "/brand/onramp/paybis.png",
    note: "Карта, Apple/Google Pay — сразу выбран GRAM",
  },
  {
    id: "changenow",
    name: "ChangeNOW",
    logo: "/brand/onramp/changenow.png",
    note: "Обмен крипты (USDT → GRAM) без регистрации",
  },
  {
    id: "cryptobot",
    name: "CryptoBot",
    logo: "/brand/onramp/cryptobot.jpg",
    note: "Telegram P2P — СБП, карты РФ и обмен без KYC",
  },
  {
    id: "wallet",
    name: "Wallet",
    logo: "/brand/onramp/wallet.svg",
    note: "Telegram P2P — рубли и карты РФ",
  },
];

/**
 * «Купить GRAM»: one-click wallet address copy bar (most onramps strip
 * `?address=` for anti-phishing, so the player can copy their TON address
 * right here), the list of verified TON/GRAM services, and «Другие способы
 * покупки». Main validates `address` and builds the target URL itself
 * (`app_open_buy_ton`).
 */
export default function BuyTonLinks({ address }: { address: string }) {
  const { busy, error, run } = useAction();
  const open = (provider: api.BuyTonProvider) =>
    void run(() => api.appOpenBuyTon(provider, address));
  return (
    <div className="topup">
      <div className="topup-addr">
        <div className="topup-addr-meta">
          <span className="topup-addr-label">
            {t("Ваш адрес · выбирайте Toncoin (TON)")}
          </span>
          <code className="topup-addr-value" title={address}>
            {short(address, 10, 6)}
          </code>
        </div>
        <CopyButton
          value={address}
          label={t("Копировать")}
          className="secondary-button small"
        />
      </div>
      <ul className="topup-list">
        {PROVIDERS.map((p) => (
          <li key={p.id}>
            <button
              type="button"
              className="topup-row"
              disabled={busy || !api.desktop}
              onClick={() => open(p.id)}
            >
              <img
                className="topup-logo"
                src={p.logo}
                alt=""
                draggable={false}
              />
              <span className="topup-text">
                <strong>{p.name}</strong>
                <small>{t(p.note)}</small>
              </span>
              <span className="topup-go" aria-hidden="true">
                <Icon name="chevron" size={18} />
              </span>
            </button>
          </li>
        ))}
      </ul>
      <button
        type="button"
        className="secondary-button topup-more"
        disabled={busy || !api.desktop}
        onClick={() => open("more")}
      >
        {t("Другие способы покупки")}
      </button>
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** The window «Купить GRAM» of the wallet card. */
export function BuyGramDialog({
  address,
  onClose,
}: {
  address: string;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => {
      if (element?.open) element.close();
    };
  }, []);
  return (
    <dialog
      ref={dialog}
      className="dialog topup-dialog"
      aria-labelledby="topup-title"
      onClick={(event) => {
        if (event.target !== event.currentTarget) return;
        const rect = event.currentTarget.getBoundingClientRect();
        const inside =
          event.clientX >= rect.left &&
          event.clientX <= rect.right &&
          event.clientY >= rect.top &&
          event.clientY <= rect.bottom;
        if (!inside) onClose();
      }}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
      <button
        className="round-button small dialog-close"
        aria-label={t("Закрыть")}
        onClick={onClose}
      >
        <Icon name="close" size={16} />
      </button>
      <h2 id="topup-title">{t("Купить GRAM")}</h2>
      <BuyTonLinks address={address} />
    </dialog>
  );
}
