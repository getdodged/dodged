import { t } from "./i18n";
import { useEffect, useState } from "react";
import QRCode from "qrcode";
import CopyButton from "./CopyButton";

// Renders a QR code for a TON wallet address so it can be scanned to send funds
// (e.g. topping up from a faucet or phone wallet). Pure client-side encoding; no
// network and no third-party image service. `caption={null}` — the code alone.
export default function AddressQr({
  value,
  size = 168,
  caption,
}: {
  value?: string;
  size?: number;
  caption?: string | null;
}) {
  const [src, setSrc] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!value) {
      setSrc(null);
      return;
    }
    let cancelled = false;
    setFailed(false);
    QRCode.toDataURL(value, {
      width: size,
      margin: 1,
      errorCorrectionLevel: "M",
      color: { dark: "#000000", light: "#ffffff" },
    })
      .then((url) => {
        if (!cancelled) setSrc(url);
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [value, size]);

  if (!value || failed || !src) return null;

  return (
    <figure className="address-qr">
      <img
        src={src}
        width={size}
        height={size}
        alt={t("QR-код адреса кошелька")}
      />
      {caption !== null && (
        <figcaption>
          {caption ?? t("Отсканируйте, чтобы отправить TON на этот адрес")}
        </figcaption>
      )}
    </figure>
  );
}

/**
 * «Подпишите на другом устройстве» (design-system §7, QR): the code on the
 * left; on the right what to sign, the whole `ton://` link monospaced (§9)
 * and the button that copies it. It stands under the button that asked for
 * it. In a narrow block the text goes under the code.
 */
export function SignQr({ link, caption }: { link: string; caption: string }) {
  return (
    <div className="sign-qr">
      <AddressQr value={link} size={160} caption={null} />
      <div>
        <p>{caption}</p>
        <code>{link}</code>
        <CopyButton
          value={link}
          label={t("Скопировать ссылку")}
          className="secondary-button small"
        />
      </div>
    </div>
  );
}
