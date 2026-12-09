import { type ReactNode, useState } from "react";
import { useAction } from "./actions";
import Address from "./Address";
import * as api from "./api";
import { num } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";

/** A step of «Сборка»: done, failed, or still to do. */
type Mark = "done" | "bad" | "todo";
const marks: Record<Mark, string> = {
  done: "готово",
  bad: "не совпало",
  todo: "не сделано",
};

const states: Record<api.LauncherBuiltFile["state"], string> = {
  match: "совпал",
  differ: "отличается",
  missing: "нет в папке",
  refused: "не прочитан",
};

/** One comparison: the answer in a line, the files, what the folder has above them. */
function Compared({ build }: { build: api.LauncherBuild }) {
  const more = build.extraCount - build.extra.length;
  return (
    <>
      <p className={`notice ${build.matched ? "good" : "bad"}`} role="status">
        <strong>{build.matched ? t("Совпало") : t("Не совпало")}</strong>
      </p>
      <table className="step-deps build-files">
        <thead>
          <tr>
            <th>{t("Файл")}</th>
            <th>{t("Состояние")}</th>
            <th>{t("Ваш BLAKE3")}</th>
            <th>{t("Ожидаемый BLAKE3")}</th>
          </tr>
        </thead>
        <tbody>
          {build.files.map((file) => (
            <tr key={file.path} className={file.state}>
              <td>
                <code>{file.path}</code>
              </td>
              <td>{t(states[file.state])}</td>
              <td>
                {file.blake3 === null ? (
                  "—"
                ) : (
                  <Address
                    value={file.blake3}
                    what={t("ваш хеш {path}", { path: file.path })}
                  />
                )}
              </td>
              <td>
                <Address
                  value={file.expected}
                  what={t("ожидаемый хеш {path}", { path: file.path })}
                />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {build.extraCount > 0 && (
        <div className="build-extra">
          <h4 className="eyebrow">
            {t("Лишние файлы в папке ({n})", { n: build.extraCount })}
          </h4>
          <ul>
            {build.extra.map((path) => (
              <li key={path}>
                <code>{path}</code>
              </li>
            ))}
            {more > 0 && <li>{t("и ещё {n}", { n: more })}</li>}
          </ul>
        </div>
      )}
    </>
  );
}

/**
 * «Сборка»: the player's own reproducible build compared with the release file
 * by file by BLAKE3. «Скачать в папку…» saves the sources of this version via
 * `sources_save`. The launcher builds nothing and runs nothing of the folder:
 * it only compares hashes.
 */
export default function BuildPanel({
  manifest,
  record,
  onSaved,
  built,
  build,
  onBuild,
  onChanged,
}: {
  manifest: string;
  /** The launcher record whose release this version is. */
  record: string | null;
  /** The sources were saved: the folder is the record's working one now. */
  onSaved: () => void;
  /** The journal: the player's latest build of this version. */
  built: api.LauncherOwnBuild | null;
  /** The comparison made while the step is open. */
  build: api.LauncherBuild | null;
  onBuild: (build: api.LauncherBuild) => void;
  /** The journal changed: main is read again. */
  onChanged: () => void;
}) {
  const { busy, error, run } = useAction();
  const [saved, setSaved] = useState<{ folder: string; files: number } | null>(
    null,
  );
  const save = () =>
    record !== null &&
    run(async () => {
      const done = await api.sourcesSave(record, manifest);
      if (!done) return;
      setSaved(done);
      onSaved();
    });
  const compare = () =>
    run(async () => {
      const done = await api.launcherCompareBuild(manifest);
      if (!done) return;
      onBuild(done);
      onChanged();
    });
  const matched = build?.matched ?? built?.matched ?? null;
  // The state of each step: done, failed, or still to do.
  const compared: Mark = matched === null ? "todo" : matched ? "done" : "bad";
  const steps: [Mark, string, string, ReactNode][] = [
    [
      matched === null ? "todo" : "done",
      "Соберите версию",
      "Скачайте исходники этой версии и соберите их на любом компьютере инструментом tools/rebuild_launcher.py. Запускайте его из своей копии инструментов, а не из скачанной папки.",
      <>
        <button
          className="secondary-button"
          disabled={busy || record === null}
          onClick={() => void save()}
        >
          {t("Скачать в папку…")}
        </button>
        {saved && (
          <p className="notice good" role="status">
            {t("Сохранено файлов: {n}", { n: num(saved.files) })}:{" "}
            <code>{saved.folder}</code>{" "}
            <button
              className="secondary-button small"
              onClick={() => void api.appOpenFolder("sources", record ?? undefined)}
            >
              {t("Открыть папку")}
            </button>
          </p>
        )}
      </>,
    ],
    [
      compared,
      "Сверьте сборку",
      "Лаунчер сравнит файлы папки с релизом по BLAKE3 и ничего из неё не запустит.",
      <>
        <button
          className="secondary-button"
          disabled={busy}
          onClick={() => void compare()}
        >
          {t("Сверить мою сборку…")}
        </button>
        {build ? (
          <Compared build={build} />
        ) : (
          built && (
            <p className={`notice ${built.matched ? "good" : "bad"}`}>
              {built.text}
            </p>
          )
        )}
      </>,
    ],
  ];
  return (
    <div className="step-build">
      <ol className="build-steps" aria-label={t("Как сверить сборку")}>
        {steps.map(([mark, title, text, body], index) => (
          <li key={title} className={mark}>
            <span className="build-mark" role="img" aria-label={t(marks[mark])}>
              {mark === "done" ? (
                <Icon name="check" size={14} />
              ) : mark === "bad" ? (
                <Icon name="close" size={14} />
              ) : (
                index + 1
              )}
            </span>
            <div>
              <strong>{t(title)}</strong>
              <p>{t(text)}</p>
              {body}
            </div>
          </li>
        ))}
      </ol>
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
