import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { DragNumberInput } from "./DragNumberInput";

export interface VectorInputProps {
  idPrefix?: string;
  idJoiner?: string;
  label?: string;
  value: number[];
  axes?: readonly string[];
  step?: number;
  speed?: number;
  min?: number;
  max?: number;
  unit?: string;
  disabled?: boolean;
  allowUniformLock?: boolean;
  /** When provided, uniform lock state is controlled externally (e.g. button in label cell) and no trailing lock button is rendered. */
  uniformLocked?: boolean;
  onPreview?: (next: number[]) => void;
  onCommit: (next: number[]) => void;
  onCancel?: () => void;
}

const DEFAULT_AXES = ["x", "y", "z", "w"] as const;

export const VectorInput: React.FC<VectorInputProps> = ({
  idPrefix,
  idJoiner = "-",
  label,
  value,
  axes = DEFAULT_AXES,
  step,
  speed = 0.05,
  min,
  max,
  unit,
  disabled = false,
  allowUniformLock = false,
  uniformLocked,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const [internalLocked, setInternalLocked] = useState(false);
  const isControlledLock = uniformLocked !== undefined;
  const locked = isControlledLock ? uniformLocked : internalLocked;
  const count = Math.max(2, Math.min(4, value.length || 3));
  const vec = Array.from({ length: count }, (_, i) => Number(value[i] ?? 0));

  const patchAxis = (idx: number, nextScalar: number): number[] => {
    if (locked && (allowUniformLock || isControlledLock)) {
      const prev = vec[idx];
      const next = [...vec];
      if (Math.abs(prev) > 1e-6) {
        const ratio = nextScalar / prev;
        for (let i = 0; i < count; i++) {
          next[i] = i === idx ? nextScalar : Number((vec[i] * ratio).toFixed(5));
        }
      } else {
        for (let i = 0; i < count; i++) next[i] = nextScalar;
      }
      return next;
    }
    return vec.map((v, i) => (i === idx ? nextScalar : v));
  };

  return (
    <div className="prop-vec-wrap">
      <div className={`prop-vec-grid cols-${count}`}>
        {vec.map((n, i) => {
          const axis = axes[i] ?? String(i);
          return (
            <DragNumberInput
              key={axis}
              id={idPrefix ? `${idPrefix}${idJoiner}${axis}` : undefined}
              label={`${label ?? ""} ${axis.toUpperCase()}`.trim()}
              axis={axis}
              value={n}
              step={step}
              speed={speed}
              min={min}
              max={max}
              unit={unit}
              disabled={disabled}
              onPreview={onPreview ? (v) => onPreview(patchAxis(i, v)) : undefined}
              onCommit={(v) => onCommit(patchAxis(i, v))}
              onCancel={onCancel}
            />
          );
        })}
      </div>
      {allowUniformLock && !isControlledLock && (
        <button
          type="button"
          className={`btn ghost xs icon-only${locked ? " active" : ""}`}
          title={locked ? "已锁定等比缩放（点击解锁）" : "锁定各轴等比缩放"}
          aria-pressed={locked}
          disabled={disabled}
          onClick={() => setInternalLocked((v) => !v)}
        >
          <Icon name={locked ? "lock" : "unlock"} size="sm" />
        </button>
      )}
    </div>
  );
};
