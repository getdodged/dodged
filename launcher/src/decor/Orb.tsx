import type { CSSProperties } from "react";
import "./decor.css";
import { fade, halftonePath } from "./halftone";

/** Тень из точек: эллипс под сферой, точки мельчают от середины к краю. */
const SHADOW = { width: 140, height: 40, step: 5, radius: 2.1 };

const SHADOW_PATH = halftonePath(
  SHADOW.width / SHADOW.step,
  SHADOW.height / SHADOW.step + 1,
  SHADOW.step,
  (x, y) => {
    const distance = Math.hypot(
      (x - SHADOW.width / 2) / (SHADOW.width / 2),
      (y - SHADOW.height / 2) / (SHADOW.height / 2),
    );
    return { x, y, r: SHADOW.radius * fade(distance, 0, 1) };
  },
);

type OrbProps = {
  /** Диаметр сферы в пикселях; ореол и тень выходят за него. */
  size?: number;
  /** Оттенок: акцент или аква. */
  tone?: "accent" | "aqua";
};

/** Светящаяся сфера — главная иллюстрация пустых и приветственных экранов. */
export default function Orb({ size = 160, tone = "accent" }: OrbProps) {
  return (
    <span
      className={`decor-orb decor-orb--${tone}`}
      style={{ "--orb": `${size}px` } as CSSProperties}
      aria-hidden="true"
    >
      <span className="decor-orb__halo" />
      <svg
        className="decor-orb__shadow"
        viewBox={`0 0 ${SHADOW.width} ${SHADOW.height}`}
      >
        <path d={SHADOW_PATH} />
      </svg>
      <span className="decor-orb__ball" />
    </span>
  );
}
