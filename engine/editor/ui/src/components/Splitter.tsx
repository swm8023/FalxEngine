import React, { useState } from "react";

interface SplitterProps {
  id?: string;
  orientation: "vertical" | "horizontal";
  value: number;
  min: number;
  max: number;
  defaultValue: number;
  invert?: boolean;
  onChange: (next: number) => void;
  title?: string;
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
  title = "拖动调整尺寸 · 双击重置",
}) => {
  const [dragging, setDragging] = useState(false);

  const onPointerDown = (ev: React.PointerEvent<HTMLDivElement>) => {
    ev.preventDefault();
    const el = ev.currentTarget;
    el.setPointerCapture(ev.pointerId);
    setDragging(true);
    const startCoord = orientation === "vertical" ? ev.clientX : ev.clientY;
    const startVal = value;

    const onMove = (moveEv: PointerEvent) => {
      const current = orientation === "vertical" ? moveEv.clientX : moveEv.clientY;
      const delta = current - startCoord;
      const next = Math.max(min, Math.min(max, startVal + (invert ? -delta : delta)));
      onChange(Math.round(next));
    };
    const onUp = () => {
      setDragging(false);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  return (
    <div
      id={id}
      className={`splitter ${orientation}${dragging ? " dragging" : ""}`}
      title={title}
      onPointerDown={onPointerDown}
      onDoubleClick={() => onChange(defaultValue)}
    />
  );
};
