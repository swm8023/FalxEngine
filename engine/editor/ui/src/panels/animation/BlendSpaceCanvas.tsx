import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { snapToGrid, triangulateBlend2D, type BlendSample2D } from "@/core/animationCurveMath";

export const BLEND_CLIP_MIME = "text/falx-clip";

export type BlendSpaceCanvasProps = {
  samples: { x: number; y: number; clip: string }[];
  clips: string[];
  xParam: string;
  yParam: string;
  liveX: number;
  liveY: number;
  runtimeTriangles?: number[][][];
  readOnly?: boolean;
  onChangeSamples: (next: { x: number; y: number; clip: string }[], group?: string) => void;
  onScrubParams: (x: number, y: number) => void;
  onSelectSample?: (index: number) => void;
  selectedSample?: number;
};

type DomainBounds = { cx: number; cy: number; halfW: number; halfH: number };
type DragState =
  | { kind: "sample"; index: number; pointerId: number }
  | { kind: "scrub"; pointerId: number }
  | { kind: "pan"; pointerId: number; startClientX: number; startClientY: number; startPanX: number; startPanY: number };

const SNAP_OPTIONS = [
  { label: "关", value: 0 },
  { label: "0.1", value: 0.1 },
  { label: "0.25", value: 0.25 },
  { label: "0.5", value: 0.5 },
] as const;

const PAD_LEFT = 36;
const PAD_RIGHT = 14;
const PAD_TOP = 14;
const PAD_BOTTOM = 24;
const MIN_ZOOM = 0.4;
const MAX_ZOOM = 4.0;

function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

function computeFittedBounds(samples: BlendSample2D[]): DomainBounds {
  const valid = samples.filter((s) => Number.isFinite(s.x) && Number.isFinite(s.y));
  if (!valid.length) return { cx: 0, cy: 0, halfW: 1.25, halfH: 1.25 };
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const s of valid) {
    if (s.x < minX) minX = s.x;
    if (s.x > maxX) maxX = s.x;
    if (s.y < minY) minY = s.y;
    if (s.y > maxY) maxY = s.y;
  }
  const cx = (minX + maxX) * 0.5;
  const cy = (minY + maxY) * 0.5;
  const halfW = Math.max((maxX - minX) * 0.65, 1.0);
  const halfH = Math.max((maxY - minY) * 0.65, 1.0);
  return { cx, cy, halfW, halfH };
}

function niceStep(span: number, targetTicks: number): number {
  const raw = Math.max(span / Math.max(1, targetTicks), 1e-4);
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  const frac = raw / pow;
  if (frac <= 1) return pow;
  if (frac <= 2) return 2 * pow;
  if (frac <= 5) return 5 * pow;
  return 10 * pow;
}

function computeGridLines(min: number, max: number, snapStep: number): number[] {
  const span = max - min;
  if (!(span > 0)) return [];
  let step = snapStep > 0 ? snapStep : niceStep(span, 6);
  while (span / step > 16) step *= 2;
  const first = Math.ceil(min / step) * step;
  const lines: number[] = [];
  for (let v = first; v <= max + step * 1e-6 && lines.length < 32; v += step) {
    const clean = Number(v.toFixed(6));
    lines.push(Object.is(clean, -0) ? 0 : clean);
  }
  return lines;
}

function pointInTri2D(
  px: number,
  py: number,
  a: [number, number],
  b: [number, number],
  c: [number, number]
): boolean {
  const d1 = (b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0]);
  const d2 = (c[0] - b[0]) * (py - b[1]) - (c[1] - b[1]) * (px - b[0]);
  const d3 = (a[0] - c[0]) * (py - c[1]) - (a[1] - c[1]) * (px - c[0]);
  const eps = 1e-6;
  const hasNeg = d1 < -eps || d2 < -eps || d3 < -eps;
  const hasPos = d1 > eps || d2 > eps || d3 > eps;
  return !(hasNeg && hasPos);
}

