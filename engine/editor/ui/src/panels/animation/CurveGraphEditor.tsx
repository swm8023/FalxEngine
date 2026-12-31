import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  bakeCurveToLinearKeys,
  evalEditableCurve,
  linearKeysToEditable,
  resolveBezierSegment,
  type CurveInterpolation,
  type EditableCurveKey,
} from "@/core/animationCurveMath";

export type CurveTargetBinding =
  | { kind: "material_param"; param: string; slot?: number | null }
  | { kind: "parameter"; name: string }
  | { kind: "ik_weight"; name: string }
  | { kind: "morph"; name: string };

export type CurveBindingItem = {
  curve: string;
  target: CurveTargetBinding;
  scale: number;
  bias: number;
};

export type CurveGraphEditorProps = {
  curves: { name: string; keys: [number, number][] }[];
  bindings: CurveBindingItem[];
  duration: number;
  cursor: number;
  parameters: string[];
  ikNames: string[];
  morphNames: string[];
  readOnly?: boolean;
  onUpdateCurve: (index: number, nextKeys: [number, number][], group?: string) => void;
  onAddCurve: (name: string) => void;
  onRemoveCurve: (index: number) => void;
  onUpdateBindings: (next: CurveBindingItem[]) => void;
  onScrubTime?: (t: number) => void;
};

const CURVE_STROKES = [
  "var(--kind-anim)",
  "var(--kind-anim-graph)",
  "var(--accent)",
  "var(--warn)",
  "var(--ok)",
  "var(--info)",
] as const;

const INTERP_LABELS: Record<CurveInterpolation, string> = {
  linear: "线性 Linear",
  bezier: "贝塞尔 Bezier",
  step: "阶梯 Step",
};

const TARGET_KIND_LABELS: Record<CurveTargetBinding["kind"], string> = {
  material_param: "材质参数",
  parameter: "图参数",
  ik_weight: "IK 权重",
  morph: "Morph 权重",
};

const PAD_LEFT = 46;
const PAD_RIGHT = 14;
const PAD_TOP = 20;
const PAD_BOTTOM = 22;

type CachedCurve = {
  sig: string;
  keys: EditableCurveKey[];
  mode: CurveInterpolation;
};

type DragTarget =
  | { kind: "scrub"; pointerId: number }
  | { kind: "key"; curveIndex: number; keyIndex: number; pointerId: number }
  | { kind: "tangent"; curveIndex: number; keyIndex: number; side: "in" | "out"; pointerId: number };

function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

function keysSignature(pairs: [number, number][]): string {
  return pairs.map(([t, v]) => `${Number(t.toFixed(6))},${Number(v.toFixed(6))}`).join(";");
}

function applyAutoTangents(keys: EditableCurveKey[]): EditableCurveKey[] {
  return keys.map((k, i) => {
    const prev = keys[i - 1];
    const next = keys[i + 1];
    let slope = 0;
    if (prev && next) {
      const dt = next.time - prev.time;
      const dPrev = k.value - prev.value;
      const dNext = next.value - k.value;
      if (dt > 1e-6 && dPrev * dNext > 0) {
        slope = (next.value - prev.value) / dt;
      }
    }
    const inDt = prev ? Math.max(0, (k.time - prev.time) / 3) : 0;
    const outDt = next ? Math.max(0, (next.time - k.time) / 3) : 0;
    return {
      ...k,
      inTangent: k.inTangent ?? (prev ? [-inDt, -slope * inDt] : undefined),
      outTangent: k.outTangent ?? (next ? [outDt, slope * outDt] : undefined),
    };
  });
}

function buildCurvePath(
  keys: EditableCurveKey[],
  toX: (t: number) => number,
  toY: (v: number) => number
): string {
  if (keys.length === 0) return "";
  const sorted = keys.slice().sort((a, b) => a.time - b.time);
  const parts: string[] = [`M ${toX(sorted[0].time).toFixed(2)} ${toY(sorted[0].value).toFixed(2)}`];
  for (let i = 0; i < sorted.length - 1; i++) {
    const k0 = sorted[i];
    const k1 = sorted[i + 1];
    const interp = k0.interp ?? "linear";
    if (interp === "step") {
      parts.push(`L ${toX(k1.time).toFixed(2)} ${toY(k0.value).toFixed(2)}`);
      parts.push(`L ${toX(k1.time).toFixed(2)} ${toY(k1.value).toFixed(2)}`);
    } else if (interp === "bezier") {
      const c = resolveBezierSegment(k0, k1);
      parts.push(
        `C ${toX(c.t1c).toFixed(2)} ${toY(c.v1c).toFixed(2)}, ` +
          `${toX(c.t2c).toFixed(2)} ${toY(c.v2c).toFixed(2)}, ` +
          `${toX(c.t1).toFixed(2)} ${toY(c.v1).toFixed(2)}`
      );
    } else {
      parts.push(`L ${toX(k1.time).toFixed(2)} ${toY(k1.value).toFixed(2)}`);
    }
  }
  return parts.join(" ");
}

function computeNiceTicks(min: number, max: number, count: number): number[] {
  const span = max - min;
  if (!(span > 0)) return [min];
  const raw = span / Math.max(1, count);
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  const frac = raw / pow;
  const step = frac <= 1 ? pow : frac <= 2 ? 2 * pow : frac <= 5 ? 5 * pow : 10 * pow;
  const start = Math.ceil(min / step) * step;
  const out: number[] = [];
  for (let v = start; v <= max + step * 1e-6 && out.length < 24; v += step) {
    const clean = Number(v.toFixed(6));
    out.push(Object.is(clean, -0) ? 0 : clean);
  }
  return out;
}

