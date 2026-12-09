import { useEffect, useRef, useState } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import CopyButton from "./CopyButton";
import { day, short } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";
import Price from "./Price";
import { useIncome } from "./useIncome";

const DIGITS = 5;

function clickOutside(event: React.MouseEvent<HTMLDialogElement>) {
  if (event.target !== event.currentTarget) return false;
  const rect = event.currentTarget.getBoundingClientRect();
  return !(
    event.clientX >= rect.left &&
    event.clientX <= rect.right &&
    event.clientY >= rect.top &&
    event.clientY <= rect.bottom
  );
}

function toSlots(raw: string): string[] {
  const padded = raw.slice(0, DIGITS);
  return Array.from({ length: DIGITS }, (_, i) => {
    const ch = padded[i] ?? "";
    return ch >= "0" && ch <= "9" ? ch : "";
  });
}

function packSlots(slots: string[]): string {
  // Preserve positional slots using space placeholders until trimmed on submit,
  // so deleting or editing a middle box never shifts later digits left.
  return slots.some(Boolean) ? slots.map((c) => c || " ").join("") : "";
}

function cleanDigits(raw: string): string {
  return raw.replace(/\D/g, "").slice(0, DIGITS);
}

/** 5-digit PIN box group with fixed positional slots, auto-advance, backspace, arrow keys, and paste. */
function PinDigits({
  value,
  onChange,
  disabled,
  invalid,
  autoFocus = false,
  label,
}: {
  value: string;
  onChange: (next: string) => void;
  disabled?: boolean;
  invalid?: boolean;
  autoFocus?: boolean;
  label: string;
}) {
  const refs = useRef<(HTMLInputElement | null)[]>([]);
  const cells = toSlots(value);

  const writeAt = (index: number, raw: string) => {
    const cleaned = raw.replace(/\D/g, "");
    const next = [...cells];
    if (!cleaned) {
      next[index] = "";
      onChange(packSlots(next));
      return;
    }
    // Typing a new digit into a box that already holds a digit (e.g. cursor
    // placed after the existing digit) replaces just this box and advances.
    if (cleaned.length === 2 && cells[index]) {
      const ch = cleaned[0] === cells[index] ? cleaned[1] : cleaned[0];
      next[index] = ch;
      onChange(packSlots(next));
      refs.current[Math.min(index + 1, DIGITS - 1)]?.focus();
      return;
    }
    let pos = cleaned.length >= DIGITS ? 0 : index;
    for (const ch of cleaned) {
      if (pos >= DIGITS) break;
      next[pos] = ch;
      pos += 1;
    }
    onChange(packSlots(next));
    refs.current[Math.min(pos, DIGITS - 1)]?.focus();
  };

  return (
    <div className="pin-grid" role="group" aria-label={label}>
      {cells.map((digit, i) => (
        <input
          key={i}
          ref={(el) => {
            refs.current[i] = el;
          }}
          className="pin-cell mono"
          type="text"
          inputMode="numeric"
          pattern="[0-9]*"
          maxLength={DIGITS}
          value={digit}
          aria-label={t("Цифра {n} из 5", { n: i + 1 })}
          aria-invalid={invalid || undefined}
          data-filled={Boolean(digit) || undefined}
          disabled={disabled}
          autoFocus={autoFocus && i === 0}
          autoComplete="off"
          onFocus={(event) => event.currentTarget.select()}
          onChange={(event) => writeAt(i, event.target.value)}
          onPaste={(event) => {
            event.preventDefault();
            const pasted = cleanDigits(event.clipboardData.getData("text"));
            if (!pasted) return;
            const next = toSlots(pasted);
            onChange(packSlots(next));
            refs.current[Math.min(pasted.length, DIGITS - 1)]?.focus();
          }}
          onKeyDown={(event) => {
            if (event.key === "Backspace" && !digit && i > 0) {
              event.preventDefault();
              const next = [...cells];
              next[i - 1] = "";
              onChange(packSlots(next));
              refs.current[i - 1]?.focus();
            } else if (event.key === "ArrowLeft" && i > 0) {
              event.preventDefault();
              refs.current[i - 1]?.focus();
            } else if (event.key === "ArrowRight" && i < DIGITS - 1) {
              event.preventDefault();
              refs.current[i + 1]?.focus();
            }
          }}
        />
      ))}
    </div>
  );
}

/**
 * 5-digit PIN-style referral modal (no `[×]` close button — clicking empty
 * space outside the window or pressing Esc skips & downloads on free-game
 * install, or closes when opened from Account).
 */
