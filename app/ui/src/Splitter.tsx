import { type PointerEvent, useRef } from "react";

/**
 * A line between two areas. It is dragged, or moved with the arrow keys; a double click puts it back.
 * `value` may be in any unit: `perPixel` says how much of it one pixel is.
 */
export function Splitter({
  label,
  upright = false,
  value,
  min,
  max,
  step,
  perPixel = () => 1,
  onChange,
  onReset,
}: {
  label: string;
  /** An upright line moves left and right, a lying one up and down. */
  upright?: boolean;
  value: number;
  min: number;
  max: number;
  step: number;
  perPixel?: (line: HTMLElement) => number;
  onChange: (value: number) => void;
  onReset: () => void;
}) {
  const drag = useRef<{ from: number; value: number; each: number } | null>(null);
  const at = (e: PointerEvent) => (upright ? e.clientX : e.clientY);
  const move = (next: number) => onChange(Math.min(max, Math.max(min, next)));
  const end = () => (drag.current = null);
  return (
    <div
      className={`splitter ${upright ? "upright" : "lying"}`}
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation={upright ? "vertical" : "horizontal"}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={Math.round(value)}
      title={`${label}. Drag, or use the arrow keys. Double-click to reset.`}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { from: at(e), value, each: perPixel(e.currentTarget) };
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (d) move(d.value + (at(e) - d.from) * d.each);
      }}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={onReset}
      onKeyDown={(e) => {
        const by = { [upright ? "ArrowLeft" : "ArrowUp"]: -step, [upright ? "ArrowRight" : "ArrowDown"]: step }[e.key];
        if (by === undefined) return;
        // The arrow keys also move the player.
        e.preventDefault();
        move(value + by);
      }}
    />
  );
}
