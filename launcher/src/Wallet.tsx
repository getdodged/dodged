import type { ReactNode } from "react";
import { t } from "./i18n";
import { useRpc } from "./rpcCache";
import Price from "./Price";
import { useEffect, useRef, useState } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import Address from "./Address";
import CopyButton from "./CopyButton";
import Icon from "./Icon";
import AddressQr from "./AddressQr";
import { BuyGramDialog } from "./BuyTonLinks";
import { ReferralCabinetDialog } from "./ReferralDialog";
import { date, gramShort, short } from "./format";
import type {
  BackupChallenge,
  WalletBalance,
  WalletStatus,
  WalletVersion,
} from "./api";

export default function Wallet({
  onReady,
  onAccountChange,
  gameProcessAlive = false,
  vip,
  profile,
  entry = false,
  ownReferralCode = null,
  referralPublishedPeers = 0,
  referralCode = null,
  referralInviter = null,
  onReferralSaved,
  onOpenReferral,
}: {
  /** The button «VIP» of the wallet card. */
  vip?: ReactNode;
  /** «Игровой профиль»: the column beside the wallet card. */
  profile?: ReactNode;
  onReady: (wallet?: WalletStatus) => void;
  onAccountChange: (wallet: WalletStatus) => void;
  /** A preparation or a game runs: no seed-phrase screen opens (policy §1). */
  gameProcessAlive?: boolean;
  /** The first entry: after the backup its last step leads to the games. */
  entry?: boolean;
  /** This account's own 5-digit referral code. */
  ownReferralCode?: string | null;
  /** DODGED iroh nodes storing the latest publish of `ownReferralCode`. */
  referralPublishedPeers?: number;
  /** Bound inviter's 5-digit code, if any. */
  referralCode?: string | null;
  /** Bound inviter's resolved friendly TON address, if any. */
  referralInviter?: string | null;
  /** Called when own referral code is changed inside the cabinet. */
  onReferralSaved?: (saved: api.ReferralView) => void;
  /** Opens the referral dialog to bind a code manually while unset. */
  onOpenReferral?: () => void;
}) {
  const [wallet, setWallet] = useState<WalletStatus | null>(null);
  const [mode, setMode] = useState<"create" | "import" | null>(null);
  const [version, setVersion] = useState<WalletVersion>("v5r1");
  const [scheme, setScheme] = useState<"auto" | "bip39" | "ton">("auto");
  const [phrase, setPhrase] = useState("");
  const [revealed, setRevealed] = useState<string | null>(null);
  const [challenge, setChallenge] = useState<BackupChallenge | null>(null);
  const [answers, setAnswers] = useState(["", "", ""]);
  // The words were checked and did not match: the fields stay as typed.
  const [wrongAnswers, setWrongAnswers] = useState(false);
  const [step, setStep] = useState<"unlock" | "seed" | "quiz">("unlock");
  const [buyOpen, setBuyOpen] = useState(false);
  const [referralCabinetOpen, setReferralCabinetOpen] = useState(false);
  const { busy, error, run, setError } = useAction();
  const [loading, setLoading] = useState(true);
  const [statusFailed, setStatusFailed] = useState(false);
  const focused = useRef(document.hasFocus());
  const mounted = useRef(true);
  const revealGeneration = useRef(0);
  const exportPending = useRef(false);
  const seedCount = wallet?.wordCount ?? 12;
  const needsBackup = Boolean(
    wallet?.exists && wallet.authenticated && !wallet.backupConfirmed,
  );
  // The account is open and its backup is confirmed: the page shows the wallet.
  // The balance reads itself: at once, again every half minute, when the
  // window gets the focus; the last answer shows while a new one comes.
  const rpcBalance = useRpc<WalletBalance>(
    api.desktop && wallet?.exists && wallet.authenticated
      ? `wallet:balance:${wallet.address ?? ""}`
      : null,
    () => api.walletBalance(),
    { ttl: 20_000, focusTtl: 8_000, poll: 30_000 },
  );
  const balance = rpcBalance.value ?? null;
  const balanceStale = Boolean(balance && rpcBalance.error);
  const balanceFailure = rpcBalance.error;
  const ready = Boolean(
    !loading && wallet?.exists && wallet.authenticated && !needsBackup,
  );
  const conceal = () => {
    revealGeneration.current += 1;
    setRevealed(null);
  };

  useEffect(() => {
    if (wallet) onAccountChange(wallet);
  }, [wallet, onAccountChange]);

  // The account is read at the start and again by «Повторить».
  const load = () => {
    setLoading(true);
    setStatusFailed(false);
    api
      .walletStatus()
      .then((value) => {
        if (mounted.current) setWallet(value);
      })
      .catch(() => {
        if (mounted.current) setStatusFailed(true);
      })
      .finally(() => {
        if (mounted.current) setLoading(false);
      });
  };
  useEffect(() => {
    mounted.current = true;
    if (!api.desktop) {
      setLoading(false);
      return;
    }
    load();
    return () => {
      mounted.current = false;
      revealGeneration.current += 1;
    };
  }, []);

  useEffect(() => {
    const hide = (invalidate = true) => {
      focused.current = false;
      // wallet_export waits for our native confirmation, which takes focus.
      // It can return words only after approval. Hiding/unmounting still
      // invalidates the request; an ordinary blur always conceals visible words.
      if (invalidate || !exportPending.current) conceal();
      else setRevealed(null);
      setPhrase("");
      setAnswers(["", "", ""]);
    };
    const blur = () => hide(false);
    const focus = () => {
      focused.current = true;
    };
    const visibility = () => {
      if (document.visibilityState === "hidden") hide();
    };
    window.addEventListener("blur", blur);
    window.addEventListener("focus", focus);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      window.removeEventListener("blur", blur);
      window.removeEventListener("focus", focus);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, []);
  useEffect(() => {
    const timeout = revealed ? setTimeout(conceal, 60_000) : undefined;
    return () => clearTimeout(timeout);
  }, [revealed]);
  useEffect(() => {
    // A game started: hide the phrase and what was typed at once.
    if (!gameProcessAlive) return;
    conceal();
    setPhrase("");
    setAnswers(["", "", ""]);
  }, [gameProcessAlive]);
  const seedClosed = gameProcessAlive && (
    <section className="notice warn seed-closed" role="status">
      <h2>{t("Закройте игру")}</h2>
      <p>
        {t(
          "Пока запущена игра или её подготовка, экраны создания, импорта и показа seed-фразы не открываются: игра не должна видеть фразу.",
        )}
      </p>
    </section>
  );

  async function showSeed(
    pending: boolean,
    generation = revealGeneration.current,
  ) {
    if (
      !mounted.current ||
      !focused.current ||
      generation !== revealGeneration.current
    )
      return;
    const nextChallenge = pending ? await api.walletBeginBackup() : null;
    if (
      !mounted.current ||
      !focused.current ||
      generation !== revealGeneration.current
    )
      return;
    let words: string;
    exportPending.current = true;
    try {
      words = await api.walletExport();
    } finally {
      exportPending.current = false;
    }
    if (
      !mounted.current ||
      !focused.current ||
      document.visibilityState !== "visible" ||
      generation !== revealGeneration.current
    )
      return;
    setChallenge(nextChallenge);
    setRevealed(words);
    setStep("seed");
  }

  async function quickCreate() {
    if (busy || !api.desktop) return;
    const generation = revealGeneration.current;
    await run(async () => {
      const next = await api.walletCreate("v5r1");
      if (!mounted.current) return;
      setWallet(next);
      if (!next.backupConfirmed) await showSeed(true, generation);
    });
  }

  async function save() {
    if (!mode || busy) return;
    const generation = revealGeneration.current;
    await run(async () => {
      const next =
        mode === "create"
          ? await api.walletCreate(version)
          : await api.walletImport(
              phrase,
              version,
              scheme === "auto" ? null : scheme,
            );
      if (!mounted.current) return;
      setWallet(next);
      if (!next.backupConfirmed) {
        await showSeed(true, generation);
      } else if (entry) {
        onAccountChange(next);
        onReady(next);
      }
    });
    setPhrase("");
  }

  const pastePhrase = () => {
    const generation = revealGeneration.current;
    return run(async () => {
      const pasted = await api.walletPastePhrase();
      if (
        mounted.current &&
        focused.current &&
        generation === revealGeneration.current
      )
        setPhrase(pasted);
    });
  };

  const reveal = () => run(() => showSeed(needsBackup));

  async function confirm() {
    if (!challenge) return;
    let confirmed: WalletStatus | null = null;
    const done = await run(async () => {
      const next = await api.walletConfirmBackup(
        challenge.challengeId,
        answers,
      );
      confirmed = next;
      setWallet(next);
      setChallenge(null);
      setRevealed(null);
      setStep("unlock");
    });
    setWrongAnswers(!done);
    if (done) {
      setAnswers(["", "", ""]);
      const settled = confirmed as WalletStatus | null;
      if (entry && settled?.backupConfirmed) {
        onAccountChange(settled);
        onReady(settled);
      }
    }
  }

  // «Экспорт seed-фразы» asks once in main (`wallet_export`) and shows the
  // words in a modal; Esc, the cross and «Скрыть фразу» close it and hide them.
  const seedDialog = useRef<HTMLDialogElement>(null);
  const seedOpen = Boolean(ready && !gameProcessAlive && revealed);
  useEffect(() => {
    const element = seedDialog.current;
    if (!seedOpen || !element) return;
    element.showModal();
    return () => element.close();
  }, [seedOpen]);
  const closeSeed = () => {
    conceal();
  };

  const seedGrid = revealed && (
    <ol className="seed-grid" aria-label={t("Seed-фраза")}>
      {revealed.split(/\s+/).map((word, index) => (
        <li key={index}>
          <span>{index + 1}</span>
          {word}
        </li>
      ))}
    </ol>
  );

  const login = !loading && !statusFailed && !wallet?.exists;
  const locked = Boolean(!loading && wallet?.exists && !wallet.authenticated);
  // The last step of the first entry: the backup is confirmed.
  const finished = entry && ready;
  const quiz = needsBackup && step === "quiz" && challenge !== null;
  // The steps of the first entry: 1 — the account, 2 — saving the phrase,
  // 3 — checking it; 4 — all three are done.
  const stepNow = login ? 1 : needsBackup ? (quiz ? 3 : 2) : finished ? 4 : 0;
  const title = login
    ? mode === "create"
      ? t("Новый аккаунт")
      : mode === "import"
        ? t("Вход по seed-фразе")
        : t("Вход в DODGED")
    : needsBackup
      ? quiz
        ? t("Проверьте сохранённую фразу")
        : t("Сохраните {n} слов по порядку", { n: seedCount })
      : finished
        ? t("Аккаунт готов")
        : t("Аккаунт");
  // The screen title: the first word is bold, the rest is thin.
  const [titleLead, ...titleRest] = title.split(" ");
  // The refusal of the last press: in the card of that action, over its
  // buttons.
  const failure = error && (
    <p className="notice bad" role="alert">
      {error}
    </p>
  );
  const retry = (
    <div className="actions">
      <button className="secondary-button" onClick={load}>
        {t("Повторить")}
      </button>
    </div>
  );

  return (
    <div className={`wallet-page ${stepNow ? "entry-flow" : ""}`}>
      {stepNow > 0 && (
        <ol className="wizard-steps" aria-label={t("Шаги входа")}>
          {[t("Аккаунт"), t("Сохранение"), t("Проверка")].map(
            (label, index) => (
              <li
                key={label}
                className={
                  index + 1 < stepNow
                    ? "complete"
                    : index + 1 === stepNow
                      ? "current"
                      : ""
                }
                aria-current={index + 1 === stepNow ? "step" : undefined}
              >
                <span className="wizard-step-number">{index + 1}</span>
                {label}
              </li>
            ),
          )}
        </ol>
      )}
      {login && mode !== null && (
        <button
          className="text-button entry-back"
          type="button"
          disabled={busy}
          onClick={() => {
            setMode(null);
            setPhrase("");
            setError(null);
          }}
        >
          <Icon name="back" size={16} /> {t("Назад к выбору")}
        </button>
      )}
      <div className="page-head">
        <div className="page-title">
          <h1>
            {titleLead}
            {titleRest.length > 0 && (
              <>
                {" "}
                <span className="thin">{titleRest.join(" ")}</span>
              </>
            )}
          </h1>
        </div>
      </div>
      {!api.desktop && (
        <p className="subtle-copy">
          {t("Аккаунт доступен в приложении DODGED для Windows.")}
        </p>
      )}
      {loading ? (
        // The grid of the ready account: a block of the height of the wallet
        // card and an empty glass where the backup card stands, so the page
        // does not jump when the account opens.
        <div className="page-columns">
          <div className="page-column">
            <section className="detail-card wallet-loading" aria-busy="true">
              <div className="progress-track" aria-hidden="true">
                <div className="indeterminate" />
              </div>
              <p role="status">{t("Открываем аккаунт…")}</p>
            </section>
          </div>
          <div className="page-column" aria-hidden="true">
            <section className="detail-card wallet-loading" />
          </div>
        </div>
      ) : statusFailed ? (
        <section className="detail-card">
          <div className="notice bad" role="alert">
            <h2>{t("Не удалось открыть аккаунт")}</h2>
            <p>
              {t(
                "Существующие файлы сохранены. Перезапустите DODGED в той учётной записи Windows, в которой был создан кошелёк.",
              )}
            </p>
          </div>
          {retry}
        </section>
      ) : locked ? (
        <section className="detail-card">
          <div className="notice bad" role="alert">
            <h2>{t("Аккаунт недоступен")}</h2>
            <p>
              {t(
                "Не удалось открыть локальный файл. Используйте ту учётную запись Windows, в которой вы создали кошелёк. Исходный файл сохранён.",
              )}
            </p>
          </div>
          {retry}
        </section>
      ) : needsBackup && seedClosed ? (
        <section className="detail-card">{seedClosed}</section>
      ) : needsBackup ? (
        <section className="detail-card wallet-onboarding" key={step}>
          {quiz && challenge ? (
            <form
              className="wallet-form"
              onSubmit={(event) => {
                event.preventDefault();
                void confirm();
              }}
            >
              <p>
                {t(
                  "Введите три слова из вашей записи. Полная фраза уже скрыта.",
                )}
              </p>
              <div className="backup-answers">
                {challenge.positions.map((position, index) => (
                  <label className="field" key={position}>
                    {t("Слово №{n}", { n: position })}
                    <input
                      className="mono"
                      value={answers[index]}
                      onChange={(event) => {
                        setWrongAnswers(false);
                        setAnswers((current) =>
                          current.map((value, i) =>
                            i === index ? event.target.value : value,
                          ),
                        );
                      }}
                      aria-invalid={wrongAnswers || undefined}
                      autoComplete="off"
                      autoCorrect="off"
                      autoCapitalize="none"
                      spellCheck={false}
                      maxLength={32}
                      required
                      disabled={busy}
                    />
                  </label>
                ))}
              </div>
              {failure}
              <div className="actions">
                <button
                  className="text-button"
                  type="button"
                  disabled={busy}
                  onClick={() => {
                    setStep("unlock");
                    setChallenge(null);
                    setAnswers(["", "", ""]);
                    setWrongAnswers(false);
                    setError(null);
                  }}
                >
                  {t("Показать фразу заново")}
                </button>
                <button
                  className="primary-button"
                  disabled={busy}
                  aria-busy={busy || undefined}
                >
                  {busy ? t("Проверяем…") : t("Подтвердить резервную копию")}
                </button>
              </div>
            </form>
          ) : (
            <>
              {revealed ? (
                <>
                  {seedGrid}
                  <p className="field-note">
                    {t(
                      "Эта фраза восстанавливает доступ к кошельку. Запишите её и храните отдельно. Никому не сообщайте слова.",
                    )}{" "}
                    {t(
                      "Фраза скроется через минуту или при переключении окна.",
                    )}
                  </p>
                  {failure}
                  <div className="actions">
                    <button
                      className="primary-button"
                      disabled={busy}
                      onClick={() => {
                        conceal();
                        setStep("quiz");
                        setError(null);
                      }}
                    >
                      {t("Я записал фразу · Проверить")}
                    </button>
                  </div>
                </>
              ) : (
                <form
                  className="wallet-form"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void reveal();
                  }}
                >
                  <p className="field-note">
                    {t(
                      "Настройка сохранена на этом устройстве. Покажите фразу, чтобы продолжить резервное копирование.",
                    )}
                  </p>
                  {failure}
                  <div className="actions">
                    <button
                      className="primary-button"
                      disabled={busy}
                      aria-busy={busy || undefined}
                    >
                      {busy ? t("Открываем…") : t("Показать seed-фразу")}
                    </button>
                  </div>
                </form>
              )}
            </>
          )}
        </section>
      ) : finished && wallet ? (
        <section className="detail-card">
          <div className="notice good" role="status">
            <h2>{t("Резервная копия подтверждена")}</h2>
          </div>
          {wallet.address && (
            <dl className="rows">
              <div className="row">
                <dt>{t("Адрес TON")}</dt>
                <dd>
                  <Address
                    value={wallet.address}
                    what={t("адрес аккаунта")}
                    kind="address"
                  />
                </dd>
              </div>
            </dl>
          )}
          <div className="actions">
            <button
              className="primary-button large"
              onClick={() => onReady(wallet)}
            >
              {t("Перейти к играм")}
            </button>
          </div>
        </section>
      ) : ready && wallet ? (
        // The wallet card and the profile beside it, 2 : 1; the phrase is
        // shown in its own modal.
        <div className={profile ? "page-columns" : ""}>
          <div className="page-column">
            <section className="detail-card wallet-card">
              <div className="card-head">
                <h2>
                  <img className="ton-logo" src="/brand/ton.svg" alt="" />
                  {t("Кошелёк")}
                </h2>
                <div className="wallet-head-actions">
                  {wallet.address && (
                    <button
                      type="button"
                      className="secondary-button small vip-button"
                      aria-haspopup="dialog"
                      onClick={() => setReferralCabinetOpen(true)}
                    >
                      {t("Рефералка")}
                      <span aria-hidden="true">›</span>
                    </button>
                  )}
                  {vip}
                </div>
              </div>
              {/* Body: the balance, the address and the actions on the left,
                  the QR to top up on the right — always on view (owner
                  15.11: «в аккаунте нет QR-кода для пополнения»). */}
              <div className="wallet-body">
                <div className="wallet-main">
                  <div className="wallet-balance">
                    <div className="wallet-amount">
                      {balance ? (
                        <Price
                          nano={balance.balance}
                          text={gramShort(balance.balance)}
                          className="big"
                        />
                      ) : (
                        <span className="price big">—</span>
                      )}
                    </div>
                    <p className="wallet-balance-caption">
                      {balance
                        ? date(balance.checkedAt)
                        : rpcBalance.loading
                          ? t("Проверяем баланс…")
                          : t("Баланс ещё не запрашивался")}
                    </p>
                    {balance && balanceStale && (
                      <p className="notice warn" role="status">
                        {t("Не удалось обновить: показан прежний баланс.")}
                      </p>
                    )}
                    {!balance && balanceFailure && (
                      <p className="notice bad" role="alert">
                        {balanceFailure}
                      </p>
                    )}
                  </div>
                  {wallet.address && (
                    <div className="wallet-address">
                      <Address
                        value={wallet.address}
                        what={t("адрес аккаунта")}
                        kind="address"
                        full
                      />
                    </div>
                  )}
                  <div className="wallet-actions">
                    {wallet.address && (
                      <button
                        className="primary-button small"
                        aria-haspopup="dialog"
                        onClick={() => setBuyOpen(true)}
                      >
                        {t("Купить GRAM")}
                      </button>
                    )}
                    <button
                      className="secondary-button small"
                      aria-haspopup="dialog"
                      disabled={busy || gameProcessAlive}
                      onClick={() => {
                        setError(null);
                        void reveal();
                      }}
                    >
                      {busy ? t("Открываем…") : t("Экспорт seed-фразы")}
                    </button>
                  </div>
                  {wallet.address && (
                    <div className="wallet-referral">
                      {ownReferralCode && (
                        <CopyButton
                          value={ownReferralCode}
                          label={t("Код {code}", { code: ownReferralCode })}
                          className="secondary-button small mono"
                        />
                      )}
                      <span className="field-note">
                        {referralCode || referralInviter
                          ? t("Пригласивший: {who} · 10 % от VIP", {
                              who: referralCode
                                ? referralCode
                                : short(referralInviter!, 6, 5),
                            })
                          : t("10 % от VIP друзей")}
                      </span>
                    </div>
                  )}
                </div>
                {wallet.address && (
                  <AddressQr
                    value={wallet.address}
                    size={112}
                    caption={t("Пополнить: отсканируйте")}
                  />
                )}
              </div>
              {seedClosed}
              {!seedOpen && failure}
            </section>
            {buyOpen && wallet.address && (
              <BuyGramDialog
                address={wallet.address}
                onClose={() => setBuyOpen(false)}
              />
            )}
            {referralCabinetOpen && wallet.address && (
              <ReferralCabinetDialog
                address={wallet.address}
                ownCode={ownReferralCode}
                publishedPeers={referralPublishedPeers}
                referralCode={referralCode}
                referralInviter={referralInviter}
                onSaved={(saved) => onReferralSaved?.(saved)}
                onEnterCode={onOpenReferral}
                onClose={() => setReferralCabinetOpen(false)}
              />
            )}
            {seedOpen && revealed && (
              <dialog
                ref={seedDialog}
                className="dialog seed-dialog"
                aria-labelledby="seed-title"
                onCancel={(event) => {
                  event.preventDefault();
                  if (!busy) closeSeed();
                }}
              >
                <button
                  className="round-button small dialog-close"
                  aria-label={t("Закрыть")}
                  disabled={busy}
                  onClick={closeSeed}
                >
                  <Icon name="close" size={16} />
                </button>
                <h2 id="seed-title">{t("Экспорт seed-фразы")}</h2>
                <p className="notice warn">
                  {t(
                    "Не передавайте эту фразу другим людям. Она скроется через минуту или при переключении окна.",
                  )}
                </p>
                {seedGrid}
                <p className="field-note">
                  {t("{n} слов", { n: seedCount })} ·{" "}
                  {wallet.mnemonicScheme === "ton"
                    ? "TON mnemonic"
                    : "BIP39"}{" "}
                  · {wallet.version?.toUpperCase()}
                  {wallet.derivationPath && (
                    <>
                      {" "}
                      · <code>{wallet.derivationPath}</code>
                    </>
                  )}
                </p>
                <div className="actions">
                  <button className="secondary-button" onClick={closeSeed}>
                    {t("Скрыть фразу")}
                  </button>
                </div>
              </dialog>
            )}
          </div>
          {profile && <div className="page-column">{profile}</div>}
        </div>
      ) : seedClosed ? (
        <section className="detail-card">{seedClosed}</section>
      ) : mode === null ? (
        <section
          className="detail-card account-options"
          aria-label={t("Выбор аккаунта")}
        >
          <button
            className="account-option"
            aria-label={t("Создать аккаунт")}
            disabled={busy || !api.desktop}
            aria-busy={busy || undefined}
            onClick={() => void quickCreate()}
          >
            <span className="orb orb-lg orb-blue" aria-hidden="true">
              <Icon name="sparkles" size={24} />
            </span>
            <span className="account-option-text">
              <strong>
                {busy ? t("Подготавливаем аккаунт…") : t("Создать аккаунт")}
              </strong>
              <small>{t("Новый адрес TON и seed-фраза из 12 слов.")}</small>
            </span>
            <Icon name="arrow" size={18} />
          </button>
          <button
            className="account-option"
            aria-label={t("Импортировать аккаунт")}
            disabled={busy}
            onClick={() => {
              setError(null);
              setMode("import");
            }}
          >
            <span className="orb orb-lg orb-rose" aria-hidden="true">
              <Icon name="key" size={24} />
            </span>
            <span className="account-option-text">
              <strong>{t("Импортировать аккаунт")}</strong>
              <small>{t("Войти с существующей seed-фразой.")}</small>
            </span>
            <Icon name="arrow" size={18} />
          </button>
          {failure}
        </section>
      ) : (
        <section className="detail-card">
          <form
            className="wallet-form"
            onSubmit={(event) => {
              event.preventDefault();
              void save();
            }}
          >
            {mode === "import" && (
              <div className="field">
                <label htmlFor="wallet-phrase">
                  {t("Seed-фраза · 12 английских слов")}
                </label>
                <textarea
                  id="wallet-phrase"
                  className="mono"
                  value={phrase}
                  onChange={(event) => {
                    setPhrase(event.target.value);
                    setError(null);
                  }}
                  onPaste={(event) => {
                    event.preventDefault();
                    const pasted = event.clipboardData
                      .getData("text")
                      .trim()
                      .replace(/\s+/g, " ")
                      .toLowerCase();
                    if (pasted.length > 512) {
                      setError(
                        t("Скопируйте только seed-фразу из 12 или 24 слов."),
                      );
                      return;
                    }
                    setError(null);
                    setPhrase(pasted);
                  }}
                  aria-invalid={Boolean(error) || undefined}
                  spellCheck={false}
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="none"
                  maxLength={512}
                  rows={3}
                  required
                  disabled={busy}
                />
                <div className="phrase-paste">
                  <button
                    className="secondary-button small"
                    type="button"
                    disabled={busy || !api.desktop}
                    onClick={() => void pastePhrase()}
                  >
                    <Icon name="paste" size={16} /> {t("Вставить фразу")}
                  </button>
                  <span className="field-note">{t("или Ctrl+V")}</span>
                </div>
              </div>
            )}
            <details>
              <summary>{t("Расширенные настройки")}</summary>
              <div className="wallet-advanced">
                <label className="field">
                  {t("Версия контракта")}
                  <select
                    value={version}
                    onChange={(event) =>
                      setVersion(event.target.value as WalletVersion)
                    }
                    disabled={busy}
                  >
                    <option value="v5r1">{t("V5R1 · по умолчанию")}</option>
                    <option value="v4r2">V4R2</option>
                  </select>
                </label>
                {mode === "import" && (
                  <label className="field">
                    {t("Формат фразы")}
                    <select
                      value={scheme}
                      onChange={(event) =>
                        setScheme(event.target.value as typeof scheme)
                      }
                      disabled={busy}
                    >
                      <option value="auto">
                        {t("Определить автоматически")}
                      </option>
                      <option value="bip39">
                        {t("BIP39 · 12 или 24 слова")}
                      </option>
                      <option value="ton">
                        {t("TON mnemonic · 24 слова")}
                      </option>
                    </select>
                  </label>
                )}
              </div>
            </details>
            <p className="field-note">
              {t(
                "Сохраните фразу отдельно: при потере компьютера она восстановит ваш аккаунт. DODGED не хранит её на сервере и не сможет восстановить за вас.",
              )}
            </p>
            {failure}
            <div className="actions">
              <button
                className="primary-button"
                disabled={busy || !api.desktop}
                aria-busy={busy || undefined}
              >
                {busy
                  ? t("Подготавливаем аккаунт…")
                  : mode === "create"
                    ? t("Создать и показать фразу")
                    : t("Импортировать")}
              </button>
            </div>
          </form>
        </section>
      )}
    </div>
  );
}