function formatTick(v: number): string {
  if (Math.abs(v) < 1e-6) return "0";
  if (Math.abs(v) >= 100) return v.toFixed(0);
  if (Math.abs(v) >= 10) return Number(v.toFixed(1)).toString();
  return Number(v.toFixed(2)).toString();
}

export function BlendSpaceCanvas({
  samples,
  clips,
  xParam,
  yParam,
  liveX,
  liveY,
  runtimeTriangles,
  readOnly = false,
  onChangeSamples,
  onScrubParams,
  onSelectSample,
  selectedSample,
}: BlendSpaceCanvasProps) {
  const plotClipId = useId();
  const containerRef = useRef<HTMLDivElement>(null);
  const svgRef = useRef<SVGSVGElement>(null);
  const dragRef = useRef<DragState | null>(null);
  const frozenBoundsRef = useRef<DomainBounds | null>(null);
  const draggedClipRef = useRef<string | null>(null);

  const [size, setSize] = useState({ width: 320, height: 224 });
  const [camera, setCamera] = useState({ zoom: 1, panX: 0, panY: 0 });
  const [snapStep, setSnapStep] = useState<number>(0.25);
  const [draggingIndex, setDraggingIndex] = useState<number | null>(null);
  const [dropPreview, setDropPreview] = useState<{ x: number; y: number; clip: string } | null>(null);
  const { zoom, panX, panY } = camera;

  useEffect(() => {
    const el = containerRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (!entry) return;
      const w = Math.max(180, Math.round(entry.contentRect.width));
      const h = Math.max(180, Math.round(entry.contentRect.height));
      setSize((prev) => (prev.width === w && prev.height === h ? prev : { width: w, height: h }));
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const fittedBounds = useMemo(() => computeFittedBounds(samples), [samples]);
  const activeBase = draggingIndex !== null && frozenBoundsRef.current ? frozenBoundsRef.current : fittedBounds;

  const plotW = Math.max(40, size.width - PAD_LEFT - PAD_RIGHT);
  const plotH = Math.max(40, size.height - PAD_TOP - PAD_BOTTOM);

  const halfW = activeBase.halfW / zoom;
  const halfH = activeBase.halfH / zoom;
  const xMin = activeBase.cx + panX - halfW;
  const xMax = activeBase.cx + panX + halfW;
  const yMin = activeBase.cy + panY - halfH;
  const yMax = activeBase.cy + panY + halfH;

  const toPxX = useCallback(
    (x: number) => PAD_LEFT + ((x - xMin) / (xMax - xMin)) * plotW,
    [xMin, xMax, plotW]
  );
  const toPxY = useCallback(
    (y: number) => PAD_TOP + ((yMax - y) / (yMax - yMin)) * plotH,
    [yMin, yMax, plotH]
  );

  const clientToDomain = useCallback(
    (clientX: number, clientY: number, applySnap: boolean): { x: number; y: number } => {
      const rect = svgRef.current?.getBoundingClientRect();
      if (!rect || rect.width <= 0 || rect.height <= 0) return { x: 0, y: 0 };
      const sx = ((clientX - rect.left) / rect.width) * size.width;
      const sy = ((clientY - rect.top) / rect.height) * size.height;
      const u = (sx - PAD_LEFT) / plotW;
      const v = (sy - PAD_TOP) / plotH;
      const rawX = xMin + u * (xMax - xMin);
      const rawY = yMax - v * (yMax - yMin);
      const x = applySnap && snapStep > 0 ? snapToGrid(rawX, snapStep) : Number(rawX.toFixed(3));
      const y = applySnap && snapStep > 0 ? snapToGrid(rawY, snapStep) : Number(rawY.toFixed(3));
      return {
        x: Object.is(x, -0) ? 0 : x,
        y: Object.is(y, -0) ? 0 : y,
      };
    },
    [size.width, size.height, plotW, plotH, xMin, xMax, yMin, yMax, snapStep]
  );

  // Non-passive wheel listener for smooth pointer-anchored zoom (0.4x .. 4.0x).
  useEffect(() => {
    const el = svgRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
      const rect = el.getBoundingClientRect();
      const hasRect = rect.width > 0 && rect.height > 0;
      const sx = hasRect ? ((e.clientX - rect.left) / rect.width) * size.width : PAD_LEFT + plotW * 0.5;
      const sy = hasRect ? ((e.clientY - rect.top) / rect.height) * size.height : PAD_TOP + plotH * 0.5;
      const u = clamp((sx - PAD_LEFT) / plotW, 0, 1);
      const v = clamp((sy - PAD_TOP) / plotH, 0, 1);
      setCamera((prev) => {
        const nextZoom = clamp(Number((prev.zoom * factor).toFixed(3)), MIN_ZOOM, MAX_ZOOM);
        if (nextZoom === prev.zoom) return prev;
        const oldHalfW = activeBase.halfW / prev.zoom;
        const oldHalfH = activeBase.halfH / prev.zoom;
        const newHalfW = activeBase.halfW / nextZoom;
        const newHalfH = activeBase.halfH / nextZoom;
        const worldX = activeBase.cx + prev.panX - oldHalfW + u * 2 * oldHalfW;
        const worldY = activeBase.cy + prev.panY + oldHalfH - v * 2 * oldHalfH;
        return {
          zoom: nextZoom,
          panX: worldX - activeBase.cx + newHalfW - u * 2 * newHalfW,
          panY: worldY - activeBase.cy - newHalfH + v * 2 * newHalfH,
        };
      });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [activeBase.cx, activeBase.cy, activeBase.halfW, activeBase.halfH, plotW, plotH, size.width, size.height]);

  const useRuntimeTris =
    draggingIndex === null && Array.isArray(runtimeTriangles) && runtimeTriangles.length > 0;

  const triangles = useMemo(() => {
    if (useRuntimeTris && runtimeTriangles) {
      return runtimeTriangles
        .filter(
          (tri) =>
            Array.isArray(tri) &&
            tri.length === 3 &&
            tri.every((p) => Array.isArray(p) && p.length >= 2 && Number.isFinite(p[0]) && Number.isFinite(p[1]))
        )
        .map((tri) => [
          [tri[0][0], tri[0][1]] as [number, number],
          [tri[1][0], tri[1][1]] as [number, number],
          [tri[2][0], tri[2][1]] as [number, number],
        ]);
    }
    const indices = triangulateBlend2D(samples);
    return indices.map(([a, b, c]) => [
      [samples[a].x, samples[a].y] as [number, number],
      [samples[b].x, samples[b].y] as [number, number],
      [samples[c].x, samples[c].y] as [number, number],
    ]);
  }, [useRuntimeTris, runtimeTriangles, samples]);

  const hasDuplicates = useMemo(() => {
    for (let i = 0; i < samples.length; i++) {
      for (let j = i + 1; j < samples.length; j++) {
        if (
          Math.abs(samples[i].x - samples[j].x) <= 1e-4 &&
          Math.abs(samples[i].y - samples[j].y) <= 1e-4
        ) {
          return true;
        }
      }
    }
    return false;
  }, [samples]);

  const xGrid = useMemo(() => computeGridLines(xMin, xMax, snapStep), [xMin, xMax, snapStep]);
  const yGrid = useMemo(() => computeGridLines(yMin, yMax, snapStep), [yMin, yMax, snapStep]);

  const resetView = () => {
    setCamera({ zoom: 1, panX: 0, panY: 0 });
  };

  const handleSvgPointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    const svg = svgRef.current;
    if (!svg) return;
    if (e.button === 1 || (e.button === 0 && e.altKey)) {
      e.preventDefault();
      svg.setPointerCapture(e.pointerId);
      dragRef.current = {
        kind: "pan",
        pointerId: e.pointerId,
        startClientX: e.clientX,
        startClientY: e.clientY,
        startPanX: panX,
        startPanY: panY,
      };
      return;
    }
    if (e.button !== 0) return;
    svg.setPointerCapture(e.pointerId);
    dragRef.current = { kind: "scrub", pointerId: e.pointerId };
    const pt = clientToDomain(e.clientX, e.clientY, false);
    onScrubParams(pt.x, pt.y);
  };

  const handleSamplePointerDown = (index: number, e: React.PointerEvent<SVGGElement>) => {
    if (e.button !== 0 || e.altKey) return;
    e.stopPropagation();
    onSelectSample?.(index);
    if (readOnly) return;
    const svg = svgRef.current;
    if (!svg) return;
    frozenBoundsRef.current = fittedBounds;
    svg.setPointerCapture(e.pointerId);
    dragRef.current = { kind: "sample", index, pointerId: e.pointerId };
    setDraggingIndex(index);
  };

  const handleSvgPointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    if (drag.kind === "pan") {
      const rect = svgRef.current?.getBoundingClientRect();
      if (!rect || rect.width <= 0 || rect.height <= 0) return;
      const dxPx = ((e.clientX - drag.startClientX) / rect.width) * size.width;
      const dyPx = ((e.clientY - drag.startClientY) / rect.height) * size.height;
      const dxDom = (dxPx / plotW) * (xMax - xMin);
      const dyDom = (dyPx / plotH) * (yMax - yMin);
      setCamera((prev) => ({ ...prev, panX: drag.startPanX - dxDom, panY: drag.startPanY + dyDom }));
      return;
    }
    if (drag.kind === "scrub") {
      const pt = clientToDomain(e.clientX, e.clientY, false);
      onScrubParams(pt.x, pt.y);
      return;
    }
    if (drag.kind === "sample" && !readOnly) {
      const pt = clientToDomain(e.clientX, e.clientY, true);
      const current = samples[drag.index];
      if (!current || (current.x === pt.x && current.y === pt.y)) return;
      const next = samples.map((s, idx) => (idx === drag.index ? { ...s, x: pt.x, y: pt.y } : s));
      onChangeSamples(next, "blend2d-drag");
    }
  };

  const endDrag = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    dragRef.current = null;
    frozenBoundsRef.current = null;
    setDraggingIndex(null);
  };

  const handleSampleKeyDown = (index: number, e: React.KeyboardEvent<SVGGElement>) => {
    if (readOnly) return;
    const step = snapStep > 0 ? snapStep : 0.05;
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      e.stopPropagation();
      const next = samples.filter((_, i) => i !== index);
      onChangeSamples(next);
      return;
    }
    let dx = 0;
    let dy = 0;
    if (e.key === "ArrowLeft") dx = -step;
    else if (e.key === "ArrowRight") dx = step;
    else if (e.key === "ArrowUp") dy = step;
    else if (e.key === "ArrowDown") dy = -step;
    else return;
    e.preventDefault();
    e.stopPropagation();
    const s = samples[index];
    if (!s) return;
    const nx = snapStep > 0 ? snapToGrid(s.x + dx, snapStep) : Number((s.x + dx).toFixed(3));
    const ny = snapStep > 0 ? snapToGrid(s.y + dy, snapStep) : Number((s.y + dy).toFixed(3));
    const next = samples.map((item, i) => (i === index ? { ...item, x: nx, y: ny } : item));
    onChangeSamples(next, "blend2d-drag");
  };

  const handleDragOver = (e: React.DragEvent<HTMLDivElement>) => {
    if (readOnly) return;
    const hasClip = e.dataTransfer.types.includes(BLEND_CLIP_MIME) || !!draggedClipRef.current;
    if (!hasClip) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    const pt = clientToDomain(e.clientX, e.clientY, true);
    setDropPreview({ x: pt.x, y: pt.y, clip: draggedClipRef.current || "新样点" });
  };

  const handleDragLeave = (e: React.DragEvent<HTMLDivElement>) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
      setDropPreview(null);
    }
  };

  const handleDrop = (e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    const clipName = e.dataTransfer.getData(BLEND_CLIP_MIME) || draggedClipRef.current || "";
    setDropPreview(null);
    draggedClipRef.current = null;
    if (readOnly || !clipName) return;
    const pt = clientToDomain(e.clientX, e.clientY, true);
    const next = [...samples, { x: pt.x, y: pt.y, clip: clipName }];
    onChangeSamples(next);
    onSelectSample?.(next.length - 1);
  };

  const livePxX = toPxX(liveX);
  const livePxY = toPxY(liveY);
  const originX = toPxX(0);
  const originY = toPxY(0);

  return (
    <div
      className="ag-pad anim-blend2d-wrap"
      style={{
        padding: "var(--space-3)",
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-3)",
        border: "1px solid var(--border-default)",
        borderRadius: "var(--radius-md)",
        background: "var(--surface-1)",
      }}
    >
      {/* Toolbar */}
      <div
        className="ag-row"
        style={{
          justifyContent: "space-between",
          gap: "var(--space-2)",
          flexWrap: "wrap",
        }}
      >
        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <button
            type="button"
            aria-label="缩小画布"
            title="缩小画布"
            onClick={() =>
              setCamera((c) => ({ ...c, zoom: clamp(Number((c.zoom / 1.25).toFixed(2)), MIN_ZOOM, MAX_ZOOM) }))
            }
          >
            −
          </button>
          <output
            aria-label="画布缩放比例"
            style={{
              minWidth: "4.5ch",
              textAlign: "center",
              fontSize: "var(--text-xs)",
              fontFamily: "var(--font-mono)",
              color: "var(--text-secondary)",
            }}
          >
            {Math.round(zoom * 100)}%
          </output>
          <button
            type="button"
            aria-label="放大画布"
            title="放大画布"
            onClick={() =>
              setCamera((c) => ({ ...c, zoom: clamp(Number((c.zoom * 1.25).toFixed(2)), MIN_ZOOM, MAX_ZOOM) }))
            }
          >
            ＋
          </button>
          <button type="button" onClick={resetView} title="重置缩放与平移">
            重置视图
          </button>
        </div>

        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>吸附</span>
          <div className="ag-row" role="group" aria-label="网格吸附步长" style={{ gap: "var(--space-1)" }}>
            {SNAP_OPTIONS.map((opt) => (
              <button
                key={opt.label}
                type="button"
                aria-pressed={snapStep === opt.value}
                onClick={() => setSnapStep(opt.value)}
                style={{ paddingInline: "var(--space-2)", fontFamily: "var(--font-mono)" }}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>
      </div>

      {/* Interactive SVG Canvas */}
      <div
        ref={containerRef}
        className="anim-blend2d-canvas"
        onDragOver={handleDragOver}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
        style={{
          position: "relative",
          width: "100%",
          height: "228px",
          background: "var(--surface-0)",
          borderRadius: "var(--radius-sm)",
          border: dropPreview ? "1px dashed var(--kind-anim-graph)" : "1px solid var(--border-default)",
          overflow: "hidden",
        }}
      >
        <svg
          ref={svgRef}
          width={size.width}
          height={size.height}
          viewBox={`0 0 ${size.width} ${size.height}`}
          className="ag-domain"
          aria-label="二维混合空间交互画布"
          onPointerDown={handleSvgPointerDown}
          onPointerMove={handleSvgPointerMove}
          onPointerUp={endDrag}
          onLostPointerCapture={endDrag}
          style={{
            display: "block",
            width: "100%",
            height: "100%",
            touchAction: "none",
            userSelect: "none",
            cursor: draggingIndex !== null ? "grabbing" : "crosshair",
          }}
        >
          <defs>
            <clipPath id={plotClipId}>
              <rect x={PAD_LEFT} y={PAD_TOP} width={plotW} height={plotH} />
            </clipPath>
          </defs>

          {/* Plot background */}
          <rect
            x={PAD_LEFT}
            y={PAD_TOP}
            width={plotW}
            height={plotH}
            fill="var(--surface-canvas)"
            stroke="var(--border-subtle)"
            strokeWidth={1}
          />

          {/* Gridlines & axis ticks */}
          <g>
            {xGrid.map((gx) => {
              const px = toPxX(gx);
              return (
                <g key={`gx-${gx}`}>
                  <line
                    x1={px}
                    y1={PAD_TOP}
                    x2={px}
                    y2={PAD_TOP + plotH}
                    stroke={gx === 0 ? "var(--border-strong)" : "var(--border-subtle)"}
                    strokeWidth={gx === 0 ? 1.2 : 1}
                  />
                  <text
                    x={px}
                    y={size.height - 7}
                    textAnchor="middle"
                    fill="var(--text-muted)"
                    fontSize={10}
                    fontFamily="var(--font-mono)"
                  >
                    {formatTick(gx)}
                  </text>
                </g>
              );
            })}
            {yGrid.map((gy) => {
              const py = toPxY(gy);
              return (
                <g key={`gy-${gy}`}>
                  <line
                    x1={PAD_LEFT}
                    y1={py}
                    x2={PAD_LEFT + plotW}
                    y2={py}
                    stroke={gy === 0 ? "var(--border-strong)" : "var(--border-subtle)"}
                    strokeWidth={gy === 0 ? 1.2 : 1}
                  />
                  <text
                    x={PAD_LEFT - 5}
                    y={py + 3}
                    textAnchor="end"
                    fill="var(--text-muted)"
                    fontSize={10}
                    fontFamily="var(--font-mono)"
                  >
                    {formatTick(gy)}
                  </text>
                </g>
              );
            })}
          </g>

          {/* Clipped domain elements: origin axes, Delaunay triangles, live cursor, samples */}
          <g clipPath={`url(#${plotClipId})`}>
            {originX >= PAD_LEFT && originX <= PAD_LEFT + plotW && (
              <line
                x1={originX}
                y1={PAD_TOP}
                x2={originX}
                y2={PAD_TOP + plotH}
                stroke="var(--axis-y)"
                strokeOpacity={0.35}
                strokeWidth={1.2}
              />
            )}
            {originY >= PAD_TOP && originY <= PAD_TOP + plotH && (
              <line
                x1={PAD_LEFT}
                y1={originY}
                x2={PAD_LEFT + plotW}
                y2={originY}
                stroke="var(--axis-x)"
                strokeOpacity={0.35}
                strokeWidth={1.2}
              />
            )}

            {/* Triangulation mesh */}
            <g aria-label={useRuntimeTris ? "运行时混合三角形" : "实时 Delaunay 三角网"}>
              {triangles.map((tri, i) => {
                const inside = pointInTri2D(liveX, liveY, tri[0], tri[1], tri[2]);
                const pts = tri.map(([ax, ay]) => `${toPxX(ax).toFixed(1)},${toPxY(ay).toFixed(1)}`).join(" ");
                return (
                  <polygon
                    key={i}
                    points={pts}
                    data-active={inside ? "true" : "false"}
                    fill={inside ? "var(--kind-anim-graph-soft)" : "var(--accent-soft)"}
                    fillOpacity={inside ? 0.9 : 0.35}
                    stroke={inside ? "var(--kind-anim-graph)" : "var(--accent-border)"}
                    strokeWidth={inside ? 1.75 : 1.1}
                    style={{ pointerEvents: "none" }}
                  />
                );
              })}
            </g>

            {/* Live cursor crosshair */}
            <g style={{ pointerEvents: "none" }}>
              <line
                x1={livePxX}
                y1={PAD_TOP}
                x2={livePxX}
                y2={PAD_TOP + plotH}
                stroke="var(--kind-anim-graph)"
                strokeOpacity={0.38}
                strokeDasharray="3 3"
              />
              <line
                x1={PAD_LEFT}
                y1={livePxY}
                x2={PAD_LEFT + plotW}
                y2={livePxY}
                stroke="var(--kind-anim-graph)"
                strokeOpacity={0.38}
                strokeDasharray="3 3"
              />
              <circle
                cx={livePxX}
                cy={livePxY}
                r={8.5}
                fill="var(--kind-anim-graph-soft)"
                stroke="var(--kind-anim-graph)"
                strokeWidth={1}
              />
              <circle
                cx={livePxX}
                cy={livePxY}
                r={4.5}
                fill="var(--kind-anim-graph)"
                stroke="var(--surface-0)"
                strokeWidth={1.6}
              />
            </g>

            {/* Drop preview marker */}
            {dropPreview && (
              <g style={{ pointerEvents: "none" }}>
                <circle
                  cx={toPxX(dropPreview.x)}
                  cy={toPxY(dropPreview.y)}
                  r={10}
                  fill="var(--kind-anim-graph-soft)"
                  stroke="var(--kind-anim-graph)"
                  strokeWidth={1.6}
                  strokeDasharray="3 2"
                />
                <text
                  x={toPxX(dropPreview.x)}
                  y={toPxY(dropPreview.y) - 13}
                  textAnchor="middle"
                  fill="var(--kind-anim-graph)"
                  fontSize={10}
                  fontFamily="var(--font-mono)"
                >
                  + {dropPreview.clip} ({dropPreview.x}, {dropPreview.y})
                </text>
              </g>
            )}

            {/* Draggable sample vertices */}
            {samples.map((s, i) => {
              if (!Number.isFinite(s.x) || !Number.isFinite(s.y)) return null;
              const px = toPxX(s.x);
              const py = toPxY(s.y);
              const isSelected = selectedSample === i;
              const isDragging = draggingIndex === i;
              return (
                <g
                  key={i}
                  tabIndex={0}
                  role="button"
                  aria-label={`样点 ${i + 1} · ${s.clip || "未指定"} (${s.x}, ${s.y})`}
                  aria-pressed={isSelected}
                  data-sample-index={i}
                  onPointerDown={(e) => handleSamplePointerDown(i, e)}
                  onKeyDown={(e) => handleSampleKeyDown(i, e)}
                  style={{ cursor: readOnly ? "pointer" : isDragging ? "grabbing" : "grab", outline: "none" }}
                >
                  <title>{`${i + 1}. ${s.clip || "未指定"} (${s.x}, ${s.y})${readOnly ? "" : " · 拖拽移动 / Delete 删除"}`}</title>
                  <circle
                    cx={px}
                    cy={py}
                    r={isSelected || isDragging ? 10 : 8.5}
                    fill={isSelected ? "var(--accent)" : "var(--surface-3)"}
                    stroke={isSelected ? "var(--text-on-accent)" : "var(--accent-hover)"}
                    strokeWidth={isSelected ? 2 : 1.5}
                  />
                  <text
                    x={px}
                    y={py + 3.5}
                    textAnchor="middle"
                    fill={isSelected ? "var(--text-on-accent)" : "var(--text-primary)"}
                    fontSize={10}
                    fontWeight={600}
                    fontFamily="var(--font-mono)"
                    style={{ pointerEvents: "none" }}
                  >
                    {i + 1}
                  </text>
                  {s.clip && (
                    <text
                      x={px}
                      y={py + 20}
                      textAnchor="middle"
                      fill={isSelected ? "var(--accent-text)" : "var(--text-secondary)"}
                      fontSize={10}
                      fontFamily="var(--font-ui)"
                      stroke="var(--surface-0)"
                      strokeWidth={3}
                      paintOrder="stroke"
                      style={{ pointerEvents: "none" }}
                    >
                      {s.clip.length > 14 ? s.clip.slice(0, 13) + "…" : s.clip}
                    </text>
                  )}
                </g>
              );
            })}
          </g>

          {/* Axis labels */}
          <text
            x={PAD_LEFT + plotW - 4}
            y={PAD_TOP + plotH - 5}
            textAnchor="end"
            fill="var(--text-muted)"
            fontSize={10}
            fontFamily="var(--font-mono)"
            style={{ pointerEvents: "none" }}
          >
            X: {xParam || "x"}
          </text>
          <text
            x={PAD_LEFT + 5}
            y={PAD_TOP + 12}
            textAnchor="start"
            fill="var(--text-muted)"
            fontSize={10}
            fontFamily="var(--font-mono)"
            style={{ pointerEvents: "none" }}
          >
            Y: {yParam || "y"}
          </text>
        </svg>
      </div>

      {/* Status readout */}
      <div
        className="ag-row"
        style={{
          justifyContent: "space-between",
          fontSize: "var(--text-xs)",
          color: "var(--text-secondary)",
        }}
      >
        <output style={{ fontFamily: "var(--font-mono)", color: "var(--kind-anim-graph)" }}>
          {xParam || "X"} {liveX.toFixed(2)} · {yParam || "Y"} {liveY.toFixed(2)}
        </output>
        <small style={{ color: "var(--text-muted)" }}>
          {useRuntimeTris ? "运行时三角网" : "实时 Delaunay"} · {triangles.length} 三角形
          {readOnly ? " · 只读" : ""}
        </small>
      </div>

      {hasDuplicates && (
        <small role="alert" style={{ color: "var(--warn-text)" }}>
          存在重叠样点坐标，请拖动分离以避免运行时拒绝重复位置。
        </small>
      )}

      {/* Draggable clip chip strip */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-2)",
          borderTop: "1px solid var(--border-subtle)",
          paddingTop: "var(--space-2)",
        }}
      >
        <small style={{ color: "var(--text-muted)" }}>
          {readOnly ? "片段列表（只读）" : "拖入片段到画布添加样点 · 点击空画布拖动预览光标 · 滚轮缩放 / Alt+拖拽平移"}
        </small>
        <div
          className="ag-row"
          aria-label="可拖入混合空间的片段"
          style={{ gap: "var(--space-2)", flexWrap: "wrap" }}
        >
          {clips.length === 0 ? (
            <small style={{ color: "var(--text-disabled)" }}>暂无可用片段</small>
          ) : (
            clips.map((clipName) => (
              <span
                key={clipName}
                draggable={!readOnly}
                title={readOnly ? clipName : `拖动「${clipName}」到画布插入样点`}
                onDragStart={(e) => {
                  if (readOnly) return;
                  draggedClipRef.current = clipName;
                  e.dataTransfer.setData(BLEND_CLIP_MIME, clipName);
                  e.dataTransfer.setData("text/plain", clipName);
                  e.dataTransfer.effectAllowed = "copy";
                }}
                onDragEnd={() => {
                  draggedClipRef.current = null;
                  setDropPreview(null);
                }}
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "var(--space-1)",
                  padding: "2px var(--space-3)",
                  fontSize: "var(--text-xs)",
                  borderRadius: "var(--radius-pill)",
                  background: "var(--surface-2)",
                  border: "1px solid var(--border-default)",
                  color: "var(--text-primary)",
                  cursor: readOnly ? "default" : "grab",
                  userSelect: "none",
                }}
              >
                <span
                  aria-hidden="true"
                  style={{
                    width: "6px",
                    height: "6px",
                    borderRadius: "50%",
                    background: "var(--kind-anim)",
                    display: "inline-block",
                  }}
                />
                {clipName}
              </span>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
