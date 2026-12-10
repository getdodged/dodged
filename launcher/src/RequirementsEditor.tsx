import { useId, useState } from "react";
import type { RequirementsTier, SystemRequirements } from "./api";
import { t } from "./i18n";
import {
  cleanRequirements,
  CPU_CHOICES,
  DIRECTX_CHOICES,
  GPU_CHOICES,
  OS_CHOICES,
  RAM_CHOICES,
  REQ_FIELDS,
  REQUIREMENT_PRESETS,
  suggestedStorage,
  tierFieldCount,
  type ReqField,
  type TierKey,
} from "./requirements";

/**
 * Редактор системных требований в мастере публикации:
 * вкладки «Минимальные» / «Рекомендуемые», автодополнение актуальных базовых
 * GPU и CPU, быстрые ориентиры по классу игры и подсказка места на диске по
 * размеру выбранной папки.
 */
export default function RequirementsEditor({
  value,
  folderBytes,
  disabled = false,
  onChange,
}: {
  value?: SystemRequirements | null;
  folderBytes?: number | null;
  disabled?: boolean;
  onChange: (next: SystemRequirements | undefined) => void;
}) {
  const [tier, setTier] = useState<TierKey>("minimum");
  const uid = useId();
  const minCount = tierFieldCount(value?.minimum);
  const recCount = tierFieldCount(value?.recommended);
  const current: RequirementsTier = value?.[tier] ?? {};
  const storageHint = suggestedStorage(folderBytes);

  const updateTier = (which: TierKey, patch: Partial<RequirementsTier>) => {
    const merged: RequirementsTier = { ...(value?.[which] ?? {}), ...patch };
    const next: SystemRequirements = {
      ...(value ?? {}),
      [which]: merged,
    };
    onChange(next);
  };

  const setField = (field: ReqField, nextValue: string) => {
    updateTier(tier, { [field]: nextValue });
  };

  const applyPreset = (preset: SystemRequirements) => {
    const keepStorage = (existing?: string) =>
      existing?.trim() || storageHint || undefined;
    const minStorage = keepStorage(value?.minimum?.storage);
    const recStorage = keepStorage(value?.recommended?.storage ?? minStorage);
    onChange({
      minimum: {
        ...preset.minimum,
        ...(minStorage ? { storage: minStorage } : {}),
      },
      recommended: {
        ...preset.recommended,
        ...(recStorage ? { storage: recStorage } : {}),
      },
    });
  };

  const copyFromMinimum = () => {
    if (!value?.minimum) return;
    onChange({
      ...value,
      recommended: { ...value.minimum },
    });
  };

  const hasAny = Boolean(cleanRequirements(value));

  const listId = (field: ReqField): string | undefined => {
    if (field === "os") return `${uid}-os`;
    if (field === "cpu") return `${uid}-cpu`;
    if (field === "ram") return `${uid}-ram`;
    if (field === "gpu") return `${uid}-gpu`;
    if (field === "directx") return `${uid}-dx`;
    return undefined;
  };

  return (
    <div className="req-editor">
      <div className="req-editor-bar">
        <div
          className="tabs"
          role="tablist"
          aria-label={t("Уровень требований")}
        >
          <button
            type="button"
            role="tab"
            aria-selected={tier === "minimum"}
            className={tier === "minimum" ? "current" : undefined}
            onClick={() => setTier("minimum")}
          >
            {t("Минимальные")}
            {minCount > 0 && <> <span>{minCount}</span></>}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tier === "recommended"}
            className={tier === "recommended" ? "current" : undefined}
            onClick={() => setTier("recommended")}
          >
            {t("Рекомендуемые")}
            {recCount > 0 && <> <span>{recCount}</span></>}
          </button>
        </div>
        <div className="actions">
          {tier === "recommended" && minCount > 0 && (
            <button
              type="button"
              className="text-button"
              disabled={disabled}
              onClick={copyFromMinimum}
            >
              {t("Скопировать из минимальных")}
            </button>
          )}
          {hasAny && (
            <button
              type="button"
              className="text-button"
              disabled={disabled}
              onClick={() => onChange(undefined)}
            >
              {t("Очистить")}
            </button>
          )}
        </div>
      </div>

      <div className="req-presets">
        <span className="field-note">{t("Быстро заполнить:")}</span>
        <div className="publish-categories">
          {REQUIREMENT_PRESETS.map((preset) => (
            <button
              key={preset.id}
              type="button"
              className="secondary-button small"
              disabled={disabled}
              onClick={() => applyPreset(preset.requirements)}
            >
              {t(preset.label)}
            </button>
          ))}
        </div>
      </div>

      <div className="publish-grid">
        {REQ_FIELDS.map(({ key, label, placeholder }) => {
          const val = current[key] ?? "";
          const wide = key === "notes" || key === "cpu" || key === "gpu";
          return (
            <label
              key={key}
              className={wide ? "field publish-wide" : "field"}
            >
              {t(label)}
              <input
                list={listId(key)}
                value={val}
                maxLength={key === "notes" ? 256 : 160}
                placeholder={placeholder}
                disabled={disabled}
                onChange={(e) => setField(key, e.target.value)}
              />
              {key === "ram" && (
                <div className="publish-categories">
                  {RAM_CHOICES.map((opt) => (
                    <button
                      key={opt}
                      type="button"
                      className="secondary-button small"
                      aria-pressed={val.trim() === opt}
                      disabled={disabled}
                      onClick={() => setField("ram", opt)}
                    >
                      {opt}
                    </button>
                  ))}
                </div>
              )}
              {key === "storage" && (storageHint || val.trim()) && (
                <div className="publish-categories">
                  {storageHint && (
                    <button
                      type="button"
                      className="secondary-button small"
                      disabled={disabled}
                      onClick={() => setField("storage", storageHint)}
                    >
                      {t("По папке: {size}", { size: storageHint })}
                    </button>
                  )}
                  {val.trim() && !/ssd/i.test(val) && (
                    <button
                      type="button"
                      className="secondary-button small"
                      disabled={disabled}
                      onClick={() => setField("storage", `${val.trim()} SSD`)}
                    >
                      + SSD
                    </button>
                  )}
                </div>
              )}
            </label>
          );
        })}
      </div>

      <datalist id={`${uid}-os`}>
        {OS_CHOICES.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>
      <datalist id={`${uid}-cpu`}>
        {CPU_CHOICES.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>
      <datalist id={`${uid}-ram`}>
        {RAM_CHOICES.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>
      <datalist id={`${uid}-gpu`}>
        {GPU_CHOICES.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>
      <datalist id={`${uid}-dx`}>
        {DIRECTX_CHOICES.map((v) => (
          <option key={v} value={v} />
        ))}
      </datalist>
    </div>
  );
}
