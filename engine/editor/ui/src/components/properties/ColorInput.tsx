import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { DragNumberInput } from "./DragNumberInput";

export interface ColorInputProps {
  id?: string;
  label?: string;
  value: number[];
  hasAlpha?: boolean;
  hdr?: boolean;
  disabled?: boolean;
  onPreview?: (next: number[]) => void;
  onCommit: (next: number[]) => void;
  onCancel?: () => void;
}

function clamp01(n: number): number {
  return Math.max(0, Math.min(1, Number.isFinite(n) ? n : 0));
}

function rgbToHex(r: number, g: number, b: number): string {
  return (
    "#" +
    [r, g, b]
      .map((c) => Math.round(clamp01(c) * 255).toString(16).padStart(2, "0"))
      .join("")
      .toUpperCase()
  );
}

function hexToRgb(hex: string): [number, number, number] | null {
  const clean = hex.trim().replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return null;
  return [
    parseInt(clean.slice(0, 2), 16) / 255,
    parseInt(clean.slice(2, 4), 16) / 255,
    parseInt(clean.slice(4, 6), 16) / 255,
  ];
}

function rgbToHsv(r: number, g: number, b: number): [number, number, number] {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let h = 0;
  if (d > 1e-6) {
    if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
    else if (max === g) h = ((b - r) / d + 2) / 6;
    else h = ((r - g) / d + 4) / 6;
  }
  const s = max > 1e-6 ? d / max : 0;
  return [h * 360, s, max];
}

function hsvToRgb(h: number, s: number, v: number): [number, number, number] {
  const c = v * s;
  const hp = (((h % 360) + 360) % 360) / 60;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r = 0, g = 0, b = 0;
  if (hp < 1) [r, g, b] = [c, x, 0];
  else if (hp < 2) [r, g, b] = [x, c, 0];
  else if (hp < 3) [r, g, b] = [0, c, x];
  else if (hp < 4) [r, g, b] = [0, x, c];
  else if (hp < 5) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  const m = v - c;
  return [r + m, g + m, b + m];
}

