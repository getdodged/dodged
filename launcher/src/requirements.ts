import type { RequirementsTier, SystemRequirements } from "./api";
import { t } from "./i18n";

export type TierKey = "minimum" | "recommended";
export type ReqField = keyof RequirementsTier;

export const REQ_FIELDS: {
  key: ReqField;
  label: string;
  placeholder: string;
}[] = [
  { key: "os", label: "ОС", placeholder: "Windows 10 (64-bit)" },
  {
    key: "cpu",
    label: "Процессор",
    placeholder: "Intel Core i5-10400 / AMD Ryzen 5 3600",
  },
  { key: "ram", label: "Оперативная память", placeholder: "8 ГБ" },
  {
    key: "gpu",
    label: "Видеокарта",
    placeholder: "NVIDIA GeForce GTX 1060 / AMD Radeon RX 580",
  },
  { key: "directx", label: "Графика", placeholder: "DirectX 11" },
  { key: "storage", label: "Место на диске", placeholder: "20 ГБ SSD" },
  {
    key: "notes",
    label: "Дополнительно",
    placeholder: "Интернет для сетевой игры",
  },
];

export const OS_CHOICES = [
  "Windows 10 (64-bit)",
  "Windows 11 (64-bit)",
  "Windows 10 / 11 (64-bit)",
];

export const RAM_CHOICES = ["4 ГБ", "8 ГБ", "16 ГБ", "32 ГБ", "64 ГБ"];

export const DIRECTX_CHOICES = [
  "DirectX 11",
  "DirectX 12",
  "Vulkan",
  "OpenGL 4.6",
];

/** Актуальные базовые процессоры (пары Intel / AMD и популярные модели). */
export const CPU_CHOICES = [
  "Intel Core i3-8100 / AMD Ryzen 3 2200G",
  "Intel Core i5-8400 / AMD Ryzen 5 2600",
  "Intel Core i5-10400 / AMD Ryzen 5 3600",
  "Intel Core i5-12400F / AMD Ryzen 5 5600",
  "Intel Core i5-13400F / AMD Ryzen 5 7600",
  "Intel Core i7-12700K / AMD Ryzen 7 5800X",
  "Intel Core i7-13700K / AMD Ryzen 7 7800X3D",
  "Intel Core i5-12400F",
  "Intel Core i5-13600K",
  "Intel Core i7-14700K",
  "AMD Ryzen 5 3600",
  "AMD Ryzen 5 5600X",
  "AMD Ryzen 5 7600",
  "AMD Ryzen 7 5800X3D",
  "AMD Ryzen 7 7800X3D",
];

/** Актуальные базовые видеокарты (от встроенной до современных линеек). */
export const GPU_CHOICES = [
  "Встроенная графика (Intel UHD / AMD Vega)",
  "NVIDIA GeForce GTX 1050 Ti / AMD Radeon RX 570",
  "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
  "NVIDIA GeForce GTX 1660 Super / AMD Radeon RX 5600 XT",
  "NVIDIA GeForce RTX 2060 / AMD Radeon RX 6600",
  "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
  "NVIDIA GeForce RTX 4060 / AMD Radeon RX 7600",
  "NVIDIA GeForce RTX 4070 / AMD Radeon RX 7800 XT",
  "NVIDIA GeForce RTX 4080 / AMD Radeon RX 7900 XTX",
  "NVIDIA GeForce GTX 1650",
  "NVIDIA GeForce RTX 3070",
  "NVIDIA GeForce RTX 4060 Ti",
  "NVIDIA GeForce RTX 4070 Super",
  "NVIDIA GeForce RTX 5070",
  "AMD Radeon RX 6600 XT",
  "AMD Radeon RX 7700 XT",
  "Intel Arc A750",
  "Intel Arc B580",
];

export interface RequirementPreset {
  id: string;
  label: string;
  requirements: SystemRequirements;
}