export default function ReferralDialog({
  gameTitle,
  onDone,
  onCancel,
}: {
  gameTitle?: string | null;
  onDone: (saved: api.ReferralView) => void;
  onCancel: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [code, setCode] = useState("");
  const { busy, error, run, setError } = useAction();

  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => {
      if (element?.open) element.close();
    };
  }, []);

  const digits = cleanDigits(code);
  const ready = digits.length === DIGITS;

  const submit = () => {
    if (!ready || busy) return;
    void run(async () => {
      const saved = await api.setReferral(digits);
      onDone(saved);
    });
  };

  const skip = () => {
    if (busy) return;
    void run(async () => {
      const saved = await api.setReferral(null);
      onDone(saved);
    });
  };

  const dismiss = () => {
    if (busy) return;
    if (gameTitle) skip();
    else onCancel();
  };

  return (
    <dialog
      ref={dialog}
      className="dialog referral-dialog"
      aria-labelledby="referral-title"
      aria-describedby="referral-description"
      onClick={(event) => {
        if (clickOutside(event)) dismiss();
      }}
      onCancel={(event) => {
        event.preventDefault();
        dismiss();
      }}
    >
      <div className="referral-pin-head">
        <span className="orb orb-lg orb-blue" aria-hidden="true">
          <Icon name="sparkles" size={24} />
        </span>
        <span className="referral-rate-pill">{t("10 % от VIP")}</span>
        <h2 id="referral-title">{t("Реферальный код")}</h2>
        <p id="referral-description" className="referral-pin-sub">
          {gameTitle
            ? t("Для «{title}» · 5 цифр пригласившего", { title: gameTitle })
            : t("5 цифр пригласившего · 10 % с вашего VIP из казны")}
        </p>
      </div>
      <form
        className="referral-pin-form"
        onSubmit={(event) => {
          event.preventDefault();
          submit();
        }}
      >
        <PinDigits
          value={code}
          onChange={(next) => {
            setCode(next);
            setError(null);
          }}
          disabled={busy}
          invalid={Boolean(error)}
          autoFocus
          label={t("5 цифр реферального кода")}
        />
        {error && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )}
        <button
          type="submit"
          className="primary-button referral-pin-submit"
          disabled={busy || !ready}
          aria-busy={busy || undefined}
        >
          {busy
            ? t("Ищем код в сети…")
            : gameTitle
              ? t("Применить и скачать")
              : t("Применить")}
        </button>
        <div className="referral-pin-foot">
          {gameTitle && (
            <button
              type="button"
              className="text-button"
              disabled={busy}
              onClick={skip}
            >
              {t("Пропустить")}
            </button>
          )}
          <p className="referral-pin-hint">
            {gameTitle
              ? t("Клик вне окна — пропустить")
              : t("Клик вне окна — закрыть")}
          </p>
        </div>
      </form>
    </dialog>
  );
}

/**
 * «Кабинет рефералки» in «Аккаунт → Кошелёк»: own random/editable 5-digit
 * code synced over DODGED iroh, live TON referral earnings, inviter info, and
 * payout history.
 */
