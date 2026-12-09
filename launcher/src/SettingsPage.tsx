import { useEffect, useState, type ReactNode } from "react";
import * as api from "./api";
import { useAction } from "./actions";
import type { ViewState } from "./api";
import HelpTip from "./HelpTip";
import Icon from "./Icon";
import PaymentSettings from "./PaymentSettings";
import Select from "./Select";
import { t } from "./i18n";
import { LangSwitch, ThemeSwitch } from "./Dock";
import { formatBytes, pct, short } from "./format";
import type { Preferences, Sharing } from "./state";
import { useContents } from "./useContents";
import { EARLY_BUILD } from "./channel";

/**
 * Privacy facts & practical recommendations shown both in Settings
 * (`#settings-privacy`) and inside the Publish wizard disclosure.
 */
export const PRIVACY_RECOMMENDATIONS = [
  {
    title: "Файлы и сеть P2P",
    note: "В файлах релиза и в сети P2P (iroh, DHT) нет имени ПК, имени пользователя, локальных путей, EXIF и истории, кто выложил файлы первым. Записи раздачи в DHT и на открытых узлах исчезают примерно через 30 минут после остановки.",
  },
  {
    title: "Кошелёк раздающего и IP",
    note: "По умолчанию кошелёк раздающего не задан. Если указать основной кошелёк аккаунта, пиры при раздаче смогут связать ваш IP с этим адресом — используйте отдельный публичный кошелёк или оставьте поле пустым.",
  },
  {
    title: "Первая публикация релиза",
    note: "В блокчейне TON навсегда публичны кошелёк издателя, хеш релиза и дата публикации. Чтобы не связывать домашний IP с кошельком, первую публикацию и первичную раздачу лучше делать с VPS (dodged-seed) или под VPN.",
  },
  {
    title: "Файлы вашей сборки",
    note: "Упаковщик кладёт файлы игры побайтово как есть: перед публикацией уберите из папки .pdb, логи и файлы с отладочными путями сборки.",
  },
] as const;

/** A section of the page: a card with its heading (an entry of the
 * contents) and rows. */
export function Section({
  id,
  title,
  children,
}: {
  id: string;
  title: string;
  children: ReactNode;
}) {
  return (
    <section className="detail-card settings-card">
      <div className="card-head">
        <h2 id={id}>{title}</h2>
      </div>
      {children}
    </section>
  );
}

/** A row «name / one quiet line — control on the right». */
function Row({
  title,
  help,
  note,
  children,
  under,
}: {
  title: string;
  help?: ReactNode;
  note?: ReactNode;
  children?: ReactNode;
  /** A notice of the row: a full-width line under the name and the control,
   * so the control stays level with the name. */
  under?: ReactNode;
}) {
  return (
    <div className="row">
      <div>
        {help ? (
          <span className="head-title">
            <h3>{title}</h3>
            {help}
          </span>
        ) : (
          <h3>{title}</h3>
        )}
        {note && <p>{note}</p>}
      </div>
      {children}
      {under && <div className="row-under">{under}</div>}
    </div>
  );
}

/**
 * The page «Настройки»: the contents on the left and every section in a row
 * on the right — language, folders, network (own DHT nodes and relays under
 * «Дополнительно»), payments, privacy and the build.
 */
