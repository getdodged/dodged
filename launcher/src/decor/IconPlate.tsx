import type { CSSProperties, ReactNode } from "react";
import "./decor.css";

type IconPlateProps = {
  /** Значок `lucide-react`; размер и толщину линии задаёт плашка. */
  children: ReactNode;
  tone?: "neutral" | "accent" | "hot" | "good" | "warn" | "bad";
  shape?: "round" | "square";
  /** Сторона плашки в пикселях. */
  size?: number;
};

/** Иконка как предмет: плашка с обводкой и светлой верхней кромкой. */
export default function IconPlate({
  children,
  tone = "neutral",
  shape = "round",
  size = 40,
}: IconPlateProps) {
  return (
    <span
      className={`decor-plate decor-plate--${tone} decor-plate--${shape}`}
      style={{ "--plate": `${size}px` } as CSSProperties}
      aria-hidden="true"
    >
      {children}
    </span>
  );
}
