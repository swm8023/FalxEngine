import React, { useEffect, useMemo, useRef, useState } from "react";
import { GPU_SCOPE_FLAG, GPU_WORK_KIND, MODULE_ID, TRACK_KIND } from "./profilerBinary.ts";
import type {
  CounterBucket,
  FrameOverviewBar,
  ResolvedModule,
  ResolvedTrack,
  ViewportQueryResult,
  ViewportScopeBar,
} from "./profilerStoreCore.ts";

interface ProfilerTimelineCanvasProps {
  viewport: ViewportQueryResult | null;
  viewStartNs: number;
  viewEndNs: number;
  selectedScopeUid: number | null;
  selectedTimeNs: number | null;
  brushedRange: [number, number] | null;
  brushMode: boolean;
  onChangeView: (startNs: number, endNs: number, userInitiated: boolean) => void;
  onCanvasWidthChange: (widthPx: number) => void;
  onSelectScope: (bar: ViewportScopeBar | null) => void;
  onSelectCurveTime: (timeNs: number) => void;
  onSelectRange: (range: [number, number] | null) => void;
  onJumpToFrame: (frame: FrameOverviewBar) => void;
}

const DEFAULT_LABEL_W = 148;
const RULER_H = 22;
const MODULE_H = 22;
const TRACK_HEADER_H = 20;
const SCOPE_ROW_H = 18;
const SCOPE_GAP_Y = 2;
const COUNTER_H = 50;
const COMBINED_COUNTER_H = 58;
const MARKER_LANE_H = 26;

const DRAW_CALLS_COLOR = "#f59e0b";
const TRIANGLES_COLOR = "#38bdf8";

interface LayoutModuleRow {
  kind: "module";
  module: ResolvedModule;
  y: number;
  h: number;
  collapsed: boolean;
}

interface LayoutTrackRow {
  kind: "track";
  track: ResolvedTrack;
  module: ResolvedModule;
  y: number;
  h: number;
  headerH: number;
  collapsed: boolean;
}

interface LayoutCombinedRenderingRow {
  kind: "combinedRendering";
  module: ResolvedModule;
  drawCallsTrack: ResolvedTrack | null;
  trianglesTrack: ResolvedTrack | null;
  y: number;
  h: number;
  headerH: number;
  collapsed: boolean;
}

type LayoutRow = LayoutModuleRow | LayoutTrackRow | LayoutCombinedRenderingRow;

interface HitScope {
  bar: ViewportScopeBar;
  x: number;
  y: number;
  w: number;
  h: number;
}