/** Четыре базовых ориентира по классу игры (применяются в 1 клик, правятся свободно). */
export const REQUIREMENT_PRESETS: RequirementPreset[] = [
  {
    id: "light",
    label: "2D / Лёгкая",
    requirements: {
      minimum: {
        os: "Windows 10 (64-bit)",
        cpu: "Intel Core i3-8100 / AMD Ryzen 3 2200G",
        ram: "4 ГБ",
        gpu: "Встроенная графика (Intel UHD / AMD Vega)",
        directx: "DirectX 11",
      },
      recommended: {
        os: "Windows 10 / 11 (64-bit)",
        cpu: "Intel Core i5-8400 / AMD Ryzen 5 2600",
        ram: "8 ГБ",
        gpu: "NVIDIA GeForce GTX 1050 Ti / AMD Radeon RX 570",
        directx: "DirectX 11",
      },
    },
  },
  {
    id: "indie3d",
    label: "Инди 3D",
    requirements: {
      minimum: {
        os: "Windows 10 (64-bit)",
        cpu: "Intel Core i5-8400 / AMD Ryzen 5 2600",
        ram: "8 ГБ",
        gpu: "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
        directx: "DirectX 11",
      },
      recommended: {
        os: "Windows 10 / 11 (64-bit)",
        cpu: "Intel Core i5-10400 / AMD Ryzen 5 3600",
        ram: "16 ГБ",
        gpu: "NVIDIA GeForce RTX 2060 / AMD Radeon RX 6600",
        directx: "DirectX 12",
      },
    },
  },
  {
    id: "modern3d",
    label: "Современная 3D",
    requirements: {
      minimum: {
        os: "Windows 10 (64-bit)",
        cpu: "Intel Core i5-10400 / AMD Ryzen 5 3600",
        ram: "16 ГБ",
        gpu: "NVIDIA GeForce RTX 2060 / AMD Radeon RX 6600",
        directx: "DirectX 12",
      },
      recommended: {
        os: "Windows 11 (64-bit)",
        cpu: "Intel Core i5-12400F / AMD Ryzen 5 5600",
        ram: "16 ГБ",
        gpu: "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
        directx: "DirectX 12",
      },
    },
  },
  {
    id: "heavy",
    label: "Тяжёлая / AAA",
    requirements: {
      minimum: {
        os: "Windows 10 (64-bit)",
        cpu: "Intel Core i5-12400F / AMD Ryzen 5 5600",
        ram: "16 ГБ",
        gpu: "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT",
        directx: "DirectX 12",
      },
      recommended: {
        os: "Windows 11 (64-bit)",
        cpu: "Intel Core i7-13700K / AMD Ryzen 7 7800X3D",
        ram: "32 ГБ",
        gpu: "NVIDIA GeForce RTX 4070 / AMD Radeon RX 7800 XT",
        directx: "DirectX 12",
      },
    },
  },
];

export function cleanTier(
  tier?: RequirementsTier | null,
): RequirementsTier | undefined {
  if (!tier) return undefined;
  const out: RequirementsTier = {};
  let any = false;
  for (const { key } of REQ_FIELDS) {
    const value = tier[key]?.trim();
    if (value) {
      out[key] = value;
      any = true;
    }
  }
  return any ? out : undefined;
}

export function cleanRequirements(
  req?: SystemRequirements | null,
): SystemRequirements | undefined {
  if (!req) return undefined;
  const minimum = cleanTier(req.minimum);
  const recommended = cleanTier(req.recommended);
  return minimum || recommended ? { minimum, recommended } : undefined;
}

export function tierFieldCount(tier?: RequirementsTier | null): number {
  if (!tier) return 0;
  return REQ_FIELDS.reduce((n, { key }) => n + (tier[key]?.trim() ? 1 : 0), 0);
}

export function hasRequirements(req?: SystemRequirements | null): boolean {
  return Boolean(cleanRequirements(req));
}

export function sameRequirements(
  a?: SystemRequirements | null,
  b?: SystemRequirements | null,
): boolean {
  return (
    JSON.stringify(cleanRequirements(a) ?? null) ===
    JSON.stringify(cleanRequirements(b) ?? null)
  );
}

/** Округляет размер папки игры вверх для удобной подсказки поля «Место на диске». */
export function suggestedStorage(bytes?: number | null): string | null {
  if (!bytes || bytes <= 0) return null;
  const mb = bytes / (1024 * 1024);
  if (mb < 900) {
    const rounded = Math.max(50, Math.ceil(mb / 50) * 50);
    return `${rounded} ${t("МБ")}`;
  }
  const gb = Math.ceil((bytes * 1.1) / (1024 * 1024 * 1024));
  return `${Math.max(1, gb)} ${t("ГБ")}`;
}

/** Короткая однострочная сводка требований для режима обновления. */
export function requirementsSummary(req?: SystemRequirements | null): string {
  const cleaned = cleanRequirements(req);
  if (!cleaned) return t("Не указаны");
  const brief = (tier?: RequirementsTier) => {
    if (!tier) return null;
    const parts = [tier.gpu, tier.ram, tier.storage].filter(Boolean);
    if (parts.length > 0) return parts.join(" · ");
    const fallback = [tier.cpu, tier.os, tier.directx].filter(Boolean);
    return fallback.join(" · ") || null;
  };
  const min = brief(cleaned.minimum);
  const rec = brief(cleaned.recommended);
  if (min && rec) {
    return `${t("Мин.")}: ${min} · ${t("Рек.")}: ${rec}`;
  }
  if (min) return `${t("Мин.")}: ${min}`;
  if (rec) return `${t("Рек.")}: ${rec}`;
  return t("Не указаны");
}
