import { useEffect, useState } from "react";
import { useAction, usePolled } from "./actions";
import Address from "./Address";
import * as api from "./api";
import { SignQr } from "./AddressQr";
import { date } from "./format";
import { t } from "./i18n";
import { RecordPrice } from "./Price";
import { inSight, onSight } from "./visibility";

/** «Было / Стало»: the two addresses of a change on their own lines (§9). */
function Change({
  from,
  to,
  was,
  now,
}: {
  from: string;
  to: string;
  was: string;
  now: string;
}) {
  return (
    <dl className="rows release-change">
      <div className="row">
        <dt>{t("Было")}</dt>
        <dd>
          <Address value={from} what={was} kind="address" />
        </dd>
      </div>
      <div className="row">
        <dt>{t("Стало")}</dt>
        <dd>
          <Address value={to} what={now} kind="address" />
        </dd>
      </div>
    </dl>
  );
}

/** The text of an alarm: its sentence first, addresses as «Было / Стало»
 * lines and the sum as `Price` (§9). */
function alarmText(alarm: api.ReleaseAlarm) {
  switch (alarm.kind) {
    case "publisher":
      return (
        <>
          <strong>{t("Сменился издатель записи.")}</strong>
          <Change
            from={alarm.from}
            to={alarm.to}
            was={t("адрес прежнего издателя")}
            now={t("адрес нового издателя")}
          />
          <p>{t("Если вы этого не ждали, не обновляйте игру.")}</p>
        </>
      );
    case "guardian":
      return (
        <>
          <strong>{t("Сменился запасной кошелёк записи.")}</strong>
          <Change
            from={alarm.from}
            to={alarm.to}
            was={t("адрес прежнего запасного кошелька")}
            now={t("адрес нового запасного кошелька")}
          />
        </>
      );
    case "pendingPrice":
      return (
        <strong>
          {t("Издатель назначил новую цену")}{" "}
          <RecordPrice nano={alarm.price} usd={alarm.priceUsd} />{" "}
          {t("с {date}.", { date: date(alarm.startsAt) })}
        </strong>
      );
    case "invoiceKey":
      return (
        <strong>
          {t(
            "Сменился ключ квитанций: покупки внутри игры теперь подписывает новый ключ.",
          )}
        </strong>
      );
  }
}

/**
 * Release alarms and the guardian's tools of one game
 * (policy §2). The launcher holds no guardian key: freezing and the wizard
 * give links to sign on the guardian's device.
 */
