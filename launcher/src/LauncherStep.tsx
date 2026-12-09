import { useEffect, useState } from "react";
import Address from "./Address";
import AiPromptButton from "./AiPromptButton";
import * as api from "./api";
import BuildPanel from "./BuildPanel";
import CopyButton from "./CopyButton";
import { Stat } from "./DiffView";
import { date, plural, short, wait } from "./format";
import { t } from "./i18n";
import Icon, { type IconName } from "./Icon";
import type { SphereTone } from "./LauncherUpdate";
import { buildReviewPrompt, type PromptFolder } from "./reviewPrompt";
import { ChangeBody, hash8 } from "./SourcesChanges";

/** The tones of this page: those of a sphere but the hot one. */
type Tone = Exclude<SphereTone, "hot">;

/** The sign on a plate: passed, failed, warning, waits, neutral. */
const signs: Record<Tone, IconName> = {
  good: "check",
  bad: "close",
  warn: "warning",
  accent: "history",
  neutral: "minimize",
};

/** «Запись лаунчера №4 · релиз №2 · версия 0.2.0». */
export function recordTitle(step: api.LauncherStep) {
  const record =
    step.gameId === null
      ? t("Лаунчер")
      : t("Запись лаунчера №{id}", { id: step.gameId });
  return [
    record,
    step.releaseId !== null ? t("релиз №{id}", { id: step.releaseId }) : null,
    step.version ? t("версия {v}", { v: step.version }) : null,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** The canonical rule passes for the version and this copy can install it. */
export const canInstall = (
  version: api.LauncherVersion | null,
  installable: boolean,
) =>
  version?.offer?.state === "offered" &&
  installable &&
  !version.installed &&
  !version.problem;

/**
 * The canonical update rule as marks in a row: pinned record keys, unchanged
 * support file & complete BLAKE3-verified sources, 24-hour public hold, and
 * the player's own reproducible build check (if run).
 */
export function Rule({
  conditions,
}: {
  conditions: NonNullable<api.LauncherVersion["conditions"]>;
}) {
  const { hold, left, keysOk, supportOk, sources, built } = conditions;
  const hours = Math.round(hold / 3600);
  const marks: [Tone, string][] = [
    keysOk
      ? ["good", t("ключи записи совпадают")]
      : ["bad", t("ключи записи изменились")],
    supportOk === false
      ? ["bad", t("файл поддержки отличается")]
      : supportOk === null || !sources
        ? ["neutral", t("ждём исходники")]
        : ["good", t("исходники проверены")],
  ];
  if (hold > 0) {
    marks.push(
      left === 0
        ? ["good", t("{hours} ч прошли", { hours })]
        : [
            "neutral",
            t("{hours} ч: осталось {left}", { hours, left: wait(left) }),
          ],
    );
  }
  if (built === false) marks.push(["bad", t("ваша сборка не совпала")]);
  else if (built === true) marks.push(["good", t("ваша сборка совпала")]);
  return (
    <ul className="launcher-rule" aria-label={t("Правило")}>
      {marks.map(([tone, text]) => (
        <li key={text} className={`check ${tone}`}>
          <span role="img" aria-label={t(checks[tone])}>
            <Icon
              name={tone === "neutral" ? "history" : signs[tone]}
              size={14}
            />
          </span>
          {text}
        </li>
      ))}
    </ul>
  );
}

/** A mark of the rule as a check: ✓ passed, ✗ failed, ◷ waits. */
const checks: Record<Tone, string> = {
  good: "выполнено",
  bad: "не выполнено",
  warn: "внимание",
  accent: "ждём",
  neutral: "ждём",
};

/** How the rule's answer about a version sounds. */
const offers: Record<api.LauncherOffer["state"], Tone> = {
  offered: "good",
  wait: "accent",
  stale: "neutral",
  older: "neutral",
  failed: "bad",
  frozen: "warn",
  keysChanged: "bad",
  supportChanged: "bad",
  mismatch: "bad",
  noSources: "accent",
};

/** «Зависимости»: package · was → is · what the change is. */
function Dependencies({
  flags,
  onOpen,
}: {
  flags: api.LauncherFlag[];
  onOpen: (path: string, line: number | null) => void;
}) {
  if (flags.length === 0)
    return <p className="field-hint">{t("Зависимости не менялись.")}</p>;
  return (
    <table className="step-deps">
      <thead>
        <tr>
          <th>{t("Пакет")}</th>
          <th>{t("Было → стало")}</th>
          <th>{t("Что за изменение")}</th>
        </tr>
      </thead>
      <tbody>
        {flags.map((flag, index) => {
          const path = flag.path;
          return (
            <tr key={index}>
              <td>
                {path === null ? (
                  <code>{flag.name ?? "—"}</code>
                ) : (
                  <button
                    className="text-button"
                    title={path}
                    onClick={() => onOpen(path, flag.line)}
                  >
                    <code>{flag.name ?? path}</code>
                  </button>
                )}
              </td>
              <td className="deps-versions">
                <code className="was">{flag.was ?? "—"}</code> →{" "}
                <code className="now">{flag.now ?? "—"}</code>
              </td>
              <td>{flag.text}</td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

/**
 * An open step of the history — the same open commit as on the page of a
 * game, in the same card («Исходники», tab «История», in place of the list):
 * «← История», the title against what it is compared with, the line of
 * facts, then «Изменения | Что проверить | Зависимости | Сборка». Nothing
 * here is written by a person: no title, no description, no comments.
 */
export default function LauncherStep({
  step,
  version,
  running,
  installable,
  gloss,
  busy,
  error,
  filter,
  onBack,
  onInstall,
  onChanged,
  onFolderSaved,
}: {
  step: api.LauncherStep;
  /** What the rule says of the step; null — the rule does not know it. */
  version: api.LauncherVersion | null;
  /** manifestHash of the running version. */
  running: string | null;
  installable: boolean;
  /** «Установить эту версию» is the glossy button of the screen. */
  gloss: boolean;
  busy: boolean;
  /** Why main refused to install. */
  error: string | null;
  /** Optional path filter («История файла» / file last-change jump). */
  filter?: string;
  onBack: () => void;
  onInstall: () => void;
  /** A build was compared: main is read again. */
  onChanged: () => void;
  /** Sources were saved in BuildPanel: refresh the working folder bar. */
  onFolderSaved?: () => void;
}) {
  // The comparison of the player's build made while the step is open.
  const [freshBuild, setFreshBuild] = useState<api.LauncherBuild | null>(null);
  // The latest comparison of the journal of builds.
  const savedBuild = step.built ?? version?.built ?? null;
  const [base, setBase] = useState<"parent" | "running">("running");
  const [diff, setDiff] = useState<api.LauncherStepDiff | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [tab, setTab] = useState("changes");
  // The working folder of the record, if there is one: the prompt names it.
  const [folder, setFolder] = useState<PromptFolder | null>(null);
  const readFolder = () => {
    if (step.record)
      api.sourcesFolder(step.record).then(setFolder, () => setFolder(null));
  };
  useEffect(readFolder, [step.record]);

  // One file of the comparison shown, whole.
  const load = (path: string) => api.launcherDiff(step.manifest, base, path);

  useEffect(() => {
    let live = true;
    setDiff(null);
    setFailed(null);
    api.launcherDiff(step.manifest, base).then(
      (next) => live && setDiff(next),
      (e) => live && setFailed(String(e)),
    );
    return () => {
      live = false;
    };
  }, [step.manifest, base]);

  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      const active = document.activeElement;
      if (active instanceof HTMLInputElement) active.blur();
      else onBack();
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  });

  const deps =
    diff?.flags.list.filter((flag) => flag.kind === "dependency") ?? [];
  const tone = version?.offer ? offers[version.offer.state] : "neutral";
  const offered = version?.offer?.state === "offered";
  // Two bases exist when the step is built upon another version than runs.
  const twoBases =
    running !== null && step.parent !== null && step.parent !== running;
  // What the diff is against, as the title of an open commit says it.
  const against = !diff
    ? step.parent === null
      ? t("первый релиз")
      : t("против {name}", { name: hash8(step.parent) })
    : diff.baseKind === "none"
      ? t("сравнивать не с чем: показаны все файлы")
      : diff.baseKind === "parent"
        ? t("против родителя {name}", { name: hash8(diff.base ?? "") })
        : t("против работающей версии {name}", {
            name: hash8(diff.base ?? ""),
          });
  const pending = failed ? (
    <div className="notice bad" role="alert">
      <p>{failed}</p>
      {base === "parent" &&
        running !== null &&
        failed.includes("родитель шага не получен") && (
          <button
            className="secondary-button small"
            onClick={() => setBase("running")}
          >
            {t("Сравнить с работающей версией")}
          </button>
        )}
    </div>
  ) : (
    <p className="repo-line" role="status">
      {t("Сравниваю исходники…")}
    </p>
  );

  return (
    <div
      className="repo-commit-view launcher-step"
      role="group"
      aria-label={recordTitle(step)}
    >
      <button className="text-button" onClick={onBack}>
        ← {t("История")}
      </button>
      <div className="repo-commit-head">
        <h3 className="repo-commit-title">
          {recordTitle(step)} <span>{against}</span>
        </h3>
        <div className="repo-actions">
          <button
            className={gloss ? "primary-button" : "secondary-button"}
            disabled={!canInstall(version, installable) || busy}
            onClick={onInstall}
          >
            {t("Установить эту версию")}
          </button>
        </div>
      </div>
      <p className="repo-meta">
        {version && (
          <span className={`repo-state ${tone}`}>{version.text}</span>
        )}
        {step.manifest === running && (
          <span className="repo-state good">{t("работает у вас")}</span>
        )}
        {version?.staged && (
          <span className="repo-state warn">{t("готова к перезапуску")}</span>
        )}
        <span className="repo-hash">
          <code>{hash8(step.manifest)}</code>
          <CopyButton icon value={step.manifest} label={t("Скопировать хеш")} />
        </span>
        {step.author !== null && (
          <span>
            {t("издатель")}&nbsp;<code>{short(step.author, 6, 4)}</code>
          </span>
        )}
        {step.publishedAt !== null && <span>{date(step.publishedAt)}</span>}
        {diff && <span>{plural(diff.total, "файл", "файла", "файлов")}</span>}
        {diff && (
          <span>
            <Stat added={diff.added} removed={diff.removed} />
          </span>
        )}
      </p>
      {version?.conditions && (
        <div className="step-checks">
          <h3>{t("Проверки")}</h3>
          <Rule conditions={version.conditions} />
        </div>
      )}
      <details className="step-more">
        <summary>{t("Хеши и адреса")}</summary>
        <dl className="rows step-facts">
          <div className="row">
            <dt>{t("Шаг (manifestHash)")}</dt>
            <dd>
              <Address value={step.manifest} what={t("хеш шага")} full />
            </dd>
          </div>
          <div className="row">
            <dt>{t("Родитель")}</dt>
            <dd>
              {step.parent === null ? (
                t("не назван: отдельная программа")
              ) : (
                <>
                  <Address value={step.parent} what={t("хеш родителя")} full />
                  {step.parent === running && t(" — работает у вас")}
                </>
              )}
            </dd>
          </div>
          <div className="row">
            <dt>{t("Издатель записи при первом чтении")}</dt>
            <dd>
              {step.author === null ? (
                t("не прочитан")
              ) : (
                <Address
                  value={step.author}
                  what={t("адрес издателя записи при первом чтении")}
                  kind="address"
                  full
                />
              )}
            </dd>
          </div>
          {step.record !== null && (
            <div className="row">
              <dt>{t("Запись (GameKey)")}</dt>
              <dd>
                <Address
                  value={step.record}
                  what={t("GameKey записи")}
                  kind="address"
                  full
                />
              </dd>
            </div>
          )}
        </dl>
      </details>
      {savedBuild && (
        <p className={`notice small ${savedBuild.matched ? "good" : "bad"}`}>
          {savedBuild.text}
        </p>
      )}
      {version?.problem && <p className="notice bad">{version.problem}</p>}
      {offered && !installable && (
        <p className="notice small">
          {t(
            "Эта копия запущена не из папки установки DODGED: ставит только установщик.",
          )}
        </p>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
      <ChangeBody
        diff={diff}
        load={load}
        filter={filter}
        onTab={setTab}
        pending={pending}
        more={[
          {
            id: "deps",
            title: "Зависимости",
            count: diff ? (diff.flags.counts.dependency ?? deps.length) : null,
            body: (show) =>
              diff ? <Dependencies flags={deps} onOpen={show} /> : pending,
          },
          {
            id: "build",
            title: "Сборка",
            count: null,
            body: () => (
              <BuildPanel
                manifest={step.manifest}
                record={step.record}
                onSaved={() => {
                  readFolder();
                  onFolderSaved?.();
                }}
                built={savedBuild}
                build={freshBuild}
                onBuild={setFreshBuild}
                onChanged={onChanged}
              />
            ),
          },
        ]}
        actions={
          tab !== "build" && (
            <>
              {twoBases && (
                <div
                  className="tabs"
                  role="group"
                  aria-label={t("С чем сравнивать")}
                >
                  {(
                    [
                      ["running", "от моей версии"],
                      ["parent", "от родителя"],
                    ] as const
                  ).map(([id, title]) => (
                    <button
                      key={id}
                      aria-pressed={base === id}
                      className={base === id ? "current" : ""}
                      onClick={() => setBase(id)}
                    >
                      {t(title)}
                    </button>
                  ))}
                </div>
              )}
              <AiPromptButton
                diff={diff}
                load={load}
                write={(known) => buildReviewPrompt(step, known, folder)}
              />
            </>
          )
        }
      />
    </div>
  );
}
