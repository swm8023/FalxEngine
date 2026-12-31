import React, { useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui";
import { Popover } from "@/components/ui/Popover";
import { DragNumberInput } from "./DragNumberInput";
import { SliderInput } from "./SliderInput";

export interface ColorInputProps {
  id?: string;
  label?: string;
  value: number[];
  hasAlpha?: boolean;
  hdr?: boolean;
  /** Optional upper limit per channel (defaults to 1 for sRGB, or 64 for HDR intensity). */
  maxChannel?: number;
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
  if (/^[0-9a-fA-F]{3}$/.test(clean)) {
    return [
      parseInt(clean[0] + clean[0], 16) / 255,
      parseInt(clean[1] + clean[1], 16) / 255,
      parseInt(clean[2] + clean[2], 16) / 255,
    ];
  }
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
  let r = 0,
    g = 0,
    b = 0;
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
  maxChannel,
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

  const intensityMax = maxChannel ?? (hdr ? 16 : 1);
  const intensity0 = hdr ? Math.max(1, r0, g0, b0) : 1;
  const nr0 = clamp01(r0 / intensity0);
  const ng0 = clamp01(g0 / intensity0);
  const nb0 = clamp01(b0 / intensity0);

  const [open, setOpen] = useState(false);
  const [unitMode, setUnitMode] = useState<"0-1" | "0-255">("0-1");
  const [hsv, setHsv] = useState<[number, number, number]>(() => rgbToHsv(nr0, ng0, nb0));
  const [alpha, setAlpha] = useState(a0);
  const [intensity, setIntensity] = useState(intensity0);
  const [hexDraft, setHexDraft] = useState(() => rgbToHex(nr0, ng0, nb0));

  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const activeDragCancelRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!open) {
      setHsv(rgbToHsv(nr0, ng0, nb0));
      setAlpha(a0);
      setIntensity(intensity0);
      setHexDraft(rgbToHex(nr0, ng0, nb0));
    }
  }, [nr0, ng0, nb0, a0, intensity0, open]);

  useEffect(() => () => activeDragCancelRef.current?.(), []);

  const packColor = (nextHsv: [number, number, number], nextA: number, nextI: number): number[] => {
    const [r, g, b] = hsvToRgb(nextHsv[0], nextHsv[1], nextHsv[2]);
    const scale = hdr ? Math.max(0, Math.min(intensityMax, nextI)) : 1;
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
    if (disabled || ev.button !== 0 || !ev.isPrimary) return;
    ev.preventDefault();
    const el = ev.currentTarget;
    const doc = el.ownerDocument;
    const win = doc.defaultView ?? window;
    const { pointerId } = ev;

    const initialHsv: [number, number, number] = [...hsv];
    const initialAlpha = alpha;
    const initialIntensity = intensity;

    el.setPointerCapture(pointerId);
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
      if (e.pointerId !== pointerId) return;
      last = sample(e.clientX, e.clientY);
      applyInteractive([last.h, last.s, last.v], last.a, intensity, false);
    };

    const finish = (commit: boolean) => {
      ac.abort();
      activeDragCancelRef.current = null;
      if (el.hasPointerCapture(pointerId)) el.releasePointerCapture(pointerId);
      if (commit) {
        applyInteractive([last.h, last.s, last.v], last.a, intensity, true);
      } else {
        setHsv(initialHsv);
        setAlpha(initialAlpha);
        setIntensity(initialIntensity);
        const [r, g, b] = hsvToRgb(initialHsv[0], initialHsv[1], initialHsv[2]);
        setHexDraft(rgbToHex(r, g, b));
        onCancel?.();
      }
    };

    const cancel = () => finish(false);
    activeDragCancelRef.current = cancel;

    const onUp = (e: PointerEvent) => {
      if (e.pointerId === pointerId) finish(true);
    };
    el.addEventListener("pointermove", onMove, { signal });
    el.addEventListener("pointerup", onUp, { signal });
    el.addEventListener("pointercancel", cancel, { signal });
    el.addEventListener("lostpointercapture", cancel, { signal });
    win.addEventListener("blur", cancel, { signal });
    win.addEventListener(
      "keydown",
      (e) => {
        if (e.key !== "Escape") return;
        e.preventDefault();
        e.stopImmediatePropagation();
        cancel();
      },
      { signal, capture: true }
    );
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

      <Popover
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={triggerRef.current}
        placement="bottom-end"
        className="prop-popover color-popover"
        role="dialog"
        aria-label={label ? `${label} 拾色器` : "拾色器"}
      >
        <div className="color-pop-header">
          <Badge tone={hdr ? "warn" : "info"}>{hdr ? "HDR · Linear" : "sRGB"}</Badge>
          <div className="color-mode-switch" role="group" aria-label="数值显示模式">
            <button
              type="button"
              className={`color-mode-btn${unitMode === "0-1" ? " active" : ""}`}
              onClick={() => setUnitMode("0-1")}
            >
              0–1
            </button>
            <button
              type="button"
              className={`color-mode-btn${unitMode === "0-255" ? " active" : ""}`}
              onClick={() => setUnitMode("0-255")}
            >
              0–255
            </button>
          </div>
        </div>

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
              background: `linear-gradient(90deg, transparent, ${displayHex}), repeating-conic-gradient(var(--surface-3) 0% 25%, var(--surface-0) 0% 50%) 50% / 8px 8px`,
            }}
            onPointerDown={(ev) =>
              startSurfaceDrag(ev, (rx) => ({ h: hsv[0], s: hsv[1], v: hsv[2], a: rx }))
            }
          >
            <div className="color-bar-thumb" style={{ left: `${alpha * 100}%` }} />
          </div>
        )}

        <div className="color-inputs-row">
          {(["r", "g", "b"] as const).map((ch, idx) => {
            const rawCh = idx === 0 ? dispR : idx === 1 ? dispG : dispB;
            const isByte = unitMode === "0-255";
            const shownVal = isByte ? Math.round(rawCh * 255) : rawCh;
            const updateCh = (v: number, commit: boolean) => {
              const rgb: [number, number, number] = [dispR, dispG, dispB];
              rgb[idx] = clamp01(isByte ? v / 255 : v);
              applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, commit);
            };
            return (
              <DragNumberInput
                key={ch}
                axis={ch}
                label={ch.toUpperCase()}
                value={shownVal}
                integer={isByte}
                min={0}
                max={isByte ? 255 : 1}
                step={isByte ? 1 : 0.01}
                speed={isByte ? 1 : 0.01}
                onPreview={(v) => updateCh(v, false)}
                onCommit={(v) => updateCh(v, true)}
                onCancel={onCancel}
              />
            );
          })}
        </div>

        <div className="color-hex-row">
          <input
            type="text"
            aria-label="Hex 颜色"
            className="color-hex-input"
            value={hexDraft}
            onChange={(e) => {
              const raw = e.target.value;
              setHexDraft(raw);
              if (/^#?[0-9a-fA-F]{6}$/.test(raw.trim())) {
                const rgb = hexToRgb(raw);
                if (rgb) applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, false);
              }
            }}
            onBlur={() => {
              const rgb = hexToRgb(hexDraft);
              if (rgb) applyInteractive(rgbToHsv(rgb[0], rgb[1], rgb[2]), alpha, intensity, true);
              else setHexDraft(displayHex);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                e.currentTarget.blur();
              } else if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                setHexDraft(displayHex);
                onCancel?.();
                e.currentTarget.blur();
              }
            }}
          />
          {alphaEnabled && (
            <div style={{ flex: 1, minWidth: 0 }}>
              <DragNumberInput
                axis="a"
                label="透明度"
                value={unitMode === "0-255" ? Math.round(alpha * 255) : alpha}
                integer={unitMode === "0-255"}
                min={0}
                max={unitMode === "0-255" ? 255 : 1}
                step={unitMode === "0-255" ? 1 : 0.01}
                speed={unitMode === "0-255" ? 1 : 0.01}
                onPreview={(a) => applyInteractive(hsv, unitMode === "0-255" ? a / 255 : a, intensity, false)}
                onCommit={(a) => applyInteractive(hsv, unitMode === "0-255" ? a / 255 : a, intensity, true)}
                onCancel={onCancel}
              />
            </div>
          )}
        </div>

        {hdr && (
          <div className="color-hdr-row">
            <span className="color-hdr-label">HDR 强度</span>
            <SliderInput
              label="HDR 强度"
              value={intensity}
              min={0}
              max={intensityMax}
              step={0.1}
              precision={2}
              unit="×"
              disabled={disabled}
              onPreview={(i) => applyInteractive(hsv, alpha, i, false)}
              onCommit={(i) => applyInteractive(hsv, alpha, i, true)}
              onCancel={onCancel}
            />
          </div>
        )}
      </Popover>
    </>
  );
};