function makeNamedTarget(
  kind: "parameter" | "ik_weight" | "morph",
  name: string
): CurveTargetBinding {
  switch (kind) {
    case "parameter":
      return { kind: "parameter", name };
    case "ik_weight":
      return { kind: "ik_weight", name };
    case "morph":
      return { kind: "morph", name };
  }
}

function defaultTargetForKind(
  kind: CurveTargetBinding["kind"],
  parameters: string[],
  ikNames: string[],
  morphNames: string[]
): CurveTargetBinding {
  switch (kind) {
    case "material_param":
      return { kind: "material_param", param: "emissive_intensity", slot: null };
    case "parameter":
      return { kind: "parameter", name: parameters[0] ?? "" };
    case "ik_weight":
      return { kind: "ik_weight", name: ikNames[0] ?? "" };
    case "morph":
      return { kind: "morph", name: morphNames[0] ?? "" };
  }
}

function NumericInput({
  value,
  onChange,
  disabled,
  min,
  max,
  step = 0.01,
  ariaLabel,
}: {
  value: number;
  onChange: (next: number) => void;
  disabled?: boolean;
  min?: number;
  max?: number;
  step?: number;
  ariaLabel?: string;
}) {
  const [draft, setDraft] = useState<string>();
  return (
    <input
      type="number"
      aria-label={ariaLabel}
      disabled={disabled}
      min={min}
      max={max}
      step={step}
      value={draft ?? Number(value.toFixed(4))}
      onChange={(e) => {
        setDraft(e.target.value);
        const n = e.target.valueAsNumber;
        if (Number.isFinite(n)) {
          onChange(clamp(n, min ?? -Infinity, max ?? Infinity));
        }
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.blur();
      }}
      onBlur={() => setDraft(undefined)}
    />
  );
}

