import React, { useEffect, useRef, useState } from "react";
import { DragNumberInput } from "./DragNumberInput";

export interface SliderInputProps {
  id?: string;
  label?: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  integer?: boolean;
  logarithmic?: boolean;
  unit?: string;
  disabled?: boolean;
  onPreview?: (next: number) => void;
  onCommit: (next: number) => void;
  onCancel?: () => void;
}

export const SliderInput: React.FC<SliderInputProps> = ({
  id,
  label,
  value,
  min,
  max,
  step,
  integer = false,
  logarithmic = false,
  unit,
  disabled = false,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const [dragging, setDragging] = useState(false);
  const [liveVal, setLiveVal] = useState<number | null>(null);
  const draggingRef = useRef(false);
  const startValRef = useRef(value);
  const latestRef = useRef(value);
  const effectiveStep = step ?? (integer ? 1 : Math.max(0.001, Number(((max - min) / 200).toPrecision(2))));
  const useLog = logarithmic && min > 0 && max > min;

  const shown = liveVal ?? value;
  const clamped = Math.max(min, Math.min(max, Number.isFinite(shown) ? shown : min));
  const ratio =
    max <= min
      ? 0
      : useLog
      ? Math.log(Math.max(min, clamped) / min) / Math.log(max / min)
      : (clamped - min) / (max - min);
  const pct = Math.max(0, Math.min(100, ratio * 100));

  useEffect(() => {
    if (!dragging) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopImmediatePropagation();
      draggingRef.current = false;
      setDragging(false);
      setLiveVal(null);
      if (latestRef.current !== startValRef.current) onCancel?.();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [dragging, onCancel]);

  const finishDrag = () => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    setDragging(false);
    const finalVal = latestRef.current;
    setLiveVal(null);
    if (finalVal !== startValRef.current) {
      onCommit(finalVal);
    }
  };

  const decodeRangeVal = (raw: number): number => {
    const v = useLog ? min * (max / min) ** (raw / 1000) : raw;
    if (integer) return Math.round(Math.max(min, Math.min(max, v)));
    return Number(Math.max(min, Math.min(max, v)).toFixed(5));
  };

  return (
    <div className="prop-slider">
      <div className={`prop-slider-track-wrap${dragging ? " dragging" : ""}`}>
        <div className="prop-slider-fill" style={{ width: `${pct}%` }} />
        <div className="prop-slider-value-overlay">
          <span>{integer ? Math.round(min) : Number(min.toFixed(2))}</span>
          <span>{integer ? Math.round(max) : Number(max.toFixed(2))}</span>
        </div>
        <input
          id={id}
          aria-label={label}
          className="prop-slider-range-native"
          type="range"
          disabled={disabled}
          min={useLog ? 0 : min}
          max={useLog ? 1000 : max}
          step={useLog ? 1 : effectiveStep}
          value={useLog ? Math.round(ratio * 1000) : clamped}
          onPointerDown={(ev) => {
            if (disabled || ev.button !== 0) return;
            draggingRef.current = true;
            startValRef.current = value;
            latestRef.current = value;
            setDragging(true);
            ev.currentTarget.setPointerCapture(ev.pointerId);
          }}
          onChange={(ev) => {
            const next = decodeRangeVal(ev.currentTarget.valueAsNumber);
            latestRef.current = next;
            if (draggingRef.current) {
              setLiveVal(next);
              onPreview?.(next);
            } else {
              onCommit(next);
            }
          }}
          onPointerUp={finishDrag}
          onLostPointerCapture={finishDrag}
        />
      </div>
      <DragNumberInput
        id={id ? `${id}-num` : undefined}
        label={label ? `${label} 数值` : undefined}
        value={clamped}
        integer={integer}
        min={min}
        max={max}
        step={effectiveStep}
        speed={integer ? 0.25 : Math.max(0.005, (max - min) / 180)}
        unit={unit}
        disabled={disabled}
        onPreview={(v) => {
          setLiveVal(v);
          onPreview?.(v);
        }}
        onCommit={(v) => {
          setLiveVal(null);
          onCommit(v);
        }}
        onCancel={() => {
          setLiveVal(null);
          onCancel?.();
        }}
      />
    </div>
  );
};