interface HitToggle {
  kind: "module" | "track" | "combinedRendering";
  id: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

interface TooltipInfo {
  x: number;
  y: number;
  title: string;
  lines: string[];
}

function hashColor(name: string): string {
  let h = 2166136261;
  for (let i = 0; i < name.length; i++) {
    h ^= name.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const hue = Math.abs(h) % 360;
  return `hsl(${hue}, 56%, 40%)`;
}

function gpuBarColor(workKind: number): string {
  if (workKind === GPU_WORK_KIND.Compute) return "#7c3aed";
  if (workKind === GPU_WORK_KIND.Copy) return "#059669";
  return "#0284c7";
}

function gpuDerivedBarColor(name: string): string {
  let h = 2166136261;
  for (let i = 0; i < name.length; i++) {
    h ^= name.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const hue = 175 + (Math.abs(h) % 65);
  return `hsl(${hue}, 34%, 30%)`;
}

function fmtNs(ns: number): string {
  if (!Number.isFinite(ns)) return "0";
  if (Math.abs(ns) >= 1_000_000_000) return `${(ns / 1_000_000_000).toFixed(3)} s`;
  if (Math.abs(ns) >= 1_000_000) return `${(ns / 1_000_000).toFixed(2)} ms`;
  if (Math.abs(ns) >= 1_000) return `${(ns / 1_000).toFixed(1)} µs`;
  return `${Math.round(ns)} ns`;
}

function fmtCompactVal(v: number): string {
  if (!Number.isFinite(v)) return "0";
  if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(1)}M`;
  if (v >= 10_000) return `${(v / 1_000).toFixed(1)}k`;
  return Number.isInteger(v) ? v.toLocaleString() : v.toFixed(1);
}

function niceStepNs(spanNs: number, maxTicks: number): number {
  const raw = Math.max(1, spanNs / Math.max(2, maxTicks));
  const pow = Math.pow(10, Math.floor(Math.log10(raw)));
  const norm = raw / pow;
  if (norm <= 1) return pow;
  if (norm <= 2) return 2 * pow;
  if (norm <= 5) return 5 * pow;
  return 10 * pow;
}

function isBuiltinRenderingRole(name: string): "drawCalls" | "triangles" | "hidden" | null {
  const lower = name.trim().toLowerCase();
  if (lower === "draw calls" || lower === "drawcalls") return "drawCalls";
  if (lower === "triangles") return "triangles";
  if (lower === "dispatch" || lower === "dispatches" || lower === "render passes" || lower === "renderpasses") {
    return "hidden";
  }
  return null;
}

function findNearestBucket(buckets: CounterBucket[], targetNs: number): CounterBucket | null {
  if (buckets.length === 0) return null;
  let nearest = buckets[0];
  let bestD = Math.abs(nearest.timeNs - targetNs);
  for (let i = 1; i < buckets.length; i++) {
    const d = Math.abs(buckets[i].timeNs - targetNs);
    if (d < bestD) {
      bestD = d;
      nearest = buckets[i];
    }
  }
  return nearest;
}

export const ProfilerTimelineCanvas: React.FC<ProfilerTimelineCanvasProps> = ({
  viewport,
  viewStartNs,
  viewEndNs,
  selectedScopeUid,
  selectedTimeNs,
  brushedRange,
  brushMode,
  onChangeView,
  onCanvasWidthChange,
  onSelectScope,
  onSelectCurveTime,
  onSelectRange,
  onJumpToFrame,
}) => {
  const overviewWrapRef = useRef<HTMLDivElement>(null);
  const overviewCanvasRef = useRef<HTMLCanvasElement>(null);
  const timelineWrapRef = useRef<HTMLDivElement>(null);
  const timelineCanvasRef = useRef<HTMLCanvasElement>(null);

  const [size, setSize] = useState({ w: 800, h: 240, ovW: 800, ovH: 34, laneW: DEFAULT_LABEL_W });
  const laneW = size.laneW;
  const [scrollY, setScrollY] = useState(0);
  const [collapsedModules, setCollapsedModules] = useState<Set<number>>(() => new Set());
  const [collapsedTracks, setCollapsedTracks] = useState<Set<number>>(() => new Set());
  const [combinedCollapsed, setCombinedCollapsed] = useState(false);
  const [hoverX, setHoverX] = useState<number | null>(null);
  const [tooltip, setTooltip] = useState<TooltipInfo | null>(null);
  const [dragState, setDragState] = useState<{
    mode: "pan" | "brush";
    startX: number;
    startY: number;
    startScrollY: number;
    origStartNs: number;
    origEndNs: number;
    anchorNs: number;
    moved: boolean;
  } | null>(null);

  const hitScopesRef = useRef<HitScope[]>([]);
  const hitTogglesRef = useRef<HitToggle[]>([]);
  const layoutRowsRef = useRef<LayoutRow[]>([]);

  useEffect(() => {
    const tl = timelineWrapRef.current;
    const ov = overviewWrapRef.current;
    if (!tl || !ov) return;
    const readLaneW = (w: number): number => {
      const panel = (tl.closest(".prof-panel") as HTMLElement | null) ?? tl;
      const win = panel.ownerDocument?.defaultView ?? window;
      const raw = win.getComputedStyle(panel).getPropertyValue("--tl-lane-w").trim();
      const parsed = Number.parseFloat(raw);
      if (Number.isFinite(parsed) && parsed >= 64) {
        return Math.round(Math.max(72, Math.min(220, parsed)));
      }
      return w <= 640 ? 92 : DEFAULT_LABEL_W;
    };
    const update = () => {
      const tr = tl.getBoundingClientRect();
      const or = ov.getBoundingClientRect();
      const w = Math.max(200, Math.floor(tr.width));
      const h = Math.max(100, Math.floor(tr.height));
      const ovW = Math.max(200, Math.floor(or.width));
      const ovH = Math.max(30, Math.floor(or.height));
      const nextLaneW = readLaneW(w);
      setSize((prev) =>
        prev.w === w && prev.h === h && prev.ovW === ovW && prev.ovH === ovH && prev.laneW === nextLaneW
          ? prev
          : { w, h, ovW, ovH, laneW: nextLaneW }
      );
      onCanvasWidthChange(Math.max(100, w - nextLaneW));
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(tl);
    ro.observe(ov);
    return () => ro.disconnect();
  }, [onCanvasWidthChange]);

  const layout = useMemo(() => {
    const rows: LayoutRow[] = [];
    if (!viewport) return { rows, totalHeight: RULER_H };
    let y = RULER_H;
    const tracksByMod = new Map<number, ResolvedTrack[]>();
    for (const t of viewport.tracks) {
      let arr = tracksByMod.get(t.moduleId);
      if (!arr) {
        arr = [];
        tracksByMod.set(t.moduleId, arr);
      }
      arr.push(t);
    }

    for (const mod of viewport.modules) {
      const modTracks = tracksByMod.get(mod.id) || [];
      const modCollapsed = collapsedModules.has(mod.id);
      rows.push({ kind: "module", module: mod, y, h: MODULE_H, collapsed: modCollapsed });
      y += MODULE_H;
      if (modCollapsed) continue;

      if (mod.id === MODULE_ID.Rendering) {
        let drawCallsTrack: ResolvedTrack | null = null;
        let trianglesTrack: ResolvedTrack | null = null;
        const extraTracks: ResolvedTrack[] = [];
        for (const track of modTracks) {
          if (track.kind === TRACK_KIND.Counter) {
            const role = isBuiltinRenderingRole(track.name);
            if (role === "drawCalls") {
              drawCallsTrack = track;
              continue;
            }
            if (role === "triangles") {
              trianglesTrack = track;
              continue;
            }
            if (role === "hidden") {
              // Dispatch & Render Passes are omitted from timeline curves and shown in the right sidebar on click.
              continue;
            }
          }
          extraTracks.push(track);
        }

        if (drawCallsTrack || trianglesTrack) {
          const totalH = TRACK_HEADER_H + (combinedCollapsed ? 0 : COMBINED_COUNTER_H);
          rows.push({
            kind: "combinedRendering",
            module: mod,
            drawCallsTrack,
            trianglesTrack,
            y,
            h: totalH,
            headerH: TRACK_HEADER_H,
            collapsed: combinedCollapsed,
          });
          y += totalH;
        }

        for (const track of extraTracks) {
          const trCollapsed = collapsedTracks.has(track.id);
          const bodyH = trCollapsed
            ? 0
            : track.kind === TRACK_KIND.Counter
            ? COUNTER_H
            : track.kind === TRACK_KIND.MarkerLane
            ? MARKER_LANE_H
            : ((viewport.trackMaxDepth[track.id] ?? 0) + 1) * (SCOPE_ROW_H + SCOPE_GAP_Y) + 4;
          const totalH = TRACK_HEADER_H + bodyH;
          rows.push({
            kind: "track",
            track,
            module: mod,
            y,
            h: totalH,
            headerH: TRACK_HEADER_H,
            collapsed: trCollapsed,
          });
          y += totalH;
        }
        continue;
      }

      const orderedTracks = [...modTracks].sort((a, b) => {
        const rank = (k: number) => (k === TRACK_KIND.MarkerLane ? 1 : 0);
        return rank(a.kind) - rank(b.kind) || a.id - b.id;
      });

      for (const track of orderedTracks) {
        const trCollapsed = collapsedTracks.has(track.id);
        let bodyH = 0;
        if (!trCollapsed) {
          if (track.kind === TRACK_KIND.Counter) {
            bodyH = COUNTER_H;
          } else if (track.kind === TRACK_KIND.MarkerLane) {
            bodyH = MARKER_LANE_H;
          } else {
            const maxD = viewport.trackMaxDepth[track.id] ?? 0;
            bodyH = (maxD + 1) * (SCOPE_ROW_H + SCOPE_GAP_Y) + 4;
          }
        }
        const totalH = TRACK_HEADER_H + bodyH;
        rows.push({
          kind: "track",
          track,
          module: mod,
          y,
          h: totalH,
          headerH: TRACK_HEADER_H,
          collapsed: trCollapsed,
        });
        y += totalH;
      }
    }
    return { rows, totalHeight: y + 12 };
  }, [viewport, collapsedModules, collapsedTracks, combinedCollapsed]);

  layoutRowsRef.current = layout.rows;

  const maxScrollY = Math.max(0, layout.totalHeight - size.h);
  const clampedScrollY = Math.min(scrollY, maxScrollY);

  // Draw Frame Overview Strip
  useEffect(() => {
    const canvas = overviewCanvasRef.current;
    if (!canvas) return;
    const dpr = canvas.ownerDocument.defaultView?.devicePixelRatio || 1;
    canvas.width = Math.floor(size.ovW * dpr);
    canvas.height = Math.floor(size.ovH * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const w = size.ovW;
    const h = size.ovH;
    ctx.fillStyle = "#12151c";
    ctx.fillRect(0, 0, w, h);

    ctx.fillStyle = "#181c24";
    ctx.fillRect(0, 0, laneW, h);
    ctx.strokeStyle = "#2d333f";
    ctx.beginPath();
    ctx.moveTo(laneW + 0.5, 0);
    ctx.lineTo(laneW + 0.5, h);
    ctx.stroke();

    ctx.save();
    ctx.beginPath();
    ctx.rect(0, 0, laneW - 4, h);
    ctx.clip();
    ctx.fillStyle = "#a1abbc";
    ctx.font = "600 10.5px Inter, Segoe UI, sans-serif";
    ctx.fillText(laneW <= 104 ? "帧耗时" : "帧耗时概览", 8, 14);
    ctx.fillStyle = "#6c7687";
    ctx.font = "10px JetBrains Mono, Consolas, monospace";
    const frameCount = viewport?.frameOverview.length ?? 0;
    ctx.fillText(laneW <= 104 ? `${frameCount} 帧` : `${frameCount} 帧 · 单击跳转`, 8, 27);
    ctx.restore();

    const plotX = laneW + 4;
    const plotW = Math.max(10, w - plotX - 4);
    const bars = viewport?.frameOverview ?? [];
    if (bars.length === 0) return;

    const maxMs = Math.max(33.3, ...bars.map((b) => b.totalMs));
    const drawGuide = (ms: number, label: string, color: string) => {
      const gy = h - 4 - Math.min(1, ms / maxMs) * (h - 10);
      ctx.strokeStyle = color;
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(plotX, gy);
      ctx.lineTo(plotX + plotW, gy);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = color;
      ctx.font = "9px JetBrains Mono, monospace";
      ctx.fillText(label, plotX + 3, Math.max(10, gy - 2));
    };
    drawGuide(16.67, "16.7ms", "rgba(34,197,94,0.45)");
    drawGuide(33.33, "33.3ms", "rgba(245,158,11,0.5)");

    const barW = Math.max(2, Math.min(14, plotW / bars.length));
    const step = plotW / bars.length;
    const visStartIdx = bars.findIndex((b) => b.endNs >= viewStartNs);
    let visEndIdx = -1;
    for (let i = bars.length - 1; i >= 0; i--) {
      if (bars[i].startNs <= viewEndNs) {
        visEndIdx = i;
        break;
      }
    }

    for (let i = 0; i < bars.length; i++) {
      const b = bars[i];
      const bx = plotX + i * step;
      const bh = Math.max(2, (b.totalMs / maxMs) * (h - 10));
      ctx.fillStyle = b.isSpike
        ? "#ef4444"
        : b.totalMs > 33.3
        ? "#f59e0b"
        : b.totalMs > 16.7
        ? "#eab308"
        : "#22c55e";
      ctx.fillRect(bx, h - 4 - bh, Math.max(1.5, barW - 1), bh);
    }

    if (visStartIdx >= 0 && visEndIdx >= visStartIdx) {
      const x0 = plotX + visStartIdx * step;
      const x1 = plotX + (visEndIdx + 1) * step;
      ctx.fillStyle = "rgba(59, 130, 246, 0.2)";
      ctx.fillRect(x0, 1, Math.max(4, x1 - x0), h - 2);
      ctx.strokeStyle = "rgba(96, 165, 250, 0.85)";
      ctx.lineWidth = 1.5;
      ctx.strokeRect(x0 + 0.5, 1.5, Math.max(4, x1 - x0 - 1), h - 3);
      ctx.lineWidth = 1;
    }
  }, [viewport, size.ovW, size.ovH, laneW, viewStartNs, viewEndNs]);

  // Draw Main Synchronized Timeline Canvas
  useEffect(() => {
    const canvas = timelineCanvasRef.current;
    if (!canvas) return;
    const dpr = canvas.ownerDocument.defaultView?.devicePixelRatio || 1;
    canvas.width = Math.floor(size.w * dpr);
    canvas.height = Math.floor(size.h * dpr);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const w = size.w;
    const h = size.h;
    const plotW = Math.max(10, w - laneW);
    const spanNs = Math.max(1, viewEndNs - viewStartNs);
    const nsToX = (ns: number) => laneW + ((ns - viewStartNs) / spanNs) * plotW;
    const originNs = viewport && Number.isFinite(viewport.minTimeNs) ? viewport.minTimeNs : viewStartNs;

    hitScopesRef.current = [];
    hitTogglesRef.current = [];

    ctx.fillStyle = "#0e1015";
    ctx.fillRect(0, 0, w, h);

    ctx.save();
    ctx.beginPath();
    ctx.rect(0, RULER_H, w, h - RULER_H);
    ctx.clip();

    const drawCounterSeries = (
      buckets: CounterBucket[],
      maxVal: number,
      bodyY: number,
      bodyH: number,
      strokeColor: string,
      bandFill: string
    ) => {
      if (buckets.length === 0) return;
      const effMax = Math.max(1, maxVal);
      const valToY = (v: number) =>
        bodyY + bodyH - 6 - (Math.max(0, v) / effMax) * (bodyH - 12);

      ctx.fillStyle = bandFill;
      for (const b of buckets) {
        if (b.missing) continue;
        const bx = nsToX(b.timeNs);
        const yTop = valToY(b.max);
        const yBot = valToY(b.min);
        ctx.fillRect(bx - 1, yTop, 2.5, Math.max(1.5, yBot - yTop));
      }

      ctx.strokeStyle = strokeColor;
      ctx.lineWidth = 1.6;
      ctx.beginPath();
      let started = false;
      for (const b of buckets) {
        if (b.missing) {
          started = false;
          continue;
        }
        const bx = nsToX(b.timeNs);
        const by = valToY(b.avg);
        if (!started) {
          ctx.moveTo(bx, by);
          started = true;
        } else {
          ctx.lineTo(bx, by);
        }
      }
      ctx.stroke();
      ctx.lineWidth = 1;
    };

    for (const row of layout.rows) {
      const ry = row.y - clampedScrollY;
      if (ry + row.h < RULER_H || ry > h) continue;

      if (row.kind === "module") {
        ctx.fillStyle = "#181c24";
        ctx.fillRect(0, ry, w, row.h);
        ctx.strokeStyle = "#262c38";
        ctx.beginPath();
        ctx.moveTo(0, ry + row.h - 0.5);
        ctx.lineTo(w, ry + row.h - 0.5);
        ctx.stroke();

        ctx.fillStyle = row.module.color;
        ctx.fillRect(0, ry + 3, 3, row.h - 6);
        ctx.save();
        ctx.beginPath();
        ctx.rect(0, ry, laneW - 4, row.h);
        ctx.clip();
        ctx.fillStyle = "#e4e8ef";
        ctx.font = "600 11px Inter, Segoe UI, sans-serif";
        ctx.fillText(`${row.collapsed ? "▸" : "▾"} ${row.module.name}`, 8, ry + 15);
        ctx.restore();
        hitTogglesRef.current.push({
          kind: "module",
          id: row.module.id,
          x: 0,
          y: ry,
          w: laneW,
          h: row.h,
        });
        continue;
      }

      if (row.kind === "combinedRendering") {
        ctx.fillStyle = "#12151c";
        ctx.fillRect(laneW, ry, plotW, row.headerH);
        ctx.fillStyle = "#141820";
        ctx.fillRect(0, ry, laneW, row.h);
        ctx.strokeStyle = "#202531";
        ctx.beginPath();
        ctx.moveTo(0, ry + row.h - 0.5);
        ctx.lineTo(w, ry + row.h - 0.5);
        ctx.stroke();

        const dcData = row.drawCallsTrack && viewport ? viewport.countersByTrack[row.drawCallsTrack.id] : undefined;
        const triData = row.trianglesTrack && viewport ? viewport.countersByTrack[row.trianglesTrack.id] : undefined;

        ctx.save();
        ctx.beginPath();
        ctx.rect(0, ry, laneW - 4, row.h);
        ctx.clip();
        ctx.fillStyle = "#c8d1e0";
        ctx.font = "500 10.5px Inter, Segoe UI, sans-serif";
        ctx.fillText(
          `${row.collapsed ? "▸" : "▾"} ${laneW <= 104 ? "Draws+Tris" : "Draw Calls + Triangles"}`,
          10,
          ry + 14
        );
        if (!row.collapsed) {
          ctx.fillStyle = DRAW_CALLS_COLOR;
          ctx.fillRect(10, ry + 26, 7, 7);
          ctx.fillStyle = "#a1abbc";
          ctx.font = "9.5px JetBrains Mono, Consolas, monospace";
          ctx.fillText(
            laneW <= 104 ? `D ${dcData ? fmtCompactVal(dcData.maxVal) : "—"}` : `Draws max ${dcData ? fmtCompactVal(dcData.maxVal) : "—"}`,
            21,
            ry + 33
          );

          ctx.fillStyle = TRIANGLES_COLOR;
          ctx.fillRect(10, ry + 41, 7, 7);
          ctx.fillStyle = "#a1abbc";
          ctx.fillText(
            laneW <= 104 ? `T ${triData ? fmtCompactVal(triData.maxVal) : "—"}` : `Tris  max ${triData ? fmtCompactVal(triData.maxVal) : "—"}`,
            21,
            ry + 48
          );

          if (laneW > 110) {
            ctx.fillStyle = "#6c7687";
            ctx.font = "9px Inter, sans-serif";
            ctx.fillText("单击查看 Dispatch / Passes", 10, ry + 64);
          }
        }
        ctx.restore();

        hitTogglesRef.current.push({
          kind: "combinedRendering",
          id: row.module.id,
          x: 0,
          y: ry,
          w: laneW,
          h: row.headerH,
        });

        if (!row.collapsed) {
          const bodyY = ry + row.headerH;
          ctx.save();
          ctx.beginPath();
          ctx.rect(laneW, ry, plotW, row.h);
          ctx.clip();

          // Subtle baseline & midpoint guides
          ctx.strokeStyle = "rgba(255,255,255,0.05)";
          ctx.beginPath();
          ctx.moveTo(laneW, bodyY + COMBINED_COUNTER_H * 0.5);
          ctx.lineTo(w, bodyY + COMBINED_COUNTER_H * 0.5);
          ctx.stroke();

          if (triData) {
            drawCounterSeries(
              triData.buckets,
              triData.maxVal,
              bodyY,
              COMBINED_COUNTER_H,
              TRIANGLES_COLOR,
              "rgba(56, 189, 248, 0.14)"
            );
          }
          if (dcData) {
            drawCounterSeries(
              dcData.buckets,
              dcData.maxVal,
              bodyY,
              COMBINED_COUNTER_H,
              DRAW_CALLS_COLOR,
              "rgba(245, 158, 11, 0.16)"
            );
          }

          // Top-right independent max readout inside plot header
          ctx.font = "9.5px JetBrains Mono, monospace";
          ctx.fillStyle = DRAW_CALLS_COLOR;
          ctx.fillText(`● Draw Calls (max ${dcData ? fmtCompactVal(dcData.maxVal) : "—"})`, laneW + 6, ry + 13);
          ctx.fillStyle = TRIANGLES_COLOR;
          ctx.fillText(`● Triangles (max ${triData ? fmtCompactVal(triData.maxVal) : "—"})`, laneW + 178, ry + 13);

          ctx.restore();
        }
        continue;
      }

      // Standard Track Row (CPU, GPU, Custom Counter, MarkerLane)
      const tr = row.track;
      ctx.fillStyle = "#12151c";
      ctx.fillRect(laneW, ry, plotW, row.headerH);
      ctx.fillStyle = "#141820";
      ctx.fillRect(0, ry, laneW, row.h);

      ctx.strokeStyle = "#202531";
      ctx.beginPath();
      ctx.moveTo(0, ry + row.h - 0.5);
      ctx.lineTo(w, ry + row.h - 0.5);
      ctx.stroke();

      ctx.save();
      ctx.beginPath();
      ctx.rect(0, ry, laneW - 4, row.h);
      ctx.clip();
      ctx.fillStyle = "#a1abbc";
      ctx.font = "500 10.5px Inter, Segoe UI, sans-serif";
      const labelPrefix = row.collapsed ? "▸ " : "▾ ";
      const maxChars = laneW <= 104 ? 10 : 20;
      const nameClip = tr.name.length > maxChars ? `${tr.name.slice(0, maxChars - 1)}…` : tr.name;
      ctx.fillText(labelPrefix + nameClip, 10, ry + 14);
      if (tr.unit) {
        ctx.fillStyle = "#6c7687";
        ctx.font = "9.5px JetBrains Mono, monospace";
        ctx.fillText(tr.unit, 20, ry + 28);
      }
      if (tr.kind === TRACK_KIND.GpuQueue && viewport && !viewport.gpuClockCalibrated) {
        ctx.fillStyle = "#fde68a";
        ctx.font = "9px Inter, sans-serif";
        ctx.fillText("≈ 帧对齐", 20, ry + 30);
      }
      ctx.restore();
      hitTogglesRef.current.push({
        kind: "track",
        id: tr.id,
        x: 0,
        y: ry,
        w: laneW,
        h: row.headerH,
      });

      if (row.collapsed || !viewport) continue;

      const bodyY = ry + row.headerH;
      ctx.save();
      ctx.beginPath();
      ctx.rect(laneW, ry, plotW, row.h);
      ctx.clip();

      if (tr.kind === TRACK_KIND.Counter) {
        const cData = viewport.countersByTrack[tr.id];
        if (cData && cData.buckets.length > 0) {
          drawCounterSeries(
            cData.buckets,
            cData.maxVal,
            bodyY,
            COUNTER_H,
            tr.color || "#38bdf8",
            "rgba(56, 189, 248, 0.2)"
          );
          ctx.fillStyle = "#6c7687";
          ctx.font = "9.5px JetBrains Mono, monospace";
          ctx.fillText(`max ${cData.maxVal.toFixed(1)} ${tr.unit}`, laneW + 6, bodyY + 11);
        }
      } else if (tr.kind === TRACK_KIND.MarkerLane) {
        for (const m of viewport.markers) {
          if (m.trackId !== tr.id) continue;
          const mx = nsToX(m.timeNs);
          if (mx < laneW - 20 || mx > w + 20) continue;
          ctx.fillStyle = "#f472b6";
          ctx.beginPath();
          ctx.moveTo(mx, bodyY + 4);
          ctx.lineTo(mx + 5, bodyY + 10);
          ctx.lineTo(mx, bodyY + 16);
          ctx.lineTo(mx - 5, bodyY + 10);
          ctx.closePath();
          ctx.fill();
          ctx.fillStyle = "#f9a8d4";
          ctx.font = "10px Inter, sans-serif";
          ctx.fillText(m.name, mx + 8, bodyY + 14);
        }
      } else {
        const scopes = viewport.scopesByTrack[tr.id] || [];
        for (const bar of scopes) {
          const x0 = Math.max(laneW, nsToX(bar.startNs));
          const x1 = Math.min(w, nsToX(bar.endNs));
          const bw = Math.max(1.5, x1 - x0);
          if (x1 < laneW || x0 > w) continue;
          const by = bodyY + 2 + bar.depth * (SCOPE_ROW_H + SCOPE_GAP_Y);
          const bh = SCOPE_ROW_H;

          const isDerivedGpu = bar.isGpu && (bar.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0;
          const baseFill = bar.isGpu
            ? isDerivedGpu
              ? gpuDerivedBarColor(bar.name)
              : gpuBarColor(bar.workKind)
            : hashColor(bar.name);
          ctx.fillStyle = baseFill;
          ctx.fillRect(x0, by, bw, bh);

          if (bar.matchedSearch) {
            ctx.strokeStyle = "#fde047";
            ctx.lineWidth = 1.8;
            ctx.strokeRect(x0 + 0.5, by + 0.5, Math.max(1, bw - 1), bh - 1);
            ctx.lineWidth = 1;
          } else if (selectedScopeUid === bar.uid) {
            ctx.strokeStyle = "#ffffff";
            ctx.lineWidth = 1.6;
            ctx.strokeRect(x0 + 0.5, by + 0.5, Math.max(1, bw - 1), bh - 1);
            ctx.lineWidth = 1;
          } else {
            ctx.strokeStyle = isDerivedGpu ? "rgba(148, 226, 213, 0.42)" : "rgba(0,0,0,0.38)";
            ctx.strokeRect(x0 + 0.5, by + 0.5, Math.max(1, bw - 1), bh - 1);
          }

          if (bw > 28) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(x0 + 3, by, bw - 6, bh);
            ctx.clip();
            ctx.fillStyle = "#f8fafc";
            ctx.font = "10.5px Inter, Segoe UI, sans-serif";
            const mergedSuffix =
              bar.isGpu && (bar.flags & GPU_SCOPE_FLAG.MergedGroup) !== 0 && bar.memberPasses.length > 1
                ? ` ×${bar.memberPasses.length}`
                : "";
            const durText = bw > 95 ? ` (${fmtNs(bar.endNs - bar.startNs)})` : "";
            ctx.fillText(`${bar.name}${mergedSuffix}${durText}`, x0 + 4, by + 13);
            ctx.restore();
          }

          hitScopesRef.current.push({ bar, x: x0, y: by, w: bw, h: bh });
        }
      }

      ctx.restore();
    }

    if (viewport) {
      for (const gap of viewport.gaps) {
        const gx0 = Math.max(laneW, nsToX(gap.startNs));
        const gx1 = Math.min(w, nsToX(gap.endNs));
        if (gx1 < laneW || gx0 > w) continue;
        const gw = Math.max(4, gx1 - gx0);
        ctx.fillStyle = "rgba(239, 68, 68, 0.16)";
        ctx.fillRect(gx0, RULER_H, gw, h - RULER_H);
        ctx.strokeStyle = "rgba(248, 113, 113, 0.65)";
        ctx.setLineDash([4, 3]);
        ctx.beginPath();
        ctx.moveTo(gx0 + 0.5, RULER_H);
        ctx.lineTo(gx0 + 0.5, h);
        ctx.stroke();
        ctx.setLineDash([]);
      }

      for (const m of viewport.markers) {
        const mx = nsToX(m.timeNs);
        if (mx < laneW || mx > w) continue;
        ctx.strokeStyle = "rgba(244, 114, 182, 0.5)";
        ctx.setLineDash([3, 3]);
        ctx.beginPath();
        ctx.moveTo(mx + 0.5, RULER_H);
        ctx.lineTo(mx + 0.5, h);
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }

    if (brushedRange) {
      const bx0 = Math.max(laneW, nsToX(brushedRange[0]));
      const bx1 = Math.min(w, nsToX(brushedRange[1]));
      if (bx1 > laneW && bx0 < w) {
        ctx.fillStyle = "rgba(59, 130, 246, 0.16)";
        ctx.fillRect(bx0, RULER_H, Math.max(2, bx1 - bx0), h - RULER_H);
        ctx.strokeStyle = "rgba(96, 165, 250, 0.85)";
        ctx.beginPath();
        ctx.moveTo(bx0 + 0.5, RULER_H);
        ctx.lineTo(bx0 + 0.5, h);
        ctx.moveTo(bx1 + 0.5, RULER_H);
        ctx.lineTo(bx1 + 0.5, h);
        ctx.stroke();
      }
    }

    // Selected curve/frame timestamp line
    if (selectedTimeNs !== null && Number.isFinite(selectedTimeNs)) {
      const sx = nsToX(selectedTimeNs);
      if (sx >= laneW && sx <= w) {
        ctx.strokeStyle = "rgba(245, 158, 11, 0.85)";
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.moveTo(sx + 0.5, RULER_H);
        ctx.lineTo(sx + 0.5, h);
        ctx.stroke();
        ctx.lineWidth = 1;
      }
    }

    ctx.restore();

    ctx.strokeStyle = "#2d333f";
    ctx.beginPath();
    ctx.moveTo(laneW + 0.5, 0);
    ctx.lineTo(laneW + 0.5, h);
    ctx.stroke();

    ctx.fillStyle = "#181b20";
    ctx.fillRect(0, 0, w, RULER_H);
    ctx.strokeStyle = "#2d333f";
    ctx.beginPath();
    ctx.moveTo(0, RULER_H - 0.5);
    ctx.lineTo(w, RULER_H - 0.5);
    ctx.stroke();

    ctx.save();
    ctx.beginPath();
    ctx.rect(0, 0, laneW - 4, RULER_H);
    ctx.clip();
    ctx.fillStyle = "#6c7687";
    ctx.font = "600 10px Inter, sans-serif";
    ctx.fillText(laneW <= 104 ? "轨道" : "轨道 / 线程 / 队列", 8, 15);
    ctx.restore();

    const stepNs = niceStepNs(spanNs, Math.floor(plotW / 90));
    const firstTick = Math.ceil((viewStartNs - originNs) / stepNs) * stepNs + originNs;
    ctx.fillStyle = "#8b95a7";
    ctx.font = "10px JetBrains Mono, Consolas, monospace";
    for (let t = firstTick; t <= viewEndNs; t += stepNs) {
      const tx = nsToX(t);
      if (tx < laneW + 2 || tx > w - 4) continue;
      ctx.strokeStyle = "#363e4d";
      ctx.beginPath();
      ctx.moveTo(tx + 0.5, RULER_H - 6);
      ctx.lineTo(tx + 0.5, RULER_H);
      ctx.stroke();
      ctx.fillText(fmtNs(t - originNs), tx + 3, 13);
    }

    if (viewport) {
      for (const m of viewport.markers) {
        const mx = nsToX(m.timeNs);
        if (mx < laneW || mx > w) continue;
        ctx.fillStyle = "#f472b6";
        ctx.beginPath();
        ctx.moveTo(mx, 2);
        ctx.lineTo(mx + 4, 7);
        ctx.lineTo(mx, 12);
        ctx.lineTo(mx - 4, 7);
        ctx.closePath();
        ctx.fill();
      }
    }

    if (hoverX !== null && hoverX >= laneW && hoverX <= w) {
      ctx.strokeStyle = "rgba(226, 232, 240, 0.5)";
      ctx.beginPath();
      ctx.moveTo(hoverX + 0.5, 0);
      ctx.lineTo(hoverX + 0.5, h);
      ctx.stroke();
    }
  }, [
    viewport,
    layout,
    size.w,
    size.h,
    laneW,
    viewStartNs,
    viewEndNs,
    clampedScrollY,
    selectedScopeUid,
    selectedTimeNs,
    brushedRange,
    hoverX,
  ]);

  const xToNs = (clientX: number, rect: DOMRect): number => {
    const localX = clientX - rect.left;
    const plotW = Math.max(10, rect.width - laneW);
    const ratio = (localX - laneW) / plotW;
    return viewStartNs + ratio * Math.max(1, viewEndNs - viewStartNs);
  };

  const handleOverviewClick = (ev: React.MouseEvent<HTMLCanvasElement>) => {
    const bars = viewport?.frameOverview ?? [];
    if (bars.length === 0) return;
    const rect = ev.currentTarget.getBoundingClientRect();
    const lx = ev.clientX - rect.left;
    const plotX = laneW + 4;
    const plotW = Math.max(10, rect.width - plotX - 4);
    if (lx < plotX) return;
    const idx = Math.max(0, Math.min(bars.length - 1, Math.floor(((lx - plotX) / plotW) * bars.length)));
    onJumpToFrame(bars[idx]);
  };

  const wheelStateRef = useRef({ laneW, maxScrollY, viewStartNs, viewEndNs, onChangeView });
  wheelStateRef.current = { laneW, maxScrollY, viewStartNs, viewEndNs, onChangeView };

  useEffect(() => {
    const canvas = timelineCanvasRef.current;
    if (!canvas) return;
    const onWheel = (ev: WheelEvent) => {
      ev.preventDefault();
      const { laneW: lw, maxScrollY: maxY, viewStartNs: vStart, viewEndNs: vEnd, onChangeView: changeView } =
        wheelStateRef.current;
      const rect = canvas.getBoundingClientRect();
      const lx = ev.clientX - rect.left;
      if (lx < lw || ev.shiftKey) {
        setScrollY((prev) => Math.max(0, Math.min(maxY, prev + ev.deltaY * 0.6)));
        return;
      }
      const plotW = Math.max(10, rect.width - lw);
      const ratioAtCursor = (lx - lw) / plotW;
      const oldSpan = Math.max(1000, vEnd - vStart);
      const anchorNs = vStart + ratioAtCursor * oldSpan;
      const zoomFactor = ev.deltaY > 0 ? 1.2 : 1 / 1.2;
      const newSpan = Math.max(10_000, Math.min(600_000_000_000, oldSpan * zoomFactor));
      const nextStart = anchorNs - ratioAtCursor * newSpan;
      changeView(nextStart, nextStart + newSpan, true);
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, []);

  const handleMouseDown = (ev: React.MouseEvent<HTMLCanvasElement>) => {
    if (ev.button !== 0) return;
    const rect = ev.currentTarget.getBoundingClientRect();
    const lx = ev.clientX - rect.left;
    const ly = ev.clientY - rect.top;

    for (const tg of hitTogglesRef.current) {
      if (lx >= tg.x && lx <= tg.x + tg.w && ly >= tg.y && ly <= tg.y + tg.h) {
        if (tg.kind === "module") {
          setCollapsedModules((prev) => {
            const next = new Set(prev);
            if (next.has(tg.id)) next.delete(tg.id);
            else next.add(tg.id);
            return next;
          });
        } else if (tg.kind === "combinedRendering") {
          setCombinedCollapsed((v) => !v);
        } else {
          setCollapsedTracks((prev) => {
            const next = new Set(prev);
            if (next.has(tg.id)) next.delete(tg.id);
            else next.add(tg.id);
            return next;
          });
        }
        return;
      }
    }

    if (lx < laneW) return;
    const mode: "pan" | "brush" = ev.shiftKey || brushMode ? "brush" : "pan";
    const anchorNs = xToNs(ev.clientX, rect);
    setDragState({
      mode,
      startX: ev.clientX,
      startY: ev.clientY,
      startScrollY: clampedScrollY,
      origStartNs: viewStartNs,
      origEndNs: viewEndNs,
      anchorNs,
      moved: false,
    });
  };

  const handleMouseMove = (ev: React.MouseEvent<HTMLCanvasElement>) => {
    const rect = ev.currentTarget.getBoundingClientRect();
    const lx = ev.clientX - rect.left;
    const ly = ev.clientY - rect.top;
    setHoverX(lx >= laneW ? lx : null);

    if (dragState) {
      const dx = ev.clientX - dragState.startX;
      const dy = ev.clientY - dragState.startY;
      const moved = dragState.moved || Math.abs(dx) > 3 || Math.abs(dy) > 3;
      if (moved && !dragState.moved) {
        setDragState({ ...dragState, moved: true });
      }
      if (dragState.mode === "pan") {
        const plotW = Math.max(10, rect.width - laneW);
        const span = Math.max(1, dragState.origEndNs - dragState.origStartNs);
        const deltaNs = -(dx / plotW) * span;
        onChangeView(dragState.origStartNs + deltaNs, dragState.origEndNs + deltaNs, true);
        setScrollY(Math.max(0, Math.min(maxScrollY, dragState.startScrollY - dy)));
      } else {
        const curNs = xToNs(ev.clientX, rect);
        const a = Math.min(dragState.anchorNs, curNs);
        const b = Math.max(dragState.anchorNs, curNs);
        if (b - a > 100) {
          onSelectRange([a, b]);
        }
      }
      setTooltip(null);
      return;
    }

    if (lx >= laneW && ly >= RULER_H) {
      for (let i = hitScopesRef.current.length - 1; i >= 0; i--) {
        const hs = hitScopesRef.current[i];
        if (lx >= hs.x && lx <= hs.x + hs.w && ly >= hs.y && ly <= hs.y + hs.h) {
          const b = hs.bar;
          const lines = [
            `耗时: ${fmtNs(b.endNs - b.startNs)}`,
            `帧: ${b.frameId >= 0 ? `#${b.frameId}` : "跨帧"}`,
          ];
          if (b.isGpu && b.group) {
            lines.push(`Scope: ${b.group}`);
          }
          if (b.isGpu && (b.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0) {
            lines.push("类型: Scope 派生区间");
          }
          if (b.isGpu && b.memberPasses.length > 0) {
            lines.push(`合并成员: ${b.memberPasses.join(", ")}`);
          }
          setTooltip({
            x: Math.min(rect.width - 240, Math.max(laneW + 6, lx + 12)),
            y: Math.min(rect.height - 80, Math.max(RULER_H + 4, ly + 12)),
            title: b.name,
            lines,
          });
          return;
        }
      }

      if (viewport) {
        const hoverNs = xToNs(ev.clientX, rect);
        for (const row of layoutRowsRef.current) {
          const ry = row.y - clampedScrollY;
          if (row.kind === "combinedRendering" && !row.collapsed && ly >= ry && ly <= ry + row.h) {
            const dcData = row.drawCallsTrack ? viewport.countersByTrack[row.drawCallsTrack.id] : undefined;
            const triData = row.trianglesTrack ? viewport.countersByTrack[row.trianglesTrack.id] : undefined;
            const dcB = dcData ? findNearestBucket(dcData.buckets, hoverNs) : null;
            const triB = triData ? findNearestBucket(triData.buckets, hoverNs) : null;
            const lines: string[] = [];
            if (dcB) {
              lines.push(
                dcB.missing
                  ? "Draw Calls: 样本缺失"
                  : `Draw Calls: ${Math.round(dcB.avg).toLocaleString()} (max ${fmtCompactVal(dcData!.maxVal)})`
              );
            }
            if (triB) {
              lines.push(
                triB.missing
                  ? "Triangles: 样本缺失"
                  : `Triangles: ${Math.round(triB.avg).toLocaleString()} (max ${fmtCompactVal(triData!.maxVal)})`
              );
            }
            lines.push("单击查看该帧 Dispatch / Render Passes");
            setTooltip({
              x: Math.min(rect.width - 240, Math.max(laneW + 6, lx + 12)),
              y: Math.min(rect.height - 84, Math.max(RULER_H + 4, ly + 12)),
              title: "Rendering (Draw Calls + Triangles)",
              lines,
            });
            return;
          }

          if (row.kind === "track" && !row.collapsed && row.track.kind === TRACK_KIND.Counter) {
            if (ly >= ry + row.headerH && ly <= ry + row.h) {
              const cData = viewport.countersByTrack[row.track.id];
              const nearest = cData ? findNearestBucket(cData.buckets, hoverNs) : null;
              if (nearest) {
                setTooltip({
                  x: Math.min(rect.width - 220, Math.max(laneW + 6, lx + 12)),
                  y: Math.min(rect.height - 70, Math.max(RULER_H + 4, ly + 12)),
                  title: `${row.track.name}${row.track.unit ? ` (${row.track.unit})` : ""}`,
                  lines: nearest.missing
                    ? ["样本缺失"]
                    : [
                        `均值: ${nearest.avg.toFixed(2)}`,
                        `最小 / 峰值: ${nearest.min.toFixed(2)} / ${nearest.max.toFixed(2)}`,
                      ],
                });
                return;
              }
            }
          }
        }
      }
    }
    setTooltip(null);
  };

  const handleMouseUp = (ev: React.MouseEvent<HTMLCanvasElement>) => {
    const prev = dragState;
    setDragState(null);
    if (!prev || prev.moved) return;

    const rect = ev.currentTarget.getBoundingClientRect();
    const lx = ev.clientX - rect.left;
    const ly = ev.clientY - rect.top;

    // 1. Scope bar hit test
    for (let i = hitScopesRef.current.length - 1; i >= 0; i--) {
      const hs = hitScopesRef.current[i];
      if (lx >= hs.x && lx <= hs.x + hs.w && ly >= hs.y && ly <= hs.y + hs.h) {
        onSelectScope(hs.bar);
        return;
      }
    }

    // 2. Combined Rendering curve or custom Counter track click -> load that frame/curve data in right sidebar
    if (lx >= laneW && ly >= RULER_H) {
      for (const row of layoutRowsRef.current) {
        const ry = row.y - clampedScrollY;
        if (ly < ry || ly > ry + row.h) continue;
        if (
          (row.kind === "combinedRendering" && !row.collapsed) ||
          (row.kind === "track" && !row.collapsed && row.track.kind === TRACK_KIND.Counter)
        ) {
          onSelectCurveTime(xToNs(ev.clientX, rect));
          return;
        }
      }
    }

    onSelectScope(null);
  };

  const handleDoubleClick = (ev: React.MouseEvent<HTMLCanvasElement>) => {
    const rect = ev.currentTarget.getBoundingClientRect();
    const lx = ev.clientX - rect.left;
    const ly = ev.clientY - rect.top;
    for (let i = hitScopesRef.current.length - 1; i >= 0; i--) {
      const hs = hitScopesRef.current[i];
      if (lx >= hs.x && lx <= hs.x + hs.w && ly >= hs.y && ly <= hs.y + hs.h) {
        const dur = Math.max(10_000, hs.bar.endNs - hs.bar.startNs);
        const pad = dur * 0.2;
        onSelectScope(hs.bar);
        onChangeView(hs.bar.startNs - pad, hs.bar.endNs + pad, true);
        onSelectRange([hs.bar.startNs, hs.bar.endNs]);
        return;
      }
    }
  };

  const canvasClass = dragState?.mode === "pan"
    ? "prof-timeline-canvas panning"
    : brushMode
    ? "prof-timeline-canvas brush"
    : "prof-timeline-canvas pan";

  return (
    <div className="prof-timeline-section">
      <div ref={overviewWrapRef} className="prof-overview-wrap">
        <canvas
          id="profiler-overview-canvas"
          ref={overviewCanvasRef}
          className="prof-overview-canvas"
          onClick={handleOverviewClick}
        />
      </div>

      <div ref={timelineWrapRef} className="prof-timeline-wrap">
        <canvas
          id="profiler-timeline-canvas"
          ref={timelineCanvasRef}
          className={canvasClass}
          data-lane-w={laneW}
          onMouseDown={handleMouseDown}
          onMouseMove={handleMouseMove}
          onMouseUp={handleMouseUp}
          onDoubleClick={handleDoubleClick}
          onMouseLeave={() => {
            setHoverX(null);
            setTooltip(null);
            if (dragState) setDragState(null);
          }}
        />

        {tooltip && (
          <div className="prof-tooltip" style={{ left: tooltip.x, top: tooltip.y }}>
            <div className="prof-tooltip-title">{tooltip.title}</div>
            {tooltip.lines.map((line, i) => (
              <div key={i} className="prof-tooltip-meta">
                {line}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
};