export function ReferralCabinetDialog({
  address,
  ownCode,
  publishedPeers = 0,
  referralCode,
  referralInviter,
  onSaved,
  onEnterCode,
  onClose,
}: {
  address: string;
  ownCode: string | null;
  publishedPeers?: number;
  referralCode: string | null;
  referralInviter: string | null;
  onSaved: (saved: api.ReferralView) => void;
  onEnterCode?: () => void;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const income = useIncome(address);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(ownCode ?? "");
  const { busy, error, run, setError } = useAction();

  useEffect(() => {
    const element = dialog.current;
    if (element && !element.open) element.showModal();
    return () => {
      if (element?.open) element.close();
    };
  }, []);

  const refPayouts = (income?.payouts ?? []).filter(
    (p) => p.gameId === 0 && p.group === "curator",
  );
  const totalEarned = refPayouts.reduce((sum, p) => sum + BigInt(p.amount), 0n);

  const draftDigits = cleanDigits(draft);
  const saveOwnCode = () => {
    if (draftDigits.length !== DIGITS || busy) return;
    void run(async () => {
      const saved = await api.setOwnReferralCode(draftDigits);
      onSaved(saved);
      setEditing(false);
    });
  };

  return (
    <dialog
      ref={dialog}
      className="dialog referral-cabinet"
      aria-labelledby="referral-cabinet-title"
      onClick={(event) => {
        if (!busy && clickOutside(event)) onClose();
      }}
      onCancel={(event) => {
        event.preventDefault();
        if (!busy) onClose();
      }}
    >
      <button
        type="button"
        className="round-button small dialog-close"
        aria-label={t("Закрыть")}
        disabled={busy}
        onClick={onClose}
      >
        <Icon name="close" size={16} />
      </button>
      <h2 id="referral-cabinet-title">{t("Кабинет рефералки")}</h2>
      <p>
        {t("10 % с оплат VIP приглашённых друзей (из казны, раз в 30 дней).")}
      </p>

      <div
        className="metrics referral-cabinet-stats"
        aria-label={t("Сводка рефералки")}
      >
        <div className="metric small">
          <strong>
            {totalEarned > 0n ? <Price nano={String(totalEarned)} /> : "0"}
          </strong>
          <span>{t("Заработано")}</span>
        </div>
        <div className="metric small">
          <strong className="tabular">{refPayouts.length}</strong>
          <span>{t("Выплат")}</span>
        </div>
        <div className="metric small">
          <strong className="tabular">10 %</strong>
          <span>{t("С каждой VIP")}</span>
        </div>
      </div>

      <section
        className="referral-code-card"
        aria-label={t("Ваш реферальный код")}
      >
        <div className="referral-code-top">
          <span className="referral-code-label">{t("Ваш код")}</span>
          <span className="field-note">
            {publishedPeers > 0
              ? t("Сеть DODGED (iroh) · узлов: {n}", { n: publishedPeers })
              : t("Хранится в сети DODGED (iroh)")}
          </span>
        </div>
        {editing ? (
          <form
            className="referral-edit-form"
            onSubmit={(event) => {
              event.preventDefault();
              saveOwnCode();
            }}
          >
            <PinDigits
              value={draft}
              onChange={(next) => {
                setDraft(next);
                setError(null);
              }}
              disabled={busy}
              invalid={Boolean(error)}
              autoFocus
              label={t("Новый 5-значный код")}
            />
            {error && (
              <p className="notice bad" role="alert">
                {error}
              </p>
            )}
            <div className="referral-code-actions">
              <button
                type="submit"
                className="primary-button small"
                disabled={busy || draftDigits.length !== DIGITS}
                aria-busy={busy || undefined}
              >
                {busy ? t("Сохраняем…") : t("Сохранить")}
              </button>
              <button
                type="button"
                className="secondary-button small"
                disabled={busy}
                onClick={() => {
                  setEditing(false);
                  setError(null);
                }}
              >
                {t("Отмена")}
              </button>
            </div>
          </form>
        ) : (
          <>
            <div className="referral-code-digits" aria-label={ownCode ?? "—"}>
              {(ownCode ?? "-----").split("").map((ch, i) => (
                <span className="referral-digit" key={i}>
                  {ch}
                </span>
              ))}
            </div>
            <div className="referral-code-actions">
              {ownCode && (
                <CopyButton
                  value={ownCode}
                  label={t("Скопировать код")}
                  className="primary-button small"
                />
              )}
              <button
                type="button"
                className="secondary-button small"
                onClick={() => {
                  setDraft(ownCode ?? "");
                  setError(null);
                  setEditing(true);
                }}
              >
                {t("Изменить код")}
              </button>
            </div>
          </>
        )}
      </section>

      <dl className="rows">
        <div className="row">
          <dt>{t("Кто вас пригласил")}</dt>
          <dd className="referral-inviter-row">
            {referralCode || referralInviter ? (
              <span
                className="referral-inviter-tag"
                title={referralInviter ?? undefined}
              >
                <span className="mono">
                  {referralCode
                    ? t("Код {code}", { code: referralCode })
                    : short(referralInviter!, 6, 5)}
                </span>
                <span className="field-note">· {t("10 % от VIP")}</span>
              </span>
            ) : (
              <>
                <span>{t("не указан")}</span>
                {onEnterCode && (
                  <button
                    type="button"
                    className="text-button"
                    onClick={() => {
                      onClose();
                      onEnterCode();
                    }}
                  >
                    {t("Ввести код")}
                  </button>
                )}
              </>
            )}
          </dd>
        </div>
      </dl>

      <h3 className="referral-payouts-head">{t("Реферальные выплаты")}</h3>
      {refPayouts.length > 0 ? (
        <ul className="referral-payouts" aria-label={t("Реферальные выплаты")}>
          {refPayouts.slice(0, 10).map((payout, idx) => (
            <li key={idx}>
              <span>
                {day(payout.at)} · {t("Реферал VIP")}
              </span>
              <Price nano={payout.amount} />
            </li>
          ))}
        </ul>
      ) : (
        <p className="field-note">{t("Выплат пока не было")}.</p>
      )}
    </dialog>
  );
}
