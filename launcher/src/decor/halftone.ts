/** Halftone: рисунок из точек разного размера. Все точки — один путь SVG. */

export type Dot = { x: number; y: number; r: number };

/** Точки мельче этого радиуса не рисуются: так рисунок гаснет к краям. */
const MIN_RADIUS = 0.35;

/** Одного знака после запятой хватает, а путь выходит короче. */
const n = (value: number) => +value.toFixed(1);

/**
 * Шахматная сетка `cols × rows` с шагом `step`.
 * `place` получает узел сетки и возвращает точку: может сдвинуть её и задать радиус.
 */
export function halftonePath(
  cols: number,
  rows: number,
  step: number,
  place: (x: number, y: number) => Dot,
): string {
  let path = "";
  for (let row = 0; row < rows; row++) {
    for (let col = 0; col < cols; col++) {
      const shift = row % 2 ? step / 2 : 0;
      const { x, y, r } = place(col * step + shift, row * step);
      if (r < MIN_RADIUS) continue;
      path += `M${n(x - r)} ${n(y)}a${n(r)} ${n(r)} 0 1 0 ${n(2 * r)} 0a${n(r)} ${n(r)} 0 1 0 ${n(-2 * r)} 0`;
    }
  }
  return path;
}

/** Плавный спад от 1 (при `t ≤ from`) до 0 (при `t ≥ to`). */
export function fade(t: number, from: number, to: number): number {
  const k = Math.min(1, Math.max(0, (to - t) / (to - from)));
  return k * k * (3 - 2 * k);
}
