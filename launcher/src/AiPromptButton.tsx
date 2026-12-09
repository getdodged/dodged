import { useState } from "react";
import * as api from "./api";
import { MAX_UNFOLDED } from "./reviewPrompt";
import Icon from "./Icon";
import { t } from "./i18n";

/**
 * «Промпт для ИИ» of an open commit — a version of the launcher or a release
 * of a game: `write` makes the task (`reviewPrompt.ts`) from the diff shown.
 * A big file comes folded (without its lines): its lines are asked by `load`
 * apart, for the first few such files; the prompt cuts what is too much.
 */
export default function AiPromptButton({
  diff,
  load,
  write,
}: {
  diff: api.LauncherStepDiff | null;
  /** One file of the diff, whole. */
  load: (path: string) => Promise<api.LauncherStepDiff>;
  write: (diff: api.LauncherStepDiff | null) => string;
}) {
  const make = async () => {
    let known = diff;
    if (known) {
      const folded = known.files
        .filter((file) => file.folded)
        .slice(0, MAX_UNFOLDED);
      const whole = await Promise.all(
        folded.map((file) =>
          load(file.path)
            .then((one) => one.files[0] ?? null)
            .catch(() => null),
        ),
      );
      const byPath = new Map(
        whole.filter((file) => file !== null).map((file) => [file.path, file]),
      );
      if (byPath.size > 0)
        known = {
          ...known,
          files: known.files.map((file) => byPath.get(file.path) ?? file),
        };
    }
    return write(known);
  };
  return (
    <PromptButton
      make={make}
      title={t(
        "Скопировать задание для ИИ-агента: полные пути к папке, флаги, изменённые файлы, diff и что проверить",
      )}
    />
  );
}

/**
 * The button of a prompt for an AI agent: `make` writes the text, the click
 * copies it. When the clipboard refuses, the text opens to be copied by hand.
 */
export function PromptButton({
  make,
  title,
}: {
  make: () => Promise<string> | string;
  title: string;
}) {
  const [state, setState] = useState<"idle" | "busy" | "copied" | "failed">(
    "idle",
  );
  const [text, setText] = useState<string | null>(null);

  const copy = async () => {
    setState("busy");
    const prompt = await make();
    setText(prompt);
    try {
      await navigator.clipboard.writeText(prompt);
      setState("copied");
      setTimeout(() => setState("idle"), 2_500);
    } catch {
      setState("failed");
    }
  };

  return (
    <span className="ai-prompt">
      <button
        className="secondary-button small ai-prompt-copy"
        disabled={state === "busy"}
        title={title}
        onClick={() => void copy()}
      >
        <Icon name={state === "copied" ? "check" : "sparkles"} size={16} />
        {state === "copied" ? t("Промпт скопирован") : t("Промпт для ИИ")}
      </button>
      {state === "copied" && (
        <span className="sr-only" role="status">
          {t("Промпт скопирован")}
        </span>
      )}
      {state === "failed" && text !== null && (
        <>
          <span className="notice warn small" role="alert">
            {t(
              "Не удалось скопировать. Выделите текст и скопируйте его вручную:",
            )}
          </span>
          <textarea
            className="ai-prompt-text mono"
            readOnly
            rows={14}
            value={text}
            aria-label={t("Промпт для ИИ")}
            onFocus={(event) => event.currentTarget.select()}
          />
        </>
      )}
    </span>
  );
}
