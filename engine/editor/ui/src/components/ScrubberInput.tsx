import React, { useState } from "react";

interface ScrubberInputProps {
  id?: string;
  axis: "x" | "y" | "z";
  value: number;
  step?: number;
  onChange: (next: number) => void;
}

export const ScrubberInput: React.FC<ScrubberInputProps> = ({
  id,
  axis,
  value,
  step = 0.1,
  onChange,
}) => {
  const [focused, setFocused] = useState(false);
  const [draft, setDraft] = useState("");
  const formatted = String(Number(value.toFixed(2)));

  const commitValue = (raw: string) => {
    const parsed = Number(raw);
    if (Number.isFinite(parsed) && parsed !== value) {
      onChange(parsed);
    }
  };

  const onAxisPointerDown = (ev: React.PointerEvent<HTMLSpanElement>) => {
    ev.preventDefault();
    const target = ev.currentTarget;
    target.setPointerCapture(ev.pointerId);
    const startX = ev.clientX;
    const startVal = value;
    let lastCommitted = value;
    let pending: number | null = null;
    let rafId = 0;

    const flush = () => {
      rafId = 0;
      if (pending !== null && pending !== lastCommitted) {
        lastCommitted = pending;
        onChange(pending);
      }
      pending = null;
    };

    const onMove = (e: PointerEvent) => {
      const next = Number((startVal + (e.clientX - startX) * step * 0.25).toFixed(2));
      if (next !== lastCommitted) {
        pending = next;
        if (!rafId) rafId = requestAnimationFrame(flush);
      }
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      if (rafId) cancelAnimationFrame(rafId);
      flush();
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  return (
    <div className="scrubber">
      <span
        className={`scrubber-axis ${axis}`}
        title="按住左右拖动微调数值"
        onPointerDown={onAxisPointerDown}
      >
        {axis.toUpperCase()}
      </span>
      <input
        id={id}
        type="number"
        step={step}
        value={focused ? draft : formatted}
        onFocus={() => {
          setFocused(true);
          setDraft(formatted);
        }}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={(e) => {
          const current = e.target.value;
          setFocused(false);
          commitValue(current);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            commitValue((e.target as HTMLInputElement).value);
            (e.target as HTMLInputElement).blur();
          } else if (e.key === "Escape") {
            setFocused(false);
            (e.target as HTMLInputElement).blur();
          }
        }}
      />
    </div>
  );
};
