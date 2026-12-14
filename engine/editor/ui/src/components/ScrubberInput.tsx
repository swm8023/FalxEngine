import React, { useEffect, useRef, useState } from "react";

interface ScrubberInputProps {
  id?: string;
  label?: string;
  axis: "x" | "y" | "z";
  value: number;
  step?: number;
  /** A drag never writes history. Null restores the exact pre-drag value. */
  onPreview?: (next: number | null) => void;
  onChange: (next: number) => void;
}

export const ScrubberInput: React.FC<ScrubberInputProps> = ({
  id,
  label,
  axis,
  value,
  step = 0.1,
  onPreview,
  onChange,
}) => {
  const [draft, setDraft] = useState<string | null>(null);
  const cancelDrag = useRef<(() => void) | null>(null);
  const formatted = String(Number(value.toFixed(4)));
  useEffect(() => () => cancelDrag.current?.(), []);

  const onAxisPointerDown = (ev: React.PointerEvent<HTMLSpanElement>) => {
    if (ev.button !== 0 || !ev.isPrimary || cancelDrag.current) return;
    ev.preventDefault();
    const target: HTMLSpanElement = ev.currentTarget;
    const { pointerId } = ev;
    const active = document.activeElement;
    // Dragging straight out of a typed edit commits it through blur first.
    const start = active instanceof HTMLInputElement && target.parentElement?.contains(active)
      && draft !== null && Number.isFinite(active.valueAsNumber) ? active.valueAsNumber : value;
    if (active instanceof HTMLInputElement) active.blur();
    target.setPointerCapture(pointerId);
    const lifetime = new AbortController();
    const { signal } = lifetime;
    let lastX = ev.clientX, delta = 0, next = start, shown = start, frame = 0;
    const move = (e: PointerEvent) => {
      if (e.pointerId !== pointerId) return;
      delta += (e.clientX - lastX) * (e.shiftKey ? 0.1 : 1);
      lastX = e.clientX;
      next = Math.abs(delta) < 1e-8 ? start : Number((start + delta * step * 0.25).toFixed(6));
      if (!frame) frame = requestAnimationFrame(() => {
        frame = 0;
        if (shown === next) return;
        shown = next;
        setDraft(String(next));
        onPreview?.(next === start ? null : next);
      });
    };
    const finish = (commit: boolean) => {
      lifetime.abort();
      cancelDrag.current = null;
      cancelAnimationFrame(frame);
      if (target.hasPointerCapture(pointerId)) target.releasePointerCapture(pointerId);
      setDraft(null);
      if (commit && next !== start) onChange(next);
      else if (shown !== start) onPreview?.(null);
    };
    const cancel = () => finish(false);
    cancelDrag.current = cancel;
    target.addEventListener("pointermove", move, { signal });
    target.addEventListener("pointerup", e => {
      if (e.pointerId === pointerId) finish(true);
    }, { signal });
    target.addEventListener("lostpointercapture", cancel, { signal });
    target.addEventListener("pointercancel", cancel, { signal });
    window.addEventListener("blur", cancel, { signal });
    window.addEventListener("keydown", e => {
      if (e.key !== "Escape" && !((e.ctrlKey || e.metaKey) && e.code === "KeyZ")) return;
      e.stopImmediatePropagation();
      e.preventDefault();
      cancel();
    }, { signal, capture: true });
  };

  return (
    <div className="scrubber">
      <span
        className={`scrubber-axis ${axis}`}
        title="左右拖动 · Shift 微调 · Esc 取消"
        onPointerDown={onAxisPointerDown}
      >
        {axis.toUpperCase()}
      </span>
      <input
        id={id}
        aria-label={label}
        title={draft ?? String(Number(value.toPrecision(7)))}
        type="number"
        step={step}
        value={draft ?? formatted}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={(e) => {
          const input = e.currentTarget;
          const next = input.valueAsNumber;
          setDraft(null);
          if (input.value !== formatted && Number.isFinite(next) && next !== value) onChange(next);
        }}
        onKeyDown={(e) => {
          if (e.key !== "Enter" && e.key !== "Escape") return;
          e.preventDefault();
          e.stopPropagation();
          if (e.key === "Escape") e.currentTarget.value = formatted;
          e.currentTarget.blur();
        }}
      />
    </div>
  );
};
