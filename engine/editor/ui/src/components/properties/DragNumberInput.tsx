import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";

export interface DragNumberInputProps {
  id?: string;
  label?: string;
  value: number;
  integer?: boolean;
  min?: number;
  max?: number;
  step?: number;
  speed?: number;
  unit?: string;
  precision?: number;
  axis?: "x" | "y" | "z" | "w" | "r" | "g" | "b" | "a" | string;
  disabled?: boolean;
  onPreview?: (next: number) => void;
  onCommit: (next: number) => void;
  onCancel?: () => void;
}

function clampAndRound(
  raw: number,
  integer: boolean,
  min?: number,
  max?: number,
  step?: number
): number {
  let n = Number.isFinite(raw) ? raw : 0;
  if (min !== undefined && n < min) n = min;
  if (max !== undefined && n > max) n = max;
  if (integer) return Math.round(n);
  if (step !== undefined && step > 0) {
    const snapped = Math.round(n / step) * step;
    n = Number(snapped.toFixed(6));
    if (min !== undefined && n < min) n = min;
    if (max !== undefined && n > max) n = max;
    return n;
  }
  return Number(n.toFixed(5));
}

function formatDisplay(v: number, integer: boolean, precision = 4): string {
  if (!Number.isFinite(v)) return "0";
  if (integer) return String(Math.round(v));
  return String(Number(v.toFixed(precision)));
}