export default function SettingsPage({
  view,
  sharing,
  preferences,
  accountAddress,
  onToggleSharing,
  onOpenFolder,
}: {
  view: ViewState;
  sharing: Sharing;
  preferences: Preferences;
  /** The active account's TON address, for 1-click seeder wallet opt-in. */
  accountAddress?: string;
  /** The switch «Раздавать игры». */
  onToggleSharing: () => void;
  onOpenFolder: (kind: "library" | "saves" | "licenses") => void;
}) {
  const { sections, entries, current, pick } = useContents();
  const downloadLimit = preferences.value.downloadBytesPerSecond ?? 0;
  const uploadLimit = preferences.value.uploadBytesPerSecond ?? 0;
  const dhtNodes = preferences.value.dhtNodes ?? [];
  const relays = preferences.value.relays ?? [];
  const sharingOn = sharing.status.requested;
  // Absent: on by default (automatically stages and restarts when safe).
  const autoUpdate = preferences.value.launcherAutoUpdate !== false;
  return (
    <>
      <div className="page-head">
        <div className="page-title">
          <h1>{t("Настройки")}</h1>
        </div>
      </div>
      <div className="page-columns contents settings-page">
        <div className="page-column sticky">
          <nav className="tabs contents-list" aria-label={t("Содержание")}>
            {entries.map(({ id, title, sub }) => (
              <a
                key={id}
                href={`#${id}`}
                data-sub={sub || undefined}
                className={id === current ? "current" : undefined}
                aria-current={id === current ? "location" : undefined}
                onClick={() => pick(id)}
              >
                {title}
              </a>
            ))}
          </nav>
        </div>
        <div className="page-column" ref={sections}>
          <Section id="settings-language" title={t("Язык")}>
            <div className="rows">
              <Row title={t("Язык интерфейса")}>
                <LangSwitch />
              </Row>
              <Row title={t("Тема")}>
                <ThemeSwitch />
              </Row>
            </div>
          </Section>
          <Section id="settings-files" title={t("Расположение файлов")}>
            <div className="rows">
              <LibraryRows
                view={view}
                installedCount={sharing.status.installedGames.length}
                onOpenFolder={onOpenFolder}
              />
              <Row
                title={t("Сохранения")}
                note={
                  view.savesPath ? (
                    <code title={view.savesPath}>
                      {short(view.savesPath, 18, 24)}
                    </code>
                  ) : (
                    t("Папка определяется в приложении DODGED")
                  )
                }
              >
                <button
                  className="round-button"
                  aria-label={t("Открыть папку: {name}", {
                    name: t("Сохранения"),
                  })}
                  title={t("Открыть папку: {name}", {
                    name: t("Сохранения"),
                  })}
                  disabled={!view.savesPath || !api.desktop}
                  onClick={() => onOpenFolder("saves")}
                >
                  <Icon name="folder" size={16} />
                </button>
              </Row>
            </div>
          </Section>
          <Section id="settings-network" title={t("Сеть")}>
            <div className="rows">
              <AutostartRow />
              <Row
                title={t("Обновлять лаунчер автоматически")}
                note={t(
                  "Скачивает, проверяет исходники и перезапускает лаунчер, когда не запущена игра.",
                )}
              >
                <button
                  className="switch-button"
                  role="switch"
                  aria-checked={autoUpdate}
                  aria-label={t("Обновлять лаунчер автоматически")}
                  disabled={preferences.locked}
                  onClick={() =>
                    void preferences.save(async () => {
                      const next = await api.setLauncherAutoUpdate(!autoUpdate);
                      window.dispatchEvent(new Event("dodged-updater"));
                      return next;
                    }, t("Обновлять лаунчер автоматически"))
                  }
                >
                  <i className="switch-track" />
                </button>
              </Row>
              <Row
                title={t("Раздавать игры")}
                help={
                  <HelpTip
                    id="seeding"
                    title={t("Раздавать игры")}
                    text={
                      view.vipSplit.seederBps > 0
                        ? t(
                            "Игры передаются напрямую между игроками (P2P). Пока раздача включена, вы помогаете другим скачивать ваши игры и получаете долю до 15 % с покупок и {seeder} % с VIP бесплатных игр. Для игр с обязательной раздачей она должна быть включена.",
                            { seeder: pct(view.vipSplit.seederBps) },
                          )
                        : t(
                            "Игры передаются напрямую между игроками (P2P). Пока раздача включена, вы помогаете другим скачивать ваши игры и получаете долю до 15 % с покупок. Для игр с обязательной раздачей она должна быть включена.",
                          )
                    }
                  />
                }
                note={t("Доля с оплат игр, которые вы раздаёте.")}
              >
                <button
                  className="switch-button"
                  role="switch"
                  aria-checked={sharingOn}
                  aria-label={t("Раздавать игры")}
                  disabled={sharing.busy || !api.desktop}
                  onClick={onToggleSharing}
                >
                  <i className="switch-track" />
                </button>
              </Row>
              {(
                [
                  [
                    "Ограничить загрузку до",
                    "Пока идёт игра — вдвое меньше.",
                    downloadLimit,
                    [0, 1, 2, 5, 10, 25, 50, 100],
                    (value: number) => api.setNetworkLimits(value, uploadLimit),
                  ],
                  [
                    "Ограничить раздачу до",
                    "Не ниже 10 МиБ/с. Обычные игры ставят раздачу на паузу; игры с обязательной раздачей продолжают раздавать.",
                    uploadLimit,
                    [0, 10, 25, 50, 100],
                    (value: number) =>
                      api.setNetworkLimits(downloadLimit, value),
                  ],
                ] as const
              ).map(([label, hint, value, steps, save]) => (
                <Row key={label} title={t(label)} note={t(hint)}>
                  <Select
                    label={t(label)}
                    value={String(value)}
                    disabled={preferences.locked}
                    choices={steps.map((mb) => ({
                      value: String(mb * 1024 * 1024),
                      label: mb
                        ? t("{mb} МиБ/с", { mb })
                        : t("Без ограничений"),
                    }))}
                    onChange={(next) =>
                      void preferences.save(
                        () => save(Number(next)),
                        t("Не удалось сохранить настройки сети"),
                      )
                    }
                  />
                </Row>
              ))}
            </div>
            <details
              className="settings-more"
              open={dhtNodes.length + relays.length > 0 || undefined}
            >
              <summary>{t("Дополнительно")}</summary>
              <OwnLines
                title="Свои узлы DHT"
                placeholder="dht.example.org:6881"
                saved={dhtNodes}
                disabled={preferences.locked}
                save={(nodes) =>
                  preferences.save(
                    () => api.setDhtNodes(nodes),
                    t("Не удалось сохранить узлы DHT"),
                  )
                }
              >
                {t(
                  "Если стандартные недоступны: хост:порт по одному в строке, до 16. Применяется сразу.",
                )}
              </OwnLines>
              <OwnLines
                title="Свои relay"
                placeholder="https://relay.example.org"
                saved={relays}
                disabled={preferences.locked}
                save={(lines) =>
                  preferences.save(
                    () => api.setRelays(lines),
                    t("Не удалось сохранить relay"),
                  )
                }
              >
                {t(
                  "Стоят перед встроенными и видят ваш IP: https://хост по одному в строке, до 8. Применяется сразу.",
                )}
              </OwnLines>
            </details>
          </Section>
          <PaymentSettings sharing={sharingOn} accountAddress={accountAddress} />
          <Section
            id="settings-privacy"
            title={t("Приватность и рекомендации")}
          >
            <div className="rows">
              {PRIVACY_RECOMMENDATIONS.map((item) => (
                <Row
                  key={item.title}
                  title={t(item.title)}
                  note={t(item.note)}
                />
              ))}
            </div>
          </Section>
          <Section
            id="settings-about"
            title={EARLY_BUILD ? t("О ранней сборке") : t("О программе")}
          >
            <div className="rows">
              <Row title={t("Версия")}>
                <span className="row-value">{`DODGED ${view.appVersion}`}</span>
              </Row>
              <Row title={t("Лицензии")}>
                <button
                  className="secondary-button"
                  disabled={!api.desktop}
                  onClick={() => onOpenFolder("licenses")}
                >
                  {t("Открыть")}
                </button>
              </Row>
            </div>
          </Section>
        </div>
      </div>
    </>
  );
}