export const ColorInput: React.FC<ColorInputProps> = ({
  id,
  label,
  value,
  hasAlpha,
  hdr = false,
  disabled = false,
  onPreview,
  onCommit,
  onCancel,
}) => {
  const alphaEnabled = hasAlpha ?? value.length >= 4;
  const r0 = Number(value[0] ?? 1);
  const g0 = Number(value[1] ?? 1);
  const b0 = Number(value[2] ?? 1);
  const a0 = alphaEnabled ? clamp01(Number(value[3] ?? 1)) : 1;

  const intensity0 = hdr ? Math.max(1, r0, g0, b0) : 1;
  const nr0 = clamp01(r0 / intensity0);
  const ng0 = clamp01(g0 / intensity0);
  const nb0 = clamp01(b0 / intensity0);

  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState({ left: 0, top: 0 });
  const [hsv, setHsv] = useState<[number, number, number]>(() => rgbToHsv(nr0, ng0, nb0));
  const [alpha, setAlpha] = useState(a0);
  const [intensity, setIntensity] = useState(intensity0);
  const [hexDraft, setHexDraft] = useState(() => rgbToHex(nr0, ng0, nb0));

  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) {
      setHsv(rgbToHsv(nr0, ng0, nb0));
      setAlpha(a0);
      setIntensity(intensity0);
      setHexDraft(rgbToHex(nr0, ng0, nb0));
    }
  }, [nr0, ng0, nb0, a0, intensity0, open]);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const popW = 248;
    const popH = popRef.current?.offsetHeight ?? 290;
    const left = Math.max(8, Math.min(window.innerWidth - popW - 8, rect.right - popW));
    const top =
      rect.bottom + popH + 10 < window.innerHeight
        ? rect.bottom + 4
        : Math.max(8, rect.top - popH - 4);
    setPos({ left, top });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (popRef.current?.contains(target) || triggerRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const packColor = (nextHsv: [number, number, number], nextA: number, nextI: number): number[] => {
    const [r, g, b] = hsvToRgb(nextHsv[0], nextHsv[1], nextHsv[2]);
    const scale = hdr ? Math.max(0, nextI) : 1;
    const out = [
      Number((r * scale).toFixed(4)),
      Number((g * scale).toFixed(4)),
      Number((b * scale).toFixed(4)),
    ];
    if (alphaEnabled) out.push(Number(clamp01(nextA).toFixed(4)));
    return out;
  };

  const applyInteractive = (
    nextHsv: [number, number, number],
    nextA: number,
    nextI: number,
    commit: boolean
  ) => {
    setHsv(nextHsv);
    setAlpha(nextA);
    setIntensity(nextI);
    const [r, g, b] = hsvToRgb(nextHsv[0], nextHsv[1], nextHsv[2]);
    setHexDraft(rgbToHex(r, g, b));
    const packed = packColor(nextHsv, nextA, nextI);
    if (commit) onCommit(packed);
    else onPreview?.(packed);
  };

  const startSurfaceDrag = (
    ev: React.PointerEvent<HTMLDivElement>,
    compute: (rx: number, ry: number) => { h: number; s: number; v: number; a: number }
  ) => {
    ev.preventDefault();
    const el = ev.currentTarget;
    el.setPointerCapture(ev.pointerId);
    const sample = (clientX: number, clientY: number) => {
      const rect = el.getBoundingClientRect();
      const rx = clamp01((clientX - rect.left) / Math.max(1, rect.width));
      const ry = clamp01((clientY - rect.top) / Math.max(1, rect.height));
      return compute(rx, ry);
    };
    let last = sample(ev.clientX, ev.clientY);
    applyInteractive([last.h, last.s, last.v], last.a, intensity, false);

    const ac = new AbortController();
    const { signal } = ac;
    const onMove = (e: PointerEvent) => {
      if (e.pointerId !== ev.pointerId) return;
      last = sample(e.clientX, e.clientY);
      applyInteractive([last.h, last.s, last.v], last.a, intensity, false);
    };
    el.addEventListener("pointermove", onMove, { signal });
    const end = (commit: boolean) => {
      ac.abort();
      if (el.hasPointerCapture(ev.pointerId)) el.releasePointerCapture(ev.pointerId);
      if (commit) applyInteractive([last.h, last.s, last.v], last.a, intensity, true);
      else onCancel?.();
    };
    el.addEventListener("pointerup", () => end(true), { signal });
    el.addEventListener("pointercancel", () => end(false), { signal });
  };

  const [dispR, dispG, dispB] = hsvToRgb(hsv[0], hsv[1], hsv[2]);
  const displayHex = rgbToHex(dispR, dispG, dispB);
  const pureHueHex = rgbToHex(...hsvToRgb(hsv[0], 1, 1));
  const swatchCss = `rgba(${Math.round(dispR * 255)}, ${Math.round(dispG * 255)}, ${Math.round(dispB * 255)}, ${alphaEnabled ? alpha : 1})`;

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        className="color-trigger"
        disabled={disabled}
        aria-label={label}
        aria-expanded={open}
        onClick={() => !disabled && setOpen((v) => !v)}
      >
        <span className="color-swatch-box">
          <span className="color-swatch-fill" style={{ background: swatchCss }} />
        </span>
        <span className="color-swatch-text">
          {displayHex}
          {alphaEnabled ? ` · ${Math.round(alpha * 100)}%` : ""}
        </span>
        {hdr && <span className="color-hdr-pill">HDR {intensity.toFixed(1)}×</span>}
      </button>

      {open &&
        createPortal(
          <div ref={popRef} className="prop-popover color-popover" style={{ left: pos.left, top: pos.top }}>
            <div
              className="color-sv-pad"
              style={{
                background: `linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, ${pureHueHex})`,
              }}
              onPointerDown={(ev) =>
                startSurfaceDrag(ev, (rx, ry) => ({ h: hsv[0], s: rx, v: 1 - ry, a: alpha }))
              }
            >
              <div
                className="color-sv-thumb"
                style={{ left: `${hsv[1] * 100}%`, top: `${(1 - hsv[2]) * 100}%` }}
              />
            </div>

            <div
              className="color-hue-bar"
              onPointerDown={(ev) =>
                startSurfaceDrag(ev, (rx) => ({ h: rx * 360, s: hsv[1], v: hsv[2], a: alpha }))
              }
            >
              <div className="color-bar-thumb" style={{ left: `${(hsv[0] / 360) * 100}%` }} />
            </div>

            {alphaEnabled && (
              <div
                className="color-alpha-bar"
                style={{
                  background: `linear-gradient(90deg, transparent, ${displayHex}), repeating-conic-gradient(#343b48 0% 25%, #1b2029 0% 50%) 50% / 8px 8px`,
                }}
                onPointerDown={(ev) =>
                  startSurfaceDrag(ev, (rx) => ({ h: hsv[0], s: hsv[1], v: hsv[2], a: rx }))
                }
              >
                <div className="color-bar-thumb" style={{ left: `${alpha * 100}%` }} />
              </div>
            )}

            <div className="color-inputs-row">
              {(["r", "g", "b"] as const).map((ch, idx) => (
                <DragNumberInput
                  key={ch}
                  axis={ch === "r" ? "x" : ch === "g" ? "y" : "z"}
                  label={ch.toUpperCase()}
                  value={idx === 0 ? dispR : idx === 1 ? dispG : dispB}
                  min={0}
                  max={1}
                  step={0.01}
                  speed={0.01}
                  onPreview={(v) => {
                    const rgb: [number, number, number] = [dispR, dispG, dispB];
                    rgb[idx] = v;
                    applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, false);
                  }}
                  onCommit={(v) => {
                    const rgb: [number, number, number] = [dispR, dispG, dispB];
                    rgb[idx] = v;
                    applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, true);
                  }}
                  onCancel={onCancel}
                />
              ))}
            </div>

            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
              <input
                type="text"
                aria-label="Hex 颜色"
                style={{ width: 82, fontFamily: "var(--font-mono)", fontSize: 11, height: 24 }}
                value={hexDraft}
                onChange={(e) => setHexDraft(e.target.value)}
                onBlur={() => {
                  const rgb = hexToRgb(hexDraft);
                  if (rgb) applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, true);
                  else setHexDraft(displayHex);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") e.currentTarget.blur();
                }}
              />
              {alphaEnabled && (
                <div style={{ flex: 1 }}>
                  <DragNumberInput
                    axis="A"
                    label="透明度"
                    value={alpha}
                    min={0}
                    max={1}
                    step={0.01}
                    speed={0.01}
                    onPreview={(a) => applyInteractive(hsv, a, intensity, false)}
                    onCommit={(a) => applyInteractive(hsv, a, intensity, true)}
                    onCancel={onCancel}
                  />
                </div>
              )}
              {hdr && (
                <div style={{ flex: 1 }}>
                  <DragNumberInput
                    axis="I"
                    label="HDR 强度"
                    value={intensity}
                    min={0}
                    max={64}
                    step={0.1}
                    speed={0.05}
                    unit="×"
                    onPreview={(i) => applyInteractive(hsv, alpha, i, false)}
                    onCommit={(i) => applyInteractive(hsv, alpha, i, true)}
                    onCancel={onCancel}
                  />
                </div>
              )}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};
