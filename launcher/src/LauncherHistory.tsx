import * as api from "./api";
import { ago, plural, short } from "./format";
import { t } from "./i18n";
import { canInstall, recordTitle, Rule } from "./LauncherStep";
import { CommitRow, hash8 } from "./SourcesChanges";

/** What the page knows of a step besides the step itself. */
export interface StepFacts {
  /** What the rule says of it. */
  version: api.LauncherVersion | null;
}

/** The state of a step as a tag; a version accepted before is a plain row. */
const states: Record<api.LauncherStepState, [string, string] | null> = {
  running: ["chip good", "работает"],
  earlier: null,
  proposal: ["chip", "обновление"],
  other: ["chip", "прочее"],
};

/** The answers of the rule that its marks already say. */
const said: (api.LauncherOffer["state"] | undefined)[] = [
  "offered",
  "wait",
  "noSources",
  "keysChanged",
  "supportChanged",
];

/**
 * One step as a row of commits — the same row as «История» of a game: the
 * sign of its state, the record and the version, +N −M and when; under them
 * the hash, the publisher of the record at the first read, the flags and the
 * rule's answer. The row opens the step; under it — the marks of the rule of
 * an update, any problem and «Установить эту версию».
 */
function Step({
  step,
  facts: { version },
  installable,
  gloss,
  busy,
  onOpen,
  onInstall,
}: {
  step: api.LauncherStep;
  facts: StepFacts;
  installable: boolean;
  gloss: boolean;
  busy: boolean;
  onOpen: () => void;
  onInstall: () => void;
}) {
  const accepted = step.state === "running" || step.state === "earlier";
  const state = states[step.state];
  const alarm = !!version?.problem;
  const install = canInstall(version, installable);
  // An update shows the marks of the rule; their answer is not said twice.
  const rule = !accepted && version?.conditions;
  const phrase = !accepted && !said.includes(version?.offer?.state);
  const flags = step.stats?.flags ?? 0;
  return (
    <li>
      <CommitRow
        id={step.manifest}
        state={step.state}
        title={recordTitle(step)}
        tags={
          <>
            {state && <span className={state[0]}>{t(state[1])}</span>}
            {version?.staged && (
              <span className="chip warn">{t("готова к перезапуску")}</span>
            )}
          </>
        }
        facts={[
          step.manifest ? (
            <code>{hash8(step.manifest)}</code>
          ) : (
            t("хеш не прочитан")
          ),
          step.author !== null && <code>{short(step.author, 6, 4)}</code>,
          flags > 0 && (
            <span className="repo-flags" title={t("Есть в «Что проверить»")}>
              ⚑ {plural(flags, "флаг", "флага", "флагов")}
            </span>
          ),
          phrase && version?.text,
          step.built && (
            <span className={step.built.matched ? undefined : "bad"}>
              {step.built.text}
            </span>
          ),
          step.stats
            ? plural(step.stats.files, "файл", "файла", "файлов")
            : step.parent === null
              ? t("родитель не назван")
              : t("исходники не на диске"),
        ]}
        stats={step.stats}
        when={step.publishedAt !== null ? ago(step.publishedAt) : ""}
        label={
          step.manifest
            ? t("Открыть шаг {hash}", { hash: short(step.manifest) })
            : recordTitle(step)
        }
        onOpen={onOpen}
      />
      {(install || alarm || rule) && (
        <div className="repo-commit-more">
          {rule && <Rule conditions={rule} />}
          {version?.problem && (
            <p className="notice bad small">{version.problem}</p>
          )}
          {install && (
            <button
              className={gloss ? "primary-button" : "secondary-button"}
              disabled={busy}
              onClick={onInstall}
            >
              {t("Установить эту версию")}
            </button>
          )}
        </div>
      )}
    </li>
  );
}

/**
 * The history as main ordered it: the steps upon the running version, it,
 * what it is built upon; the rest — «Прочие», folded. Nothing in a row is
 * written by a person: a hash, an address, a block time and numbers.
 */
export default function LauncherHistory({
  steps,
  facts,
  installable,
  suggested,
  busy,
  onOpen,
  onInstall,
}: {
  steps: api.LauncherStep[];
  facts: (step: api.LauncherStep) => StepFacts;
  installable: boolean;
  /** The step whose «Установить эту версию» is the glossy button. */
  suggested: api.LauncherStep | undefined;
  busy: boolean;
  onOpen: (manifest: string) => void;
  /** «Установить эту версию» of a canonical release. */
  onInstall: (version: api.LauncherVersion) => void;
}) {
  const list = (of: api.LauncherStep[]) => (
    <ol className="repo-log" aria-label={t("История")}>
      {of.map((step) => {
        const known = facts(step);
        return (
          <Step
            key={step.manifest || step.record}
            step={step}
            facts={known}
            installable={installable}
            gloss={step === suggested}
            busy={busy}
            onOpen={() => onOpen(step.manifest)}
            onInstall={() => known.version && onInstall(known.version)}
          />
        );
      })}
    </ol>
  );
  const main = steps.filter((step) => step.state !== "other");
  const others = steps.filter((step) => step.state === "other");
  return (
    <>
      {main.length > 0 && list(main)}
      {others.length > 0 && (
        <details className="repo-others">
          <summary>
            {t("Прочие ({n}): основаны не на вашей истории", {
              n: others.length,
            })}
          </summary>
          {list(others)}
        </details>
      )}
    </>
  );
}