/**
 * «Папки библиотек»: each library with the free space of its disk — the
 * default one opens in Explorer, an added one without games leaves the list
 * — «Добавить папку…» (the system folder picker of main) and, once there
 * are two, «Ставить новые игры в». Downloads go there without a question.
 */
function LibraryRows({
  view,
  installedCount,
  onOpenFolder,
}: {
  view: ViewState;
  installedCount: number;
  onOpenFolder: (kind: "library") => void;
}) {
  const [libraries, setLibraries] = useState<api.LibraryFolders | null>(
    null,
  );
  const { busy, error, run } = useAction();
  useEffect(() => {
    let live = true;
    const read = () =>
      void api
        .preferencesLibraries()
        .then((value) => live && setLibraries(value))
        // Without the backend only the default library is named.
        .catch(() => undefined);
    read();
    window.addEventListener("focus", read);
    return () => {
      live = false;
      window.removeEventListener("focus", read);
    };
  }, [installedCount]);
  const folders: api.LibraryFolder[] = libraries?.folders ??
    (view.libraryPath
      ? [
          {
            path: view.libraryPath,
            freeBytes: null,
            default: true,
            inUse: true,
          },
        ]
      : []);
  const change = (work: () => Promise<api.LibraryFolders | null>) =>
    run(async () => {
      const next = await work();
      if (next) setLibraries(next);
    });
  return (
    <>
      <Row
        title={t("Папки библиотек")}
        under={
          error && (
            <p className="notice bad" role="alert">
              {error}
            </p>
          )
        }
      >
        <button
          className="secondary-button"
          disabled={busy || !api.desktop}
          onClick={() => void change(api.preferencesAddLibrary)}
        >
          {t("Добавить папку…")}
        </button>
      </Row>
      {folders.map((folder) => (
        <Row
          key={folder.path}
          title={folder.default ? t("Библиотека") : t("Папка библиотеки")}
          note={
            <>
              {folder.freeBytes !== null &&
                `${t("Свободно {size}", { size: formatBytes(folder.freeBytes) })} · `}
              <code title={folder.path}>{short(folder.path, 18, 24)}</code>
            </>
          }
        >
          {folder.default ? (
            <button
              className="round-button"
              aria-label={t("Открыть папку: {name}", { name: t("Библиотека") })}
              title={t("Открыть папку: {name}", { name: t("Библиотека") })}
              disabled={!api.desktop}
              onClick={() => onOpenFolder("library")}
            >
              <Icon name="folder" size={16} />
            </button>
          ) : (
            <button
              className="secondary-button"
              disabled={busy || folder.inUse}
              title={folder.inUse ? t("В папке есть игры") : undefined}
              onClick={() =>
                void change(() => api.preferencesRemoveLibrary(folder.path))
              }
            >
              {t("Убрать")}
            </button>
          )}
        </Row>
      ))}
      {libraries && folders.length > 1 && (
        <Row title={t("Ставить новые игры в")}>
          <Select
            label={t("Ставить новые игры в")}
            value={libraries.install}
            disabled={busy}
            choices={folders.map((folder) => ({
              value: folder.path,
              label: short(folder.path, 14, 18),
            }))}
            onChange={(next) =>
              void change(() => api.setInstallLibrary(next))
            }
          />
        </Row>
      )}
    </>
  );
}