export function CurveGraphEditor({
  curves,
  bindings,
  duration,
  cursor,
  parameters,
  ikNames,
  morphNames,
  readOnly = false,
  onUpdateCurve,
  onAddCurve,
  onRemoveCurve,
  onUpdateBindings,
  onScrubTime,
}: CurveGraphEditorProps) {
  const plotClipId = useId();
  const chartBoxRef = useRef<HTMLDivElement>(null);
  const svgRef = useRef<SVGSVGElement>(null);
  const cacheRef = useRef<Map<string, CachedCurve>>(new Map());
  const dragRef = useRef<DragTarget | null>(null);

  const [expanded, setExpanded] = useState(false);
  const [size, setSize] = useState({ width: 520, height: 196 });
  const [activeIndex, setActiveIndex] = useState(0);
  const [selectedKey, setSelectedKey] = useState<number | null>(null);
  const [hiddenCurves, setHiddenCurves] = useState<Record<string, boolean>>({});
  const [yRange, setYRange] = useState<[number, number]>([-0.15, 1.15]);
  const [newCurveName, setNewCurveName] = useState("");
  const [revision, setRevision] = useState(0);

  const safeActive = curves.length > 0 ? clamp(activeIndex, 0, curves.length - 1) : -1;
  const chartHeight = expanded ? 304 : 188;

  useEffect(() => {
    const el = chartBoxRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const w = Math.max(240, Math.round(entry.contentRect.width));
      setSize((prev) => (prev.width === w && prev.height === chartHeight ? prev : { width: w, height: chartHeight }));
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [chartHeight]);

  useEffect(() => {
    setSize((prev) => (prev.height === chartHeight ? prev : { ...prev, height: chartHeight }));
  }, [chartHeight]);

  // Synchronize editable curve state against external curves prop while preserving Bezier handles.
  const editableCurves = useMemo(() => {
    void revision;
    const seen = new Map<string, number>();
    return curves.map((curve) => {
      const occ = seen.get(curve.name) ?? 0;
      seen.set(curve.name, occ + 1);
      const cacheKey = occ === 0 ? curve.name : `${curve.name}#${occ}`;
      const sig = keysSignature(curve.keys);
      const cached = cacheRef.current.get(cacheKey);
      if (cached && cached.sig === sig) {
        return cached;
      }
      const hydrated = linearKeysToEditable(curve.keys);
      const entry: CachedCurve = { sig, keys: hydrated, mode: "linear" };
      cacheRef.current.set(cacheKey, entry);
      return entry;
    });
  }, [curves, revision]);

  const safeDuration = useMemo(() => {
    let maxT = Math.max(duration, 0.001);
    for (const c of curves) {
      for (const [t] of c.keys) {
        if (Number.isFinite(t) && t > maxT) maxT = t;
      }
    }
    return maxT;
  }, [duration, curves]);

  const commitEditable = useCallback(
    (curveIndex: number, nextKeys: EditableCurveKey[], mode: CurveInterpolation, group?: string) => {
      const curve = curves[curveIndex];
      if (!curve || readOnly) return;
      let occ = 0;
      for (let i = 0; i < curveIndex; i++) {
        if (curves[i].name === curve.name) occ++;
      }
      const cacheKey = occ === 0 ? curve.name : `${curve.name}#${occ}`;
      const sorted = nextKeys.slice().sort((a, b) => a.time - b.time);
      const baked = bakeCurveToLinearKeys(sorted, 16);
      cacheRef.current.set(cacheKey, {
        sig: keysSignature(baked),
        keys: sorted,
        mode,
      });
      setRevision((r) => r + 1);
      onUpdateCurve(curveIndex, baked, group);
    },
    [curves, readOnly, onUpdateCurve]
  );

  const fitYRange = useCallback(() => {
    let minV = Infinity;
    let maxV = -Infinity;
    editableCurves.forEach((entry, idx) => {
      const name = curves[idx]?.name ?? "";
      if (hiddenCurves[name]) return;
      for (const k of entry.keys) {
        if (k.value < minV) minV = k.value;
        if (k.value > maxV) maxV = k.value;
        if (k.interp === "bezier") {
          if (k.outTangent) {
            const v = k.value + k.outTangent[1];
            if (v < minV) minV = v;
            if (v > maxV) maxV = v;
          }
          if (k.inTangent) {
            const v = k.value + k.inTangent[1];
            if (v < minV) minV = v;
            if (v > maxV) maxV = v;
          }
        }
      }
    });
    if (!Number.isFinite(minV) || !Number.isFinite(maxV)) {
      setYRange([-0.15, 1.15]);
      return;
    }
    const span = Math.max(maxV - minV, 0.25);
    const pad = span * 0.18;
    setYRange([Number((minV - pad).toFixed(3)), Number((maxV + pad).toFixed(3))]);
  }, [editableCurves, curves, hiddenCurves]);

  const zoomY = (factor: number) => {
    setYRange(([lo, hi]) => {
      const mid = (lo + hi) * 0.5;
      const half = clamp(((hi - lo) * 0.5) * factor, 0.05, 500);
      return [Number((mid - half).toFixed(3)), Number((mid + half).toFixed(3))];
    });
  };

  const plotW = Math.max(60, size.width - PAD_LEFT - PAD_RIGHT);
  const plotH = Math.max(60, size.height - PAD_TOP - PAD_BOTTOM);
  const [yMin, yMax] = yRange;

  const toX = useCallback((t: number) => PAD_LEFT + (clamp(t, 0, safeDuration) / safeDuration) * plotW, [safeDuration, plotW]);
  const toY = useCallback((v: number) => PAD_TOP + ((yMax - v) / Math.max(1e-6, yMax - yMin)) * plotH, [yMin, yMax, plotH]);

  const clientToChart = useCallback(
    (clientX: number, clientY: number) => {
      const rect = svgRef.current?.getBoundingClientRect();
      if (!rect || rect.width <= 0 || rect.height <= 0) return { t: 0, v: 0, sy: 0 };
      const sx = ((clientX - rect.left) / rect.width) * size.width;
      const sy = ((clientY - rect.top) / rect.height) * size.height;
      const t = clamp(((sx - PAD_LEFT) / plotW) * safeDuration, 0, safeDuration);
      const v = yMax - ((sy - PAD_TOP) / plotH) * (yMax - yMin);
      return {
        t: Number(t.toFixed(4)),
        v: Number(v.toFixed(4)),
        sy,
      };
    },
    [size.width, size.height, plotW, plotH, safeDuration, yMin, yMax]
  );

  const activeEntry = safeActive >= 0 ? editableCurves[safeActive] : undefined;
  const activeStroke = safeActive >= 0 ? CURVE_STROKES[safeActive % CURVE_STROKES.length] : CURVE_STROKES[0];

  const switchCurveMode = (mode: CurveInterpolation) => {
    if (safeActive < 0 || !activeEntry || readOnly) return;
    let nextKeys: EditableCurveKey[] = activeEntry.keys.map((k) => ({ ...k, interp: mode }));
    if (mode === "bezier") {
      nextKeys = applyAutoTangents(nextKeys);
    }
    commitEditable(safeActive, nextKeys, mode);
  };

  const removeKeyAt = useCallback(
    (curveIdx: number, keyIdx: number) => {
      if (readOnly) return;
      const entry = editableCurves[curveIdx];
      if (!entry || keyIdx < 0 || keyIdx >= entry.keys.length) return;
      const nextKeys = entry.keys.filter((_, i) => i !== keyIdx);
      setSelectedKey(null);
      commitEditable(curveIdx, nextKeys, entry.mode);
    },
    [editableCurves, readOnly, commitEditable]
  );

  const handleSvgPointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    if (e.button !== 0) return;
    const { t, sy } = clientToChart(e.clientX, e.clientY);
    if (sy <= PAD_TOP + 2 || e.shiftKey) {
      svgRef.current?.setPointerCapture(e.pointerId);
      dragRef.current = { kind: "scrub", pointerId: e.pointerId };
      onScrubTime?.(t);
    } else {
      setSelectedKey(null);
    }
  };

  const handleSvgDoubleClick = (e: React.MouseEvent<SVGSVGElement>) => {
    if (readOnly || safeActive < 0 || !activeEntry) return;
    const { t, v, sy } = clientToChart(e.clientX, e.clientY);
    if (sy < PAD_TOP || sy > PAD_TOP + plotH) return;
    const newKey: EditableCurveKey = { time: t, value: v, interp: activeEntry.mode };
    let nextKeys = [...activeEntry.keys, newKey].sort((a, b) => a.time - b.time);
    const insertedIdx = nextKeys.indexOf(newKey);
    if (activeEntry.mode === "bezier") {
      nextKeys = applyAutoTangents(nextKeys);
    }
    setSelectedKey(insertedIdx >= 0 ? insertedIdx : null);
    commitEditable(safeActive, nextKeys, activeEntry.mode);
  };

  const handleSvgPointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const { t, v } = clientToChart(e.clientX, e.clientY);

    if (drag.kind === "scrub") {
      onScrubTime?.(t);
      return;
    }

    if (readOnly) return;
    const entry = editableCurves[drag.curveIndex];
    if (!entry) return;

    if (drag.kind === "key") {
      const target = entry.keys[drag.keyIndex];
      if (!target) return;
      const moved: EditableCurveKey = { ...target, time: t, value: v };
      const next = entry.keys.map((k, i) => (i === drag.keyIndex ? moved : k));
      next.sort((a, b) => a.time - b.time);
      const nextIdx = next.indexOf(moved);
      drag.keyIndex = nextIdx;
      setSelectedKey(nextIdx);
      commitEditable(drag.curveIndex, next, entry.mode, "curve-drag");
      return;
    }

    if (drag.kind === "tangent") {
      const k = entry.keys[drag.keyIndex];
      if (!k) return;
      const prev = entry.keys[drag.keyIndex - 1];
      const nextK = entry.keys[drag.keyIndex + 1];
      const updated: EditableCurveKey = { ...k };
      if (drag.side === "out") {
        const maxDx = nextK ? Math.max(0, nextK.time - k.time) : safeDuration - k.time;
        const dx = clamp(t - k.time, 0, maxDx);
        const dy = v - k.value;
        updated.outTangent = [Number(dx.toFixed(4)), Number(dy.toFixed(4))];
        if (e.shiftKey && prev) {
          const maxIn = Math.max(0, k.time - prev.time);
          updated.inTangent = [-Math.min(dx, maxIn), Number((-dy).toFixed(4))];
        }
      } else {
        const maxIn = prev ? Math.max(0, k.time - prev.time) : k.time;
        const dx = clamp(t - k.time, -maxIn, 0);
        const dy = v - k.value;
        updated.inTangent = [Number(dx.toFixed(4)), Number(dy.toFixed(4))];
        if (e.shiftKey && nextK) {
          const maxOut = Math.max(0, nextK.time - k.time);
          updated.outTangent = [Math.min(-dx, maxOut), Number((-dy).toFixed(4))];
        }
      }
      const next = entry.keys.map((item, i) => (i === drag.keyIndex ? updated : item));
      commitEditable(drag.curveIndex, next, entry.mode, "curve-tangent-drag");
    }
  };

  const endDrag = (e: React.PointerEvent<SVGSVGElement>) => {
    if (dragRef.current?.pointerId === e.pointerId) {
      dragRef.current = null;
    }
  };

  const handleAddCurveSubmit = () => {
    if (readOnly) return;
    const trimmed = newCurveName.trim();
    const existing = new Set(curves.map((c) => c.name));
    let name = trimmed || "Curve";
    if (existing.has(name)) {
      let n = 2;
      while (existing.has(`${name}_${n}`)) n++;
      name = `${name}_${n}`;
    }
    onAddCurve(name);
    setActiveIndex(curves.length);
    setNewCurveName("");
  };

  const xTicks = useMemo(() => computeNiceTicks(0, safeDuration, 6), [safeDuration]);
  const yTicks = useMemo(() => computeNiceTicks(yMin, yMax, 5), [yMin, yMax]);

  const selectedKeyObj =
    activeEntry && selectedKey !== null && selectedKey >= 0 && selectedKey < activeEntry.keys.length
      ? activeEntry.keys[selectedKey]
      : null;

  const updateBinding = (idx: number, patch: Partial<CurveBindingItem>) => {
    if (readOnly) return;
    onUpdateBindings(bindings.map((b, i) => (i === idx ? { ...b, ...patch } : b)));
  };

  const addBinding = () => {
    if (readOnly) return;
    const defaultCurve = curves[safeActive]?.name ?? curves[0]?.name ?? "";
    const target: CurveTargetBinding =
      parameters.length > 0
        ? { kind: "parameter", name: parameters[0] }
        : morphNames.length > 0
          ? { kind: "morph", name: morphNames[0] }
          : { kind: "material_param", param: "emissive_intensity", slot: null };
    onUpdateBindings([...bindings, { curve: defaultCurve, target, scale: 1, bias: 0 }]);
  };

  const renderTargetField = (b: CurveBindingItem, idx: number) => {
    const t = b.target;
    if (t.kind === "material_param") {
      return (
        <>
          <label className="ag-field" style={{ flex: "1 1 110px" }}>
            参数
            <input
              type="text"
              disabled={readOnly}
              aria-label="材质参数名"
              placeholder="如 emissive_intensity"
              value={t.param}
              onChange={(e) =>
                updateBinding(idx, {
                  target: { kind: "material_param", param: e.target.value, slot: t.slot ?? null },
                })
              }
            />
          </label>
          <label className="ag-field" style={{ flex: "0 1 82px" }}>
            槽位
            <input
              type="number"
              min={0}
              step={1}
              disabled={readOnly}
              aria-label="材质槽位"
              placeholder="全部"
              value={t.slot ?? ""}
              onChange={(e) => {
                const raw = e.target.value.trim();
                const parsed = raw === "" ? null : Math.max(0, Math.trunc(Number(raw)));
                updateBinding(idx, {
                  target: {
                    kind: "material_param",
                    param: t.param,
                    slot: parsed !== null && Number.isFinite(parsed) ? parsed : null,
                  },
                });
              }}
            />
          </label>
        </>
      );
    }

    const list = t.kind === "parameter" ? parameters : t.kind === "ik_weight" ? ikNames : morphNames;
    const label = t.kind === "parameter" ? "参数" : t.kind === "ik_weight" ? "IK 约束" : "Morph";
    if (list.length > 0) {
      const missing = t.name && !list.includes(t.name);
      return (
        <label className="ag-field" style={{ flex: "1 1 120px" }}>
          {label}
          <select
            disabled={readOnly}
            aria-label={label}
            aria-invalid={!!missing}
            value={t.name}
            onChange={(e) => updateBinding(idx, { target: makeNamedTarget(t.kind, e.target.value) })}
          >
            {!t.name && <option value="">请选择…</option>}
            {missing && <option value={t.name}>缺失 · {t.name}</option>}
            {list.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </select>
        </label>
      );
    }

    return (
      <label className="ag-field" style={{ flex: "1 1 120px" }}>
        {label}
        <input
          type="text"
          disabled={readOnly}
          aria-label={label}
          placeholder={`输入${label}名称`}
          value={t.name}
          onChange={(e) => updateBinding(idx, { target: makeNamedTarget(t.kind, e.target.value) })}
        />
      </label>
    );
  };

  return (
    <section
      className="anim-curve-editor"
      aria-label="多曲线图表编辑器"
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-3)",
        padding: "var(--space-3)",
        background: "var(--surface-1)",
        border: "1px solid var(--border-default)",
        borderRadius: "var(--radius-md)",
      }}
    >
      {/* Top toolbar */}
      <div className="ag-row" style={{ justifyContent: "space-between", gap: "var(--space-2)" }}>
        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <strong style={{ fontSize: "var(--text-sm)", color: "var(--text-primary)" }}>曲线图表</strong>
          <button
            type="button"
            aria-pressed={expanded}
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? "收起高度" : "展开高度"}
          </button>
          {activeEntry && (
            <div className="ag-row" role="group" aria-label="曲线插值模式" style={{ gap: "var(--space-1)" }}>
              {(["linear", "bezier", "step"] as CurveInterpolation[]).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  disabled={readOnly}
                  aria-pressed={activeEntry.mode === mode}
                  onClick={() => switchCurveMode(mode)}
                >
                  {INTERP_LABELS[mode]}
                </button>
              ))}
            </div>
          )}
        </div>

        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <button type="button" aria-label="Y轴缩小" title="放大 Y 轴范围" onClick={() => zoomY(1.3)}>
            Y−
          </button>
          <button type="button" aria-label="Y轴放大" title="缩小 Y 轴范围" onClick={() => zoomY(1 / 1.3)}>
            Y＋
          </button>
          <button type="button" onClick={fitYRange}>
            自动适配 Y
          </button>
          <output
            style={{
              fontSize: "var(--text-xs)",
              fontFamily: "var(--font-mono)",
              color: "var(--text-muted)",
            }}
          >
            [{yMin.toFixed(2)}, {yMax.toFixed(2)}]
          </output>
        </div>
      </div>

      {/* Multi-curve visibility legend + inline add */}
      <div className="ag-row" style={{ gap: "var(--space-2)", flexWrap: "wrap" }}>
        {curves.map((curve, idx) => {
          const stroke = CURVE_STROKES[idx % CURVE_STROKES.length];
          const visible = !hiddenCurves[curve.name];
          const isActive = idx === safeActive;
          const liveVal = editableCurves[idx] ? evalEditableCurve(editableCurves[idx].keys, cursor) : 0;
          return (
            <div
              key={`${curve.name}-${idx}`}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "var(--space-2)",
                padding: "2px var(--space-2)",
                borderRadius: "var(--radius-sm)",
                background: isActive ? "var(--accent-soft)" : "var(--surface-2)",
                border: `1px solid ${isActive ? "var(--accent-border)" : "var(--border-default)"}`,
              }}
            >
              <input
                type="checkbox"
                aria-label={`显示曲线 ${curve.name}`}
                checked={visible}
                onChange={(e) =>
                  setHiddenCurves((prev) => ({ ...prev, [curve.name]: !e.target.checked }))
                }
              />
              <span
                aria-hidden="true"
                style={{
                  width: "8px",
                  height: "8px",
                  borderRadius: "50%",
                  background: stroke,
                  display: "inline-block",
                  opacity: visible ? 1 : 0.35,
                }}
              />
              <button
                type="button"
                aria-pressed={isActive}
                onClick={() => {
                  setActiveIndex(idx);
                  setSelectedKey(null);
                }}
                style={{
                  background: "transparent",
                  borderColor: "transparent",
                  padding: "0 var(--space-1)",
                  minHeight: "18px",
                }}
              >
                {curve.name}
              </button>
              <code
                style={{
                  fontSize: "var(--text-2xs)",
                  color: stroke,
                  fontFamily: "var(--font-mono)",
                }}
              >
                {liveVal.toFixed(2)}
              </code>
              {!readOnly && (
                <button
                  type="button"
                  className="ag-remove"
                  aria-label={`删除曲线 ${curve.name}`}
                  onClick={() => {
                    setSelectedKey(null);
                    onRemoveCurve(idx);
                  }}
                >
                  ×
                </button>
              )}
            </div>
          );
        })}

        {!readOnly && (
          <div className="ag-row" style={{ gap: "var(--space-1)" }}>
            <input
              type="text"
              aria-label="新曲线名称"
              placeholder="新曲线名…"
              value={newCurveName}
              onChange={(e) => setNewCurveName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  handleAddCurveSubmit();
                }
              }}
              style={{ width: "110px", height: "var(--h-compact)", fontSize: "var(--text-xs)" }}
            />
            <button type="button" onClick={handleAddCurveSubmit}>
              ＋ 曲线
            </button>
          </div>
        )}
      </div>

      {/* Interactive SVG Multi-Curve Graph */}
      <div
        ref={chartBoxRef}
        style={{
          position: "relative",
          width: "100%",
          height: `${chartHeight}px`,
          background: "var(--surface-0)",
          border: "1px solid var(--border-default)",
          borderRadius: "var(--radius-sm)",
          overflow: "hidden",
        }}
      >
        <svg
          ref={svgRef}
          width={size.width}
          height={size.height}
          viewBox={`0 0 ${size.width} ${size.height}`}
          aria-label="多曲线编辑画布"
          onPointerDown={handleSvgPointerDown}
          onPointerMove={handleSvgPointerMove}
          onPointerUp={endDrag}
          onLostPointerCapture={endDrag}
          onDoubleClick={handleSvgDoubleClick}
          style={{
            display: "block",
            width: "100%",
            height: "100%",
            touchAction: "none",
            userSelect: "none",
            cursor: "crosshair",
          }}
        >
          <defs>
            <clipPath id={plotClipId}>
              <rect x={PAD_LEFT} y={PAD_TOP} width={plotW} height={plotH} />
            </clipPath>
          </defs>

          {/* Top scrubber ruler strip */}
          <rect
            x={PAD_LEFT}
            y={0}
            width={plotW}
            height={PAD_TOP}
            fill="var(--surface-2)"
            style={{ cursor: "ew-resize" }}
          />
          <rect
            x={PAD_LEFT}
            y={PAD_TOP}
            width={plotW}
            height={plotH}
            fill="var(--surface-canvas)"
            stroke="var(--border-subtle)"
          />

          {/* Y grid + ticks */}
          {yTicks.map((yv) => {
            const py = toY(yv);
            const isRef = yv === 0 || yv === 1;
            return (
              <g key={`yt-${yv}`}>
                <line
                  x1={PAD_LEFT}
                  y1={py}
                  x2={PAD_LEFT + plotW}
                  y2={py}
                  stroke={isRef ? "var(--border-strong)" : "var(--border-subtle)"}
                  strokeDasharray={yv === 1 ? "4 3" : undefined}
                />
                <text
                  x={PAD_LEFT - 6}
                  y={py + 3}
                  textAnchor="end"
                  fill="var(--text-muted)"
                  fontSize={10}
                  fontFamily="var(--font-mono)"
                >
                  {Number(yv.toFixed(2))}
                </text>
              </g>
            );
          })}

          {/* X grid + ticks */}
          {xTicks.map((xv) => {
            const px = toX(xv);
            return (
              <g key={`xt-${xv}`}>
                <line
                  x1={px}
                  y1={PAD_TOP}
                  x2={px}
                  y2={PAD_TOP + plotH}
                  stroke="var(--border-subtle)"
                />
                <text
                  x={px}
                  y={size.height - 6}
                  textAnchor="middle"
                  fill="var(--text-muted)"
                  fontSize={10}
                  fontFamily="var(--font-mono)"
                >
                  {xv.toFixed(2)}s
                </text>
              </g>
            );
          })}

          {/* Curves */}
          <g clipPath={`url(#${plotClipId})`}>
            {editableCurves.map((entry, idx) => {
              const curve = curves[idx];
              if (!curve || hiddenCurves[curve.name]) return null;
              const stroke = CURVE_STROKES[idx % CURVE_STROKES.length];
              const isActive = idx === safeActive;
              const d = buildCurvePath(entry.keys, toX, toY);
              if (!d) return null;
              return (
                <path
                  key={`path-${idx}-${curve.name}`}
                  d={d}
                  fill="none"
                  stroke={stroke}
                  strokeWidth={isActive ? 2.2 : 1.5}
                  strokeOpacity={isActive ? 1 : 0.55}
                  style={{ cursor: "pointer" }}
                  onClick={(e) => {
                    e.stopPropagation();
                    setActiveIndex(idx);
                    setSelectedKey(null);
                  }}
                />
              );
            })}

            {/* Playback cursor line */}
            <line
              x1={toX(cursor)}
              y1={PAD_TOP}
              x2={toX(cursor)}
              y2={PAD_TOP + plotH}
              stroke="var(--warn-text)"
              strokeWidth={1.3}
              style={{ pointerEvents: "none" }}
            />

            {/* Active curve Bezier handles & keyframe dots */}
            {activeEntry &&
              safeActive >= 0 &&
              !hiddenCurves[curves[safeActive]?.name ?? ""] &&
              activeEntry.keys.map((k, kIdx) => {
                const kx = toX(k.time);
                const ky = toY(k.value);
                const isSel = selectedKey === kIdx;
                const prev = activeEntry.keys[kIdx - 1];
                const next = activeEntry.keys[kIdx + 1];
                const showOut = !!next && (k.interp ?? "linear") === "bezier";
                const showIn = !!prev && (prev.interp ?? "linear") === "bezier";
                const outSeg = showOut && next ? resolveBezierSegment(k, next) : null;
                const inSeg = showIn && prev ? resolveBezierSegment(prev, k) : null;

                return (
                  <g key={`k-${kIdx}`}>
                    {/* Incoming Bezier handle */}
                    {inSeg && (
                      <g opacity={isSel ? 1 : 0.55}>
                        <line
                          x1={kx}
                          y1={ky}
                          x2={toX(inSeg.t2c)}
                          y2={toY(inSeg.v2c)}
                          stroke={activeStroke}
                          strokeWidth={1.1}
                          strokeDasharray="3 2"
                        />
                        <circle
                          cx={toX(inSeg.t2c)}
                          cy={toY(inSeg.v2c)}
                          r={4.5}
                          fill="var(--surface-0)"
                          stroke={activeStroke}
                          strokeWidth={1.6}
                          aria-label={`关键点 ${kIdx + 1} 入切线柄`}
                          style={{ cursor: readOnly ? "default" : "grab" }}
                          onPointerDown={(e) => {
                            if (e.button !== 0 || readOnly) return;
                            e.stopPropagation();
                            svgRef.current?.setPointerCapture(e.pointerId);
                            setSelectedKey(kIdx);
                            dragRef.current = {
                              kind: "tangent",
                              curveIndex: safeActive,
                              keyIndex: kIdx,
                              side: "in",
                              pointerId: e.pointerId,
                            };
                          }}
                        />
                      </g>
                    )}

                    {/* Outgoing Bezier handle */}
                    {outSeg && (
                      <g opacity={isSel ? 1 : 0.55}>
                        <line
                          x1={kx}
                          y1={ky}
                          x2={toX(outSeg.t1c)}
                          y2={toY(outSeg.v1c)}
                          stroke={activeStroke}
                          strokeWidth={1.1}
                          strokeDasharray="3 2"
                        />
                        <circle
                          cx={toX(outSeg.t1c)}
                          cy={toY(outSeg.v1c)}
                          r={4.5}
                          fill="var(--surface-0)"
                          stroke={activeStroke}
                          strokeWidth={1.6}
                          aria-label={`关键点 ${kIdx + 1} 出切线柄`}
                          style={{ cursor: readOnly ? "default" : "grab" }}
                          onPointerDown={(e) => {
                            if (e.button !== 0 || readOnly) return;
                            e.stopPropagation();
                            svgRef.current?.setPointerCapture(e.pointerId);
                            setSelectedKey(kIdx);
                            dragRef.current = {
                              kind: "tangent",
                              curveIndex: safeActive,
                              keyIndex: kIdx,
                              side: "out",
                              pointerId: e.pointerId,
                            };
                          }}
                        />
                      </g>
                    )}

                    {/* Keyframe point */}
                    <circle
                      tabIndex={0}
                      role="button"
                      aria-label={`关键点 ${kIdx + 1} (${k.time.toFixed(3)}s, ${k.value.toFixed(3)})`}
                      aria-pressed={isSel}
                      cx={kx}
                      cy={ky}
                      r={isSel ? 6 : 4.8}
                      fill={isSel ? "var(--text-on-accent)" : activeStroke}
                      stroke={isSel ? activeStroke : "var(--surface-0)"}
                      strokeWidth={isSel ? 2.2 : 1.5}
                      style={{ cursor: readOnly ? "pointer" : "grab", outline: "none" }}
                      onPointerDown={(e) => {
                        if (e.button !== 0) return;
                        e.stopPropagation();
                        setSelectedKey(kIdx);
                        if (readOnly) return;
                        svgRef.current?.setPointerCapture(e.pointerId);
                        dragRef.current = {
                          kind: "key",
                          curveIndex: safeActive,
                          keyIndex: kIdx,
                          pointerId: e.pointerId,
                        };
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        removeKeyAt(safeActive, kIdx);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Delete" || e.key === "Backspace") {
                          e.preventDefault();
                          e.stopPropagation();
                          removeKeyAt(safeActive, kIdx);
                        }
                      }}
                    >
                      <title>{`t=${k.time.toFixed(3)}s, v=${k.value.toFixed(3)}${readOnly ? "" : " · 拖拽编辑 / 右键或 Delete 删除"}`}</title>
                    </circle>
                  </g>
                );
              })}
          </g>

          {/* Top scrubber triangle indicator */}
          <polygon
            points={`${toX(cursor) - 5},2 ${toX(cursor) + 5},2 ${toX(cursor)},14`}
            fill="var(--warn-text)"
            style={{ pointerEvents: "none" }}
          />
          <text
            x={PAD_LEFT + 4}
            y={13}
            fill="var(--text-muted)"
            fontSize={10}
            fontFamily="var(--font-mono)"
            style={{ pointerEvents: "none" }}
          >
            t = {cursor.toFixed(3)}s / {safeDuration.toFixed(3)}s
          </text>
        </svg>
      </div>

      {/* Selected key fine-tune strip */}
      {selectedKeyObj && selectedKey !== null && activeEntry && safeActive >= 0 ? (
        <div
          className="ag-row"
          style={{
            padding: "var(--space-2) var(--space-3)",
            background: "var(--surface-2)",
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-subtle)",
            gap: "var(--space-3)",
          }}
        >
          <strong style={{ fontSize: "var(--text-xs)", color: activeStroke }}>
            {curves[safeActive]?.name} #{selectedKey + 1}
          </strong>
          <label className="ag-field" style={{ maxWidth: "120px" }}>
            时间
            <NumericInput
              key={`t-${safeActive}-${selectedKey}`}
              disabled={readOnly}
              ariaLabel="关键点时间"
              min={0}
              max={safeDuration}
              step={0.01}
              value={selectedKeyObj.time}
              onChange={(clampedT) => {
                const updated = { ...selectedKeyObj, time: clampedT };
                const next = activeEntry.keys.map((k, i) => (i === selectedKey ? updated : k));
                next.sort((a, b) => a.time - b.time);
                setSelectedKey(next.indexOf(updated));
                commitEditable(safeActive, next, activeEntry.mode, "curve-key-input");
              }}
            />
          </label>
          <label className="ag-field" style={{ maxWidth: "120px" }}>
            数值
            <NumericInput
              key={`v-${safeActive}-${selectedKey}`}
              disabled={readOnly}
              ariaLabel="关键点数值"
              step={0.01}
              value={selectedKeyObj.value}
              onChange={(nextV) => {
                const next = activeEntry.keys.map((k, i) =>
                  i === selectedKey ? { ...k, value: nextV } : k
                );
                commitEditable(safeActive, next, activeEntry.mode, "curve-key-input");
              }}
            />
          </label>
          <label className="ag-field" style={{ maxWidth: "145px" }}>
            段模式
            <select
              disabled={readOnly}
              aria-label="关键点段插值模式"
              value={selectedKeyObj.interp ?? "linear"}
              onChange={(e) => {
                const interp = e.target.value as CurveInterpolation;
                let next = activeEntry.keys.map((k, i) =>
                  i === selectedKey ? { ...k, interp } : k
                );
                if (interp === "bezier") next = applyAutoTangents(next);
                commitEditable(safeActive, next, activeEntry.mode);
              }}
            >
              {(["linear", "bezier", "step"] as CurveInterpolation[]).map((m) => (
                <option key={m} value={m}>
                  {INTERP_LABELS[m]}
                </option>
              ))}
            </select>
          </label>
          {!readOnly && (
            <button type="button" onClick={() => removeKeyAt(safeActive, selectedKey)}>
              删除关键点
            </button>
          )}
        </div>
      ) : (
        <small style={{ color: "var(--text-muted)" }}>
          {curves.length === 0
            ? "点击「＋ 曲线」创建浮点曲线后可编辑关键点与目标绑定。"
            : "双击画布插入关键点 · 拖拽点位或贝塞尔切线柄（按住 Shift 镜像）· 右键/Delete 删除 · 拖动顶部标尺定位时间"}
        </small>
      )}

      {/* Inline CurveBinding Editor */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-2)",
          borderTop: "1px solid var(--border-default)",
          paddingTop: "var(--space-3)",
        }}
      >
        <div className="ag-row" style={{ justifyContent: "space-between" }}>
          <strong style={{ fontSize: "var(--text-xs)", color: "var(--text-primary)" }}>
            曲线目标绑定（CurveBinding · {bindings.length}）
          </strong>
          {!readOnly && (
            <button type="button" onClick={addBinding} disabled={curves.length === 0}>
              ＋ 添加绑定
            </button>
          )}
        </div>

        {bindings.length === 0 ? (
          <small style={{ color: "var(--text-muted)" }}>
            尚未配置曲线目标绑定。可将曲线输出映射至材质参数、图参数、IK 权重或 Morph 目标。
          </small>
        ) : (
          bindings.map((binding, idx) => {
            const curveMissing = binding.curve && !curves.some((c) => c.name === binding.curve);
            return (
              <div
                key={idx}
                className="ag-item"
                style={{
                  padding: "var(--space-2) var(--space-3)",
                  gap: "var(--space-2)",
                }}
              >
                <div className="ag-row" style={{ gap: "var(--space-2)" }}>
                  <label className="ag-field" style={{ flex: "1 1 110px" }}>
                    曲线
                    <select
                      disabled={readOnly}
                      aria-label="绑定源曲线"
                      aria-invalid={!!curveMissing}
                      value={binding.curve}
                      onChange={(e) => updateBinding(idx, { curve: e.target.value })}
                    >
                      {!binding.curve && <option value="">请选择…</option>}
                      {curveMissing && <option value={binding.curve}>缺失 · {binding.curve}</option>}
                      {curves.map((c, ci) => (
                        <option key={`${c.name}-${ci}`} value={c.name}>
                          {c.name}
                        </option>
                      ))}
                    </select>
                  </label>

                  <label className="ag-field" style={{ flex: "0 1 124px" }}>
                    目标
                    <select
                      disabled={readOnly}
                      aria-label="绑定目标类型"
                      value={binding.target.kind}
                      onChange={(e) => {
                        const nextKind = e.target.value as CurveTargetBinding["kind"];
                        updateBinding(idx, {
                          target: defaultTargetForKind(nextKind, parameters, ikNames, morphNames),
                        });
                      }}
                    >
                      {(Object.keys(TARGET_KIND_LABELS) as CurveTargetBinding["kind"][]).map((k) => (
                        <option key={k} value={k}>
                          {TARGET_KIND_LABELS[k]}
                        </option>
                      ))}
                    </select>
                  </label>

                  {renderTargetField(binding, idx)}

                  <label className="ag-field" style={{ flex: "0 1 86px" }}>
                    缩放
                    <NumericInput
                      disabled={readOnly}
                      ariaLabel="曲线绑定缩放"
                      step={0.1}
                      value={binding.scale}
                      onChange={(n) => updateBinding(idx, { scale: n })}
                    />
                  </label>

                  <label className="ag-field" style={{ flex: "0 1 86px" }}>
                    偏置
                    <NumericInput
                      disabled={readOnly}
                      ariaLabel="曲线绑定偏置"
                      step={0.1}
                      value={binding.bias}
                      onChange={(n) => updateBinding(idx, { bias: n })}
                    />
                  </label>

                  {!readOnly && (
                    <button
                      type="button"
                      className="ag-remove"
                      aria-label={`删除绑定 ${idx + 1}`}
                      onClick={() => onUpdateBindings(bindings.filter((_, i) => i !== idx))}
                    >
                      ×
                    </button>
                  )}
                </div>
              </div>
            );
          })
        )}
      </div>
    </section>
  );
}
