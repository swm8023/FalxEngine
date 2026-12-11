import React, { useEffect, useState } from "react";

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
  const [draft, setDraft] = useState(() => String(Number(value.toFixed(2))));

  useEffect(() => {
    setDraft(String(Number(value.toFixed(2))));
  }, [value]);

  const commitDraft = () => {
    const parsed = Number(draft);
    if (Number.isFinite(parsed) && parsed !== value) {
      onChange(parsed);
    } else {
      setDraft(String(Number(value.toFixed(2))));
    }
  };

  const onAxisPointerDown = (ev: React.PointerEvent<HTMLSpanElement>) => {
    ev.preventDefault();
    const target = ev.currentTarget;
    target.setPointerCapture(ev.pointerId);
    const startX = ev.clientX;
    const startVal = value;
    let lastCommitted = value;

    const onMove = (e: PointerEvent) => {
      const next = Number((startVal + (e.clientX - startX) * step * 0.25).toFixed(2));
      if (next !== lastCommitted) {
        lastCommitted = next;
        setDraft(String(next));
        onChange(next);
      }
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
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
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commitDraft}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            commitDraft();
            (e.target as HTMLInputElement).blur();
          }
        }}
      />
    </div>
  );
};