/**
 * «Запускать при входе в Windows»: the entry of the start (`autostart.rs`),
 * on by default after the first account. A refusal of main shows under the
 * row.
 */
function AutostartRow() {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const { busy, error, run } = useAction();
  useEffect(() => {
    let live = true;
    api
      .autostartStatus()
      .then((value) => live && setEnabled(value.enabled))
      // Without the backend the switch stays disabled.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, []);
  const toggle = () =>
    run(async () => setEnabled((await api.setAutostart(!enabled)).enabled));
  return (
    <Row
      title={t("Запускать при входе в Windows")}
      under={
        error && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )
      }
    >
      <button
        className="switch-button"
        role="switch"
        aria-checked={Boolean(enabled)}
        aria-label={t("Запускать при входе в Windows")}
        disabled={enabled === null || busy}
        onClick={() => void toggle()}
      >
        <i className="switch-track" />
      </button>
    </Row>
  );
}

/**
 * A list the user names for the network role, one entry per line: the own
 * DHT nodes, the own relays. Rust validates the entries. «Сохранить» stands
 * under the field on the right.
 */
function OwnLines({
  title,
  placeholder,
  saved: entries,
  disabled,
  save,
  children,
}: {
  title: string;
  placeholder: string;
  saved: string[];
  disabled: boolean;
  save: (lines: string[]) => Promise<void>;
  children: ReactNode;
}) {
  const saved = entries.join("\n");
  const [text, setText] = useState(saved);
  useEffect(() => setText(saved), [saved]);
  const lines = text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  return (
    <div className="row own-lines">
      <h3>{t(title)}</h3>
      <p>{children}</p>
      <textarea
        aria-label={t(title)}
        className="mono"
        rows={3}
        value={text}
        disabled={disabled}
        placeholder={placeholder}
        spellCheck={false}
        onChange={(event) => setText(event.target.value)}
      />
      <div className="actions">
        <button
          className="secondary-button"
          disabled={disabled || lines.join("\n") === saved}
          onClick={() => void save(lines)}
        >
          {t("Сохранить")}
        </button>
      </div>
    </div>
  );
}