export const DragNumberInput: React.FC<DragNumberInputProps> = ({
  id,
  label,
  value,
  integer = false,
  min,
  max,
  step,
  speed,
  unit,
  precision = 4,
  axis,
  disabled = false,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const [draft, setDraft] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const cancelDragRef = useRef<(() => void) | null>(null);
  const effectiveStep = step ?? (integer ? 1 : 0.01);
  const effectiveSpeed = speed ?? (integer ? 0.25 : Math.max(0.005, effectiveStep));
  const formatted = formatDisplay(value, integer, precision);

  useEffect(() => () => cancelDragRef.current?.(), []);

  const stepBy = (delta: number) => {
    if (disabled) return;
    const next = clampAndRound(value + delta, integer, min, max, integer ? 1 : undefined);
    if (next !== value) onCommit(next);
  };

  const startDrag = (ev: React.PointerEvent<HTMLElement>) => {
    if (disabled || ev.button !== 0 || !ev.isPrimary || cancelDragRef.current) return;
    ev.preventDefault();
    const target = ev.currentTarget;
    const { pointerId } = ev;
    const active = document.activeElement;
    const startVal =
      active instanceof HTMLInputElement &&
      target.parentElement?.contains(active) &&
      draft !== null &&
      Number.isFinite(active.valueAsNumber)
        ? active.valueAsNumber
        : value;
    if (active instanceof HTMLInputElement) active.blur();

    target.setPointerCapture(pointerId);
    setDragging(true);
    const ac = new AbortController();
    const { signal } = ac;
    let lastX = ev.clientX;
    let accum = 0;
    let current = startVal;
    let shown = startVal;
    let frame = 0;

    const move = (e: PointerEvent) => {
      if (e.pointerId !== pointerId) return;
      const mult = e.shiftKey ? 0.1 : e.altKey ? 10 : 1;
      accum += (e.clientX - lastX) * mult;
      lastX = e.clientX;
      const deltaVal = accum * effectiveSpeed * (integer ? 0.4 : 0.25);
      current = clampAndRound(
        startVal + deltaVal,
        integer,
        min,
        max,
        integer ? 1 : step
      );
      if (!frame) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          if (shown === current) return;
          shown = current;
          setDraft(formatDisplay(current, integer, precision));
          onPreview?.(current);
        });
      }
    };

    const finish = (commit: boolean) => {
      ac.abort();
      cancelDragRef.current = null;
      cancelAnimationFrame(frame);
      if (target.hasPointerCapture(pointerId)) target.releasePointerCapture(pointerId);
      setDragging(false);
      setDraft(null);
      if (commit) {
        if (current !== startVal) {
          onCommit(current);
        } else if (shown !== startVal) {
          onCancel?.();
        }
      } else if (shown !== startVal) {
        onCancel?.();
      }
    };

    const cancel = () => finish(false);
    cancelDragRef.current = cancel;

    const onUp = (e: PointerEvent) => {
      if (e.pointerId === pointerId) finish(true);
    };
    target.addEventListener("pointermove", move, { signal });
    target.addEventListener("pointerup", onUp, { signal });
    target.addEventListener("lostpointercapture", cancel, { signal });
    target.addEventListener("pointercancel", cancel, { signal });
    window.addEventListener("blur", cancel, { signal });
    window.addEventListener(
      "keydown",
      (e) => {
        if (e.key !== "Escape" && !((e.ctrlKey || e.metaKey) && e.code === "KeyZ")) return;
        e.stopImmediatePropagation();
        e.preventDefault();
        cancel();
      },
      { signal, capture: true }
    );
  };

  const axisLower = axis?.toLowerCase();
  const axisClass =
    axisLower === "x" ||
    axisLower === "y" ||
    axisLower === "z" ||
    axisLower === "w" ||
    axisLower === "r" ||
    axisLower === "g" ||
    axisLower === "b" ||
    axisLower === "a"
      ? ` axis-${axisLower}`
      : "";

  return (
    <div className={`drag-num${dragging ? " dragging" : ""}${disabled ? " disabled" : ""}`}>
      <span
        className={`drag-num-handle scrubber-axis${axisClass}`}
        title="左右拖动 · Shift 精细 · Alt 加速 · Esc 取消"
        onPointerDown={startDrag}
      >
        {axis ? axis.toUpperCase() : "↔"}
      </span>
      <input
        id={id}
        aria-label={label}
        type="number"
        disabled={disabled}
        min={min}
        max={max}
        step={integer ? 1 : "any"}
        value={draft ?? formatted}
        onChange={(e) => setDraft(e.target.value)}
        onFocus={(e) => e.currentTarget.select()}
        onWheel={(e) => {
          if (!integer || disabled || document.activeElement !== e.currentTarget) return;
          e.preventDefault();
          const inc = (e.shiftKey ? 10 : 1) * (step ?? 1);
          stepBy(e.deltaY < 0 ? inc : -inc);
        }}
        onBlur={(e) => {
          const raw = e.currentTarget.value.trim();
          setDraft(null);
          if (raw === "" || raw === formatted) return;
          const parsed = Number(raw);
          if (!Number.isFinite(parsed)) return;
          const clamped = clampAndRound(parsed, integer, min, max, undefined);
          if (clamped !== value) onCommit(clamped);
        }}
        onKeyDown={(e) => {
          if (integer && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
            e.preventDefault();
            const inc = (e.shiftKey ? 10 : 1) * (step ?? 1);
            stepBy(e.key === "ArrowUp" ? inc : -inc);
            return;
          }
          if (e.key === "Enter") {
            e.preventDefault();
            e.stopPropagation();
            e.currentTarget.blur();
          } else if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            setDraft(null);
            e.currentTarget.value = formatted;
            e.currentTarget.blur();
          }
        }}
      />
      {unit && <span className="drag-num-unit">{unit}</span>}
      {integer && !axis && (
        <div className="drag-num-steppers">
          <button
            type="button"
            className="drag-num-step-btn"
            tabIndex={-1}
            disabled={disabled || (min !== undefined && value <= min)}
            aria-label={label ? `减少 ${label}` : "减少"}
            onClick={() => stepBy(-(step ?? 1))}
          >
            <Icon name="minus" size="sm" />
          </button>
          <button
            type="button"
            className="drag-num-step-btn"
            tabIndex={-1}
            disabled={disabled || (max !== undefined && value >= max)}
            aria-label={label ? `增加 ${label}` : "增加"}
            onClick={() => stepBy(step ?? 1)}
          >
            <Icon name="plus" size="sm" />
          </button>
        </div>
      )}
    </div>
  );
};