export default function ReleasePanel({ gameKey }: { gameKey: string }) {
  const poll = usePolled(() => api.releaseStatus(gameKey), 3000, {
    deps: [gameKey],
  });
  const view = poll.error ? null : poll.value;
  const { busy, error, run } = useAction();
  const [showFreeze, setShowFreeze] = useState(false);
  const [publisher, setPublisher] = useState("");
  const [manifest, setManifest] = useState("");
  const [wizardLink, setWizardLink] = useState<{
    step: string;
    link: string;
  } | null>(null);

  // When a guardian QR link is open, re-read release status on focus return.
  const waitingGuardian = showFreeze || wizardLink !== null;
  useEffect(() => {
    if (!waitingGuardian) return;
    const check = () => {
      if (inSight()) poll.again();
    };
    window.addEventListener("focus", check);
    const unsight = onSight(check);
    return () => {
      window.removeEventListener("focus", check);
      unsight();
    };
  }, [waitingGuardian]);

  if (!view) return null;
  const choose = (choice: api.ReleaseChoice) =>
    run(async () => {
      poll.set(await api.releaseChoose(gameKey, choice));
    });
  const wizard = (step: api.WizardStep) =>
    run(async () =>
      setWizardLink({
        step: step.step,
        link: await api.releaseGuardianLink(gameKey, step),
      }),
    );
  // The rollback wizard is the publisher's and the guardian's tool: a
  // player sees it only when the record is frozen.
  const guarding = view.mine || view.wizardPublisher !== null || view.frozen;
  const relevant =
    guarding || view.alarms.length > 0 || view.foreignRelease !== null;
  if (!relevant) return null;
  // An alarm lifts the whole block above the title and the columns of the
  // page (game.css): it is never read in the narrow side column.
  const alarmed =
    view.frozen || view.alarms.length > 0 || view.foreignRelease !== null;
  return (
    <section
      className={
        alarmed
          ? "detail-card release-panel alarmed"
          : "detail-card release-panel"
      }
      aria-label={t("Обновления игры")}
    >
      <div className="card-head">
        <h2>{t("Обновления")}</h2>
      </div>
      {view.frozen && (
        <p className="notice bad" role="alert">
          {t(
            "Запись заморожена в TON: новые релизы не включаются. Установленная версия остаётся.",
          )}
        </p>
      )}
      {view.alarms.length > 0 && (
        <div className="release-alarms notice warn" role="alert">
          <ul>
            {view.alarms.map((alarm, i) => (
              <li key={i}>{alarmText(alarm)}</li>
            ))}
          </ul>
          <button
            className="text-button"
            disabled={busy}
            onClick={() => void choose("dismissAlarms")}
          >
            {t("Понятно")}
          </button>
        </div>
      )}
      {view.foreignRelease && (
        <div className="release-alarms notice warn" role="alert">
          <p>
            {t(
              "В записи опубликован релиз, которого нет в журнале ваших публикаций",
            )}
            .
          </p>
          <button
            className="accent-button"
            onClick={() => setShowFreeze((shown) => !shown)}
          >
            {t("Это не вы? Заморозить")}
          </button>
          {showFreeze && view.freezeLink && (
            <SignQr
              link={view.freezeLink}
              caption={t(
                "Откройте ссылку в запасном кошельке (TON Connect или QR) и подпишите заморозку. Его ключа на этом компьютере нет.",
              )}
            />
          )}
        </div>
      )}
      {guarding && (
        <details
          className="release-wizard"
          onToggle={(event) =>
            event.currentTarget.scrollIntoView({ block: "nearest" })
          }
        >
          <summary>{t("Если ключ издателя украли: откат")}</summary>
          <p>
            {t(
              "Если ключ издателя украден: запасной кошелёк замораживает запись и сразу меняет издателя, новый издатель публикует прежний релиз, затем запасной кошелёк размораживает запись. Игроки, успевшие получить вредный релиз, вернутся на прежний кнопкой «Обновить» сразу после разморозки. Каждую ссылку подписывает кошелёк на другом устройстве.",
            )}
          </p>
          <ol>
            <li>
              <label className="field">
                {t("Новый издатель (адрес в цепи 0)")}{" "}
                <input
                  className="mono"
                  value={publisher}
                  onChange={(e) => setPublisher(e.target.value.trim())}
                  placeholder={t("0:… или EQ…")}
                />
              </label>{" "}
              <button
                className="secondary-button"
                disabled={busy || !publisher}
                onClick={() => void wizard({ step: "freeze", publisher })}
              >
                {t("Заморозить и сменить издателя")}
              </button>
            </li>
            <li>
              <label className="field">
                {t("Прежний manifestHash")}{" "}
                <input
                  className="mono"
                  value={manifest || view.installedManifest || ""}
                  onChange={(e) => setManifest(e.target.value.trim())}
                  placeholder={t("64 hex-цифры")}
                />
              </label>{" "}
              <button
                className="secondary-button"
                disabled={busy || !(manifest || view.installedManifest)}
                onClick={() =>
                  void wizard({
                    step: "publish",
                    manifest: manifest || view.installedManifest || "",
                  })
                }
              >
                {t("Публикация прежнего релиза (для нового издателя)")}
              </button>
            </li>
            <li>
              <button
                className="secondary-button"
                disabled={busy || !view.wizardPublisher}
                title={
                  view.wizardPublisher
                    ? undefined
                    : t(
                        "Сначала шаг 1: без смены издателя мастер не размораживает запись",
                      )
                }
                onClick={() => void wizard({ step: "unfreeze" })}
              >
                {t("Разморозить")}
              </button>
            </li>
          </ol>
          {wizardLink && (
            <SignQr
              link={wizardLink.link}
              caption={
                wizardLink.step === "publish"
                  ? t("Подпишите кошельком нового издателя.")
                  : t("Подпишите запасным кошельком.")
              }
            />
          )}
        </details>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
