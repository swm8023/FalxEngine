import React, { useEffect, useRef, useState } from "react";

export interface SplitterProps {
  id?: string;
  orientation: "vertical" | "horizontal";
  value: number;
  min: number;
  max: number;
  defaultValue: number;
  invert?: boolean;
  onChange: (next: number) => void;
  onReset?: () => void;
  title?: string;
  className?: string;
  ariaLabel?: string;
}

export const Splitter: React.FC<SplitterProps> = ({
  id,
  orientation,
  value,
  min,
  max,
  defaultValue,
  invert = false,
  onChange,
  onReset,
  title = "拖动调整尺寸 · 双击重置",
  className = "",
  ariaLabel,
}) => {
  const [dragging, setDragging] = useState(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
      cleanupRef.current = null;
    };
  }, []);

  const clampValue = (v: number) => Math.round(Math.max(min, Math.min(max, v)));

  const resetSize = () => {
    if (onReset) onReset();
    else onChange(defaultValue);
  };

  const onPointerDown = (ev: React.PointerEvent<HTMLDivElement>) => {
    if (!ev.isPrimary || ev.button !== 0) return;
    ev.preventDefault();
    cleanupRef.current?.();

    const el = ev.currentTarget;
    const win = el.ownerDocument.defaultView ?? window;
    const pointerId = ev.pointerId;
    try {
      el.setPointerCapture(pointerId);
    } catch {}

    setDragging(true);
    const startCoord = orientation === "vertical" ? ev.clientX : ev.clientY;
    const startVal = value;
    const abort = new AbortController();
    const { signal } = abort;

    const finish = () => {
      abort.abort();
      cleanupRef.current = null;
      setDragging(false);
      try {
        if (el.hasPointerCapture(pointerId)) el.releasePointerCapture(pointerId);
      } catch {}
    };

    const onMove = (moveEv: PointerEvent) => {
      if (moveEv.pointerId !== pointerId) return;
      const current = orientation === "vertical" ? moveEv.clientX : moveEv.clientY;
      const delta = current - startCoord;
      onChange(clampValue(startVal + (invert ? -delta : delta)));
    };

    const onUp = (upEv: PointerEvent) => {
      if (upEv.pointerId !== pointerId) return;
      finish();
    };

    win.addEventListener("pointermove", onMove, { signal });
    win.addEventListener("pointerup", onUp, { signal });
    win.addEventListener("pointercancel", onUp, { signal });
    el.addEventListener("lostpointercapture", finish, { signal });
    win.addEventListener("blur", finish, { signal });

    cleanupRef.current = finish;
  };

  const onKeyDown = (ev: React.KeyboardEvent<HTMLDivElement>) => {
    const step = ev.shiftKey ? 48 : 12;
    const sign = invert ? -1 : 1;
    if (orientation === "vertical") {
      if (ev.key === "ArrowLeft") {
        ev.preventDefault();
        onChange(clampValue(value - step * sign));
      } else if (ev.key === "ArrowRight") {
        ev.preventDefault();
        onChange(clampValue(value + step * sign));
      } else if (ev.key === "Home") {
        ev.preventDefault();
        resetSize();
      }
    } else {
      if (ev.key === "ArrowUp") {
        ev.preventDefault();
        onChange(clampValue(value - step * sign));
      } else if (ev.key === "ArrowDown") {
        ev.preventDefault();
        onChange(clampValue(value + step * sign));
      } else if (ev.key === "Home") {
        ev.preventDefault();
        resetSize();
      }
    }
  };

  return (
    <div
      id={id}
      role="separator"
      tabIndex={0}
      aria-orientation={orientation}
      aria-label={ariaLabel ?? (orientation === "vertical" ? "调整左右面板宽度" : "调整上下区域高度")}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={Math.round(value)}
      className={`splitter ${orientation}${dragging ? " dragging" : ""}${className ? ` ${className}` : ""}`}
      title={title}
      onPointerDown={onPointerDown}
      onDoubleClick={resetSize}
      onKeyDown={onKeyDown}
    />
  );
};
