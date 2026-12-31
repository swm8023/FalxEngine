import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import {
  computeGizmoScale,
  maskWeightColorToken,
  projectWorldToScreen,
  rayAxisClosestT,
  rayPlaneIntersect,
  rotateVecByQuat,
  screenToWorldRay,
  type GizmoAxis,
  type GizmoMode,
  type Mat4,
  type Quat,
  type Vec3,
} from "@/core/gizmoMath";
import "@/styles/animation-3d.css";

export type OverlayJoint = {
  index: number;
  name: string;
  parent: number | null;
  world: Vec3;
  screen: [number, number] | null;
  mask_weight: number;
};

export type OverlaySocket = {
  name: string;
  bone: string;
  world_pos: Vec3;
  world_rot: Quat;
  screen: [number, number] | null;
};

export type OverlayIk = {
  kind: "aim" | "limb";
  name: string;
  bone: string;
  origin_world: Vec3;
  target_world: Vec3;
  pole_world?: Vec3 | null;
  screen: [number, number] | null;
  pole_screen?: [number, number] | null;
};

export type OverlayCollider = {
  node_id: string;
  index: number;
  kind: "sphere" | "capsule";
  bone: string;
  world_pos: Vec3;
  world_end?: Vec3 | null;
  radius: number;
  screen: [number, number] | null;
};

export type ViewportOverlayData = {
  view_proj: Mat4;
  inv_view_proj: Mat4;
  camera_eye: Vec3;
  joints: OverlayJoint[];
  sockets: OverlaySocket[];
  ik: OverlayIk[];
  colliders: OverlayCollider[];
  morph_targets?: { name: string; default_weight: number; active_weight: number }[];
};

export type GizmoTarget =
  | { kind: "bone"; name: string }
  | { kind: "socket"; name: string }
  | { kind: "ik-target"; name: string }
  | { kind: "ik-pole"; name: string }
  | { kind: "ik-aim"; name: string }
  | { kind: "collider"; nodeId: string; index: number };

export type ViewportGizmoOverlayProps = {
  data: ViewportOverlayData | null;
  selectedTarget: GizmoTarget | null;
  onSelectTarget: (target: GizmoTarget | null) => void;
  hoveredBone?: string | null;
  onHoverBone?: (bone: string | null) => void;
  mode?: GizmoMode;
  onModeChange?: (mode: GizmoMode) => void;
  showBones?: boolean;
  onShowBonesChange?: (show: boolean) => void;
  showMaskHeatmap?: boolean;
  onShowMaskHeatmapChange?: (show: boolean) => void;
  readOnly?: boolean;
  livePie?: boolean;
  onTranslateDelta?: (target: GizmoTarget, worldDelta: Vec3, gestureId: object) => void;
  onRotateDelta?: (target: GizmoTarget, axis: GizmoAxis, angleRad: number, gestureId: object) => void;
  onDragEnd?: (target: GizmoTarget, gestureId: object) => void;
};

type Px = [number, number];

type DragState = {
  pointerId: number;
  mode: GizmoMode;
  axis: GizmoAxis;
  target: GizmoTarget;
  gestureId: object;
  origin: Vec3;
  axisDir: Vec3;
  uAxis: Vec3;
  vAxis: Vec3;
  invViewProj: Mat4;
  lastT: number;
  lastAngle: number;
  useScreenFallback: boolean;
  lastScreenPos: Px;
  screenTangent: Px;
  screenRadius: number;
  totalDelta: number;
};

const IDENTITY_QUAT: Quat = [0, 0, 0, 1];
const AXIS_VECS: Record<GizmoAxis, Vec3> = {
  x: [1, 0, 0],
  y: [0, 1, 0],
  z: [0, 0, 1],
};
const AXIS_TOKENS: Record<GizmoAxis, string> = {
  x: "var(--axis-x)",
  y: "var(--axis-y)",
  z: "var(--axis-z)",
};
const AXES_ORDER: readonly GizmoAxis[] = ["x", "y", "z"];

function dot3(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

function sub3(a: Vec3, b: Vec3): Vec3 {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function addScaled3(a: Vec3, b: Vec3, k: number): Vec3 {
  return [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
}

function cross3(a: Vec3, b: Vec3): Vec3 {
  return [
    a[1] * b[2] - a[2] * b[1],
    a[2] * b[0] - a[0] * b[2],
    a[0] * b[1] - a[1] * b[0],
  ];
}

function normalize3(v: Vec3): Vec3 {
  const len = Math.hypot(v[0], v[1], v[2]);
  if (!Number.isFinite(len) || len < 1e-9) return [0, 1, 0];
  return [v[0] / len, v[1] / len, v[2] / len];
}

function buildPlaneBasis(normal: Vec3): [Vec3, Vec3] {
  const n = normalize3(normal);
  const ref: Vec3 = Math.abs(n[1]) < 0.9 ? [0, 1, 0] : [1, 0, 0];
  const u = normalize3(cross3(ref, n));
  const v = normalize3(cross3(n, u));
  return [u, v];
}

function wrapAngleRad(rad: number): number {
  let a = rad;
  while (a > Math.PI) a -= Math.PI * 2;
  while (a <= -Math.PI) a += Math.PI * 2;
  return a;
}

function sameTarget(a: GizmoTarget | null, b: GizmoTarget | null): boolean {
  if (!a || !b || a.kind !== b.kind) return false;
  if (a.kind === "collider" && b.kind === "collider") {
    return a.nodeId === b.nodeId && a.index === b.index;
  }
  return "name" in a && "name" in b && a.name === b.name;
}

function isDraggableTarget(target: GizmoTarget | null): boolean {
  return target !== null && target.kind !== "bone";
}

function formatTargetLabel(target: GizmoTarget): string {
  switch (target.kind) {
    case "bone":
      return `骨骼 · ${target.name}`;
    case "socket":
      return `挂点 · ${target.name}`;
    case "ik-target":
      return `IK 目标 · ${target.name}`;
    case "ik-pole":
      return `IK 极点 · ${target.name}`;
    case "ik-aim":
      return `IK 瞄准 · ${target.name}`;
    case "collider":
      return `碰撞体 · ${target.nodeId}#${target.index + 1}`;
  }
}

function resolveGizmoAnchor(
  data: ViewportOverlayData,
  target: GizmoTarget
): { origin: Vec3; rot: Quat } | null {
  switch (target.kind) {
    case "bone":
      return null;
    case "socket": {
      const s = data.sockets.find((item) => item.name === target.name);
      return s ? { origin: s.world_pos, rot: s.world_rot } : null;
    }
    case "ik-target": {
      const ik = data.ik.find((item) => item.kind === "limb" && item.name === target.name);
      return ik ? { origin: ik.target_world, rot: IDENTITY_QUAT } : null;
    }
    case "ik-pole": {
      const ik = data.ik.find((item) => item.kind === "limb" && item.name === target.name);
      return ik?.pole_world ? { origin: ik.pole_world, rot: IDENTITY_QUAT } : null;
    }
    case "ik-aim": {
      const ik = data.ik.find((item) => item.kind === "aim" && item.name === target.name);
      return ik ? { origin: ik.target_world, rot: IDENTITY_QUAT } : null;
    }
    case "collider": {
      const c = data.colliders.find(
        (item) => item.node_id === target.nodeId && item.index === target.index
      );
      return c ? { origin: c.world_pos, rot: IDENTITY_QUAT } : null;
    }
  }
}

function polylinePath(points: (Px | null)[], closed = false): string {
  const parts: string[] = [];
  let started = false;
  let firstPoint: Px | null = null;
  let allVisible = true;
  for (const pt of points) {
    if (!pt) {
      started = false;
      allVisible = false;
      continue;
    }
    if (!started) {
      parts.push(`M${pt[0].toFixed(1)},${pt[1].toFixed(1)}`);
      if (!firstPoint) firstPoint = pt;
      started = true;
    } else {
      parts.push(`L${pt[0].toFixed(1)},${pt[1].toFixed(1)}`);
    }
  }
  if (closed && allVisible && firstPoint) {
    parts.push("Z");
  }
  return parts.join(" ");
}

function circlePoints3D(
  center: Vec3,
  uAxis: Vec3,
  vAxis: Vec3,
  radius: number,
  segments: number,
  startAngle = 0,
  endAngle = Math.PI * 2
): Vec3[] {
  const pts: Vec3[] = [];
  const steps = Math.max(4, segments);
  for (let i = 0; i <= steps; i++) {
    const t = i / steps;
    const angle = startAngle + (endAngle - startAngle) * t;
    const ca = Math.cos(angle) * radius;
    const sa = Math.sin(angle) * radius;
    pts.push([
      center[0] + uAxis[0] * ca + vAxis[0] * sa,
      center[1] + uAxis[1] * ca + vAxis[1] * sa,
      center[2] + uAxis[2] * ca + vAxis[2] * sa,
    ]);
  }
  return pts;
}

export const ViewportGizmoOverlay: React.FC<ViewportGizmoOverlayProps> = ({
  data,
  selectedTarget,
  onSelectTarget,
  hoveredBone = null,
  onHoverBone,
  mode,
  onModeChange,
  showBones,
  onShowBonesChange,
  showMaskHeatmap,
  onShowMaskHeatmapChange,
  readOnly = false,
  livePie = false,
  onTranslateDelta,
  onRotateDelta,
  onDragEnd,
}) => {
  const rootRef = useRef<HTMLDivElement>(null);
  const svgRef = useRef<SVGSVGElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [internalMode, setInternalMode] = useState<GizmoMode>("translate");
  const [internalShowBones, setInternalShowBones] = useState(true);
  const [internalShowMask, setInternalShowMask] = useState(false);
  const [localHoverBone, setLocalHoverBone] = useState<string | null>(null);
  const [hoverAxis, setHoverAxis] = useState<GizmoAxis | null>(null);
  const [dragInfo, setDragInfo] = useState<{ axis: GizmoAxis; mode: GizmoMode; total: number } | null>(
    null
  );
  const dragRef = useRef<DragState | null>(null);

  const effectiveMode = mode ?? internalMode;
  const effectiveShowBones = showBones ?? internalShowBones;
  const effectiveShowMask = showMaskHeatmap ?? internalShowMask;
  const effectiveHoverBone = hoveredBone ?? localHoverBone;
  const editingLocked = readOnly || livePie;

  const setModeValue = useCallback(
    (next: GizmoMode) => {
      setInternalMode(next);
      onModeChange?.(next);
    },
    [onModeChange]
  );

  const toggleShowBones = useCallback(() => {
    const next = !effectiveShowBones;
    setInternalShowBones(next);
    onShowBonesChange?.(next);
  }, [effectiveShowBones, onShowBonesChange]);

  const toggleShowMask = useCallback(() => {
    const next = !effectiveShowMask;
    setInternalShowMask(next);
    onShowMaskHeatmapChange?.(next);
  }, [effectiveShowMask, onShowMaskHeatmapChange]);

  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const update = () => {
      setSize((prev) =>
        prev.w === el.clientWidth && prev.h === el.clientHeight
          ? prev
          : { w: el.clientWidth, h: el.clientHeight }
      );
    };
    update();
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(update) : null;
    ro?.observe(el);
    return () => ro?.disconnect();
  }, []);

  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && dragRef.current) {
        const finished = dragRef.current;
        dragRef.current = null;
        setDragInfo(null);
        onDragEnd?.(finished.target, finished.gestureId);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onDragEnd]);

  const toPx = useCallback(
    (uv: [number, number] | null | undefined): Px | null => {
      if (!uv || size.w <= 0 || size.h <= 0) return null;
      return [uv[0] * size.w, uv[1] * size.h];
    },
    [size.w, size.h]
  );

  const projectPx = useCallback(
    (p: Vec3): Px | null => {
      if (!data || data.view_proj.length < 16 || size.w <= 0 || size.h <= 0) return null;
      const uv = projectWorldToScreen(data.view_proj, p);
      return uv ? [uv[0] * size.w, uv[1] * size.h] : null;
    },
    [data, size.w, size.h]
  );

  const jointByIndex = useMemo(() => {
    const map = new Map<number, OverlayJoint>();
    if (!data) return map;
    for (const j of data.joints) map.set(j.index, j);
    return map;
  }, [data]);

  const jointByName = useMemo(() => {
    const map = new Map<string, OverlayJoint>();
    if (!data) return map;
    for (const j of data.joints) map.set(j.name, j);
    return map;
  }, [data]);

  const gizmoAnchor = useMemo(() => {
    if (!data || !selectedTarget || editingLocked || !isDraggableTarget(selectedTarget)) {
      return null;
    }
    return resolveGizmoAnchor(data, selectedTarget);
  }, [data, selectedTarget, editingLocked]);

  const gizmoScale = useMemo(() => {
    if (!data || !gizmoAnchor) return 0.25;
    return computeGizmoScale(data.camera_eye, gizmoAnchor.origin, 0.16);
  }, [data, gizmoAnchor]);

  const gizmoOriginPx = useMemo(() => {
    if (!gizmoAnchor) return null;
    return projectPx(gizmoAnchor.origin);
  }, [gizmoAnchor, projectPx]);

  const pointerToUv = useCallback(
    (ev: React.PointerEvent<SVGElement>): [number, number] | null => {
      const svg = svgRef.current;
      if (!svg) return null;
      const rect = svg.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return null;
      return [(ev.clientX - rect.left) / rect.width, (ev.clientY - rect.top) / rect.height];
    },
    []
  );

  const startAxisDrag = useCallback(
    (axis: GizmoAxis, ev: React.PointerEvent<SVGElement>) => {
      if (editingLocked || !data || !selectedTarget || !gizmoAnchor || ev.button !== 0) return;
      const uv = pointerToUv(ev);
      if (!uv) return;
      const ray = screenToWorldRay(data.inv_view_proj, uv[0], uv[1]);
      if (!ray) return;

      const baseDir = AXIS_VECS[axis];
      const axisDir =
        selectedTarget.kind === "socket"
          ? normalize3(rotateVecByQuat(gizmoAnchor.rot, baseDir))
          : baseDir;
      const [uAxis, vAxis] = buildPlaneBasis(axisDir);

      let lastT = 0;
      let lastAngle = 0;
      let useScreenFallback = false;
      let screenTangent: Px = [1, 0];
      let screenRadius = 48;

      if (effectiveMode === "translate") {
        const t0 = rayAxisClosestT(ray.origin, ray.dir, gizmoAnchor.origin, axisDir);
        if (t0 === null) return;
        lastT = t0;
      } else {
        const hit = rayPlaneIntersect(ray.origin, ray.dir, gizmoAnchor.origin, axisDir);
        const facing = Math.abs(dot3(ray.dir, axisDir));
        if (hit && facing >= 0.08) {
          const offset = sub3(hit, gizmoAnchor.origin);
          lastAngle = Math.atan2(dot3(offset, vAxis), dot3(offset, uAxis));
        } else {
          // Edge-on fallback: project screen-space tangent perpendicular to axis screen direction.
          useScreenFallback = true;
          const oPx = projectPx(gizmoAnchor.origin);
          const tipPx = projectPx(addScaled3(gizmoAnchor.origin, axisDir, gizmoScale));
          if (oPx && tipPx) {
            const dx = tipPx[0] - oPx[0];
            const dy = tipPx[1] - oPx[1];
            const len = Math.hypot(dx, dy);
            if (len > 1) {
              screenTangent = [-dy / len, dx / len];
              screenRadius = Math.max(24, len);
            }
          }
        }
      }

      ev.preventDefault();
      ev.stopPropagation();
      try {
        svgRef.current?.setPointerCapture(ev.pointerId);
      } catch {
        // Synthetic pointer events in tests may not support capture.
      }

      const gestureId = {};
      dragRef.current = {
        pointerId: ev.pointerId,
        mode: effectiveMode,
        axis,
        target: selectedTarget,
        gestureId,
        origin: [...gizmoAnchor.origin],
        axisDir,
        uAxis,
        vAxis,
        invViewProj: [...data.inv_view_proj],
        lastT,
        lastAngle,
        useScreenFallback,
        lastScreenPos: [ev.clientX, ev.clientY],
        screenTangent,
        screenRadius,
        totalDelta: 0,
      };
      setDragInfo({ axis, mode: effectiveMode, total: 0 });
    },
    [editingLocked, data, selectedTarget, gizmoAnchor, pointerToUv, effectiveMode, projectPx, gizmoScale]
  );

  const handleSvgPointerMove = useCallback(
    (ev: React.PointerEvent<SVGSVGElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.pointerId !== ev.pointerId) return;
      ev.preventDefault();
      ev.stopPropagation();

      if (drag.mode === "translate") {
        const uv = pointerToUv(ev);
        if (!uv) return;
        const ray = screenToWorldRay(drag.invViewProj, uv[0], uv[1]);
        if (!ray) return;
        const tNow = rayAxisClosestT(ray.origin, ray.dir, drag.origin, drag.axisDir);
        if (tNow === null) return;
        const dt = tNow - drag.lastT;
        if (!Number.isFinite(dt) || Math.abs(dt) < 1e-6) return;
        drag.lastT = tNow;
        drag.totalDelta += dt;
        const worldDelta: Vec3 = [
          drag.axisDir[0] * dt,
          drag.axisDir[1] * dt,
          drag.axisDir[2] * dt,
        ];
        setDragInfo({ axis: drag.axis, mode: drag.mode, total: drag.totalDelta });
        onTranslateDelta?.(drag.target, worldDelta, drag.gestureId);
        return;
      }

      // Rotate mode
      let dAngle = 0;
      if (drag.useScreenFallback) {
        const dx = ev.clientX - drag.lastScreenPos[0];
        const dy = ev.clientY - drag.lastScreenPos[1];
        drag.lastScreenPos = [ev.clientX, ev.clientY];
        dAngle = (dx * drag.screenTangent[0] + dy * drag.screenTangent[1]) / drag.screenRadius;
      } else {
        const uv = pointerToUv(ev);
        if (!uv) return;
        const ray = screenToWorldRay(drag.invViewProj, uv[0], uv[1]);
        if (!ray) return;
        const hit = rayPlaneIntersect(ray.origin, ray.dir, drag.origin, drag.axisDir);
        if (!hit) return;
        const offset = sub3(hit, drag.origin);
        if (Math.hypot(offset[0], offset[1], offset[2]) < 1e-5) return;
        const angleNow = Math.atan2(dot3(offset, drag.vAxis), dot3(offset, drag.uAxis));
        dAngle = wrapAngleRad(angleNow - drag.lastAngle);
        drag.lastAngle = angleNow;
      }
      if (!Number.isFinite(dAngle) || Math.abs(dAngle) < 1e-5) return;
      drag.totalDelta += dAngle;
      setDragInfo({ axis: drag.axis, mode: drag.mode, total: drag.totalDelta });
      onRotateDelta?.(drag.target, drag.axis, dAngle, drag.gestureId);
    },
    [pointerToUv, onTranslateDelta, onRotateDelta]
  );

  const finishDrag = useCallback(
    (ev: React.PointerEvent<SVGSVGElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.pointerId !== ev.pointerId) return;
      dragRef.current = null;
      setDragInfo(null);
      try {
        if (svgRef.current?.hasPointerCapture(ev.pointerId)) {
          svgRef.current.releasePointerCapture(ev.pointerId);
        }
      } catch {
        // Ignore when capture already released.
      }
      onDragEnd?.(drag.target, drag.gestureId);
    },
    [onDragEnd]
  );

  const setHovered = useCallback(
    (bone: string | null) => {
      setLocalHoverBone(bone);
      onHoverBone?.(bone);
    },
    [onHoverBone]
  );

  const activeAxis = dragInfo?.axis ?? hoverAxis;

  return (
    <div
      ref={rootRef}
      className="ag-vgo"
      data-dragging={dragInfo ? "true" : undefined}
      data-live-pie={livePie ? "true" : undefined}
    >
      {/* Floating Top-Left 3D Interaction Toolbar */}
      <div
        className="ag-vgo-toolbar"
        role="toolbar"
        aria-label="3D 骨骼与 Gizmo 工具栏"
        onPointerDown={(e) => e.stopPropagation()}
      >
        <div className="ag-vgo-group">
          <button
            type="button"
            className="ag-vgo-btn"
            aria-pressed={effectiveShowBones}
            title="显示或隐藏 3D 骨架线框与可拾取关节点"
            onClick={toggleShowBones}
          >
            <Icon name="hierarchy" size="sm" />
            <span>骨骼</span>
          </button>
          <button
            type="button"
            className="ag-vgo-btn"
            aria-pressed={effectiveShowMask}
            title="按骨骼遮罩权重 (0..1) 染色骨架热力图"
            onClick={toggleShowMask}
          >
            <Icon name="layers" size="sm" />
            <span>遮罩热图</span>
          </button>
        </div>

        <span className="ag-vgo-sep" aria-hidden="true" />

        <div className="ag-vgo-group" role="group" aria-label="Gizmo 操控模式">
          <button
            type="button"
            className="ag-vgo-btn"
            aria-pressed={effectiveMode === "translate"}
            disabled={editingLocked}
            title="3D 平移 Gizmo (X/Y/Z 轴拖拽)"
            onClick={() => setModeValue("translate")}
          >
            <Icon name="move" size="sm" />
            <span>平移</span>
          </button>
          <button
            type="button"
            className="ag-vgo-btn"
            aria-pressed={effectiveMode === "rotate"}
            disabled={editingLocked}
            title="3D 旋转 Gizmo (X/Y/Z 环拖拽)"
            onClick={() => setModeValue("rotate")}
          >
            <Icon name="rotate" size="sm" />
            <span>旋转</span>
          </button>
        </div>

        {livePie && (
          <span className="ag-live-badge" title="PIE 运行中：3D 视口处于只读实时追踪模式">
            <span className="ag-live-dot" aria-hidden="true" />
            LIVE PIE
          </span>
        )}

        {selectedTarget && (
          <div className="ag-vgo-target">
            <Icon name="locate" size="sm" />
            <span>{formatTargetLabel(selectedTarget)}</span>
            <button
              type="button"
              className="ag-vgo-clear"
              aria-label="取消选中目标"
              title="取消选中"
              onClick={() => onSelectTarget(null)}
            >
              <Icon name="close" size="sm" />
            </button>
          </div>
        )}

        {effectiveShowMask && (
          <div className="ag-vgo-legend" aria-label="遮罩权重色标">
            <span>
              <i style={{ backgroundColor: "var(--text-muted)" }} />0%
            </span>
            <span>
              <i style={{ backgroundColor: "var(--info)" }} />
              &lt;35%
            </span>
            <span>
              <i style={{ backgroundColor: "var(--warn)" }} />
              &lt;70%
            </span>
            <span>
              <i style={{ backgroundColor: "var(--danger)" }} />
              ≥70%
            </span>
          </div>
        )}
      </div>

      {/* Main 3D SVG Projection & Gizmo Layer */}
      {data && size.w > 0 && size.h > 0 && (
        <svg
          ref={svgRef}
          className="ag-vgo-svg"
          viewBox={`0 0 ${size.w} ${size.h}`}
          aria-label="3D 骨骼与操控 Gizmo 叠加层"
          onPointerMove={handleSvgPointerMove}
          onPointerUp={finishDrag}
          onPointerCancel={finishDrag}
          onLostPointerCapture={finishDrag}
        >
          {/* 1. SpringBone Colliders (Wireframes) */}
          <g className="ag-vgo-layer-colliders">
            {data.colliders.map((c) => {
              const target: GizmoTarget = { kind: "collider", nodeId: c.node_id, index: c.index };
              const selected = sameTarget(selectedTarget, target);
              const centerPx = toPx(c.screen) ?? projectPx(c.world_pos);
              const paths: string[] = [];

              if (c.kind === "capsule" && c.world_end) {
                const seg = sub3(c.world_end, c.world_pos);
                const len = Math.hypot(seg[0], seg[1], seg[2]);
                if (len > 1e-4) {
                  const axis = [seg[0] / len, seg[1] / len, seg[2] / len] as Vec3;
                  const [u, v] = buildPlaneBasis(axis);
                  const negAxis: Vec3 = [-axis[0], -axis[1], -axis[2]];
                  const ringStart = circlePoints3D(c.world_pos, u, v, c.radius, 24);
                  const ringEnd = circlePoints3D(c.world_end, u, v, c.radius, 24);
                  paths.push(polylinePath(ringStart.map(projectPx), true));
                  paths.push(polylinePath(ringEnd.map(projectPx), true));
                  // 4 connecting struts
                  for (const idx of [0, 6, 12, 18]) {
                    const p0 = projectPx(ringStart[idx]);
                    const p1 = projectPx(ringEnd[idx]);
                    if (p0 && p1) paths.push(polylinePath([p0, p1]));
                  }
                  // Hemisphere cap arcs
                  paths.push(
                    polylinePath(
                      circlePoints3D(c.world_pos, u, negAxis, c.radius, 12, 0, Math.PI).map(projectPx)
                    )
                  );
                  paths.push(
                    polylinePath(
                      circlePoints3D(c.world_pos, v, negAxis, c.radius, 12, 0, Math.PI).map(projectPx)
                    )
                  );
                  paths.push(
                    polylinePath(
                      circlePoints3D(c.world_end, u, axis, c.radius, 12, 0, Math.PI).map(projectPx)
                    )
                  );
                  paths.push(
                    polylinePath(
                      circlePoints3D(c.world_end, v, axis, c.radius, 12, 0, Math.PI).map(projectPx)
                    )
                  );
                }
              }

              if (paths.length === 0) {
                const rings: [Vec3, Vec3][] = [
                  [[1, 0, 0], [0, 1, 0]],
                  [[1, 0, 0], [0, 0, 1]],
                  [[0, 1, 0], [0, 0, 1]],
                ];
                for (const [u, v] of rings) {
                  paths.push(
                    polylinePath(circlePoints3D(c.world_pos, u, v, c.radius, 24).map(projectPx), true)
                  );
                }
              }

              return (
                <g
                  key={`col-${c.node_id}-${c.index}`}
                  className="ag-vgo-collider"
                  data-selected={selected ? "true" : undefined}
                >
                  {paths.map(
                    (d, idx) => d && <path key={idx} className="ag-vgo-collider-wire" d={d} />
                  )}
                  {centerPx && (
                    <g
                      className="ag-vgo-pick"
                      data-target-kind="collider"
                      transform={`translate(${centerPx[0].toFixed(1)}, ${centerPx[1].toFixed(1)})`}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        onSelectTarget(target);
                      }}
                    >
                      <title>{`碰撞体 ${c.node_id}#${c.index + 1} (${c.bone}) · r=${c.radius.toFixed(3)}`}</title>
                      <circle className="ag-vgo-hit" r={9} />
                      <circle className="ag-vgo-collider-dot" r={selected ? 5 : 3.5} />
                      {selected && (
                        <text className="ag-vgo-label" x={9} y={4}>
                          {`${c.kind === "capsule" ? "胶囊" : "球体"} #${c.index + 1}`}
                        </text>
                      )}
                    </g>
                  )}
                </g>
              );
            })}
          </g>

          {/* 2. Skeleton Wireframe & Pickable Joints */}
          {effectiveShowBones && (
            <g className="ag-vgo-layer-bones">
              {data.joints.map((joint) => {
                if (joint.parent === null) return null;
                const parent = jointByIndex.get(joint.parent) ?? data.joints[joint.parent];
                if (!parent) return null;
                const a = toPx(parent.screen) ?? projectPx(parent.world);
                const b = toPx(joint.screen) ?? projectPx(joint.world);
                if (!a || !b) return null;
                const isSelected =
                  selectedTarget?.kind === "bone" && selectedTarget.name === joint.name;
                const isHovered = effectiveHoverBone === joint.name;
                const stroke = effectiveShowMask
                  ? maskWeightColorToken(joint.mask_weight)
                  : isSelected
                  ? "var(--warn)"
                  : isHovered
                  ? "var(--accent-hover)"
                  : "var(--info)";
                return (
                  <line
                    key={`bone-line-${joint.index}`}
                    className="ag-vgo-bone-line"
                    x1={a[0]}
                    y1={a[1]}
                    x2={b[0]}
                    y2={b[1]}
                    stroke={stroke}
                    data-hot={isSelected || isHovered ? "true" : undefined}
                  />
                );
              })}

              {data.joints.map((joint) => {
                const pt = toPx(joint.screen) ?? projectPx(joint.world);
                if (!pt) return null;
                const isSelected =
                  selectedTarget?.kind === "bone" && selectedTarget.name === joint.name;
                const isHovered = effectiveHoverBone === joint.name;
                const fill = effectiveShowMask
                  ? maskWeightColorToken(joint.mask_weight)
                  : isSelected
                  ? "var(--warn)"
                  : isHovered
                  ? "var(--accent-hover)"
                  : "var(--info)";
                return (
                  <g
                    key={`joint-${joint.index}`}
                    className="ag-vgo-pick ag-vgo-joint"
                    data-bone={joint.name}
                    data-selected={isSelected ? "true" : undefined}
                    data-hovered={isHovered ? "true" : undefined}
                    transform={`translate(${pt[0].toFixed(1)}, ${pt[1].toFixed(1)})`}
                    onPointerEnter={() => setHovered(joint.name)}
                    onPointerLeave={() => setHovered(null)}
                    onPointerDown={(e) => {
                      e.stopPropagation();
                      onSelectTarget({ kind: "bone", name: joint.name });
                    }}
                  >
                    <title>
                      {effectiveShowMask
                        ? `${joint.name} · 权重 ${(joint.mask_weight * 100).toFixed(0)}%`
                        : joint.name}
                    </title>
                    <circle className="ag-vgo-hit" r={8} />
                    <circle
                      className="ag-vgo-joint-dot"
                      r={isSelected ? 5.5 : isHovered ? 4.8 : 3.2}
                      fill={fill}
                    />
                    {(isSelected || isHovered) && (
                      <text className="ag-vgo-label" x={9} y={4}>
                        {joint.name}
                        {effectiveShowMask ? ` · ${Math.round(joint.mask_weight * 100)}%` : ""}
                      </text>
                    )}
                  </g>
                );
              })}
            </g>
          )}

          {/* 3. Socket Markers + Local Orientation Triad */}
          <g className="ag-vgo-layer-sockets">
            {data.sockets.map((socket) => {
              const target: GizmoTarget = { kind: "socket", name: socket.name };
              const selected = sameTarget(selectedTarget, target);
              const posPx = toPx(socket.screen) ?? projectPx(socket.world_pos);
              if (!posPx) return null;
              const boneJoint = jointByName.get(socket.bone);
              const bonePx = boneJoint
                ? toPx(boneJoint.screen) ?? projectPx(boneJoint.world)
                : null;
              const triadScale = computeGizmoScale(data.camera_eye, socket.world_pos, 0.055);
              return (
                <g
                  key={`socket-${socket.name}`}
                  className="ag-vgo-socket"
                  data-selected={selected ? "true" : undefined}
                >
                  {bonePx && (
                    <line
                      className="ag-vgo-tether"
                      x1={bonePx[0]}
                      y1={bonePx[1]}
                      x2={posPx[0]}
                      y2={posPx[1]}
                    />
                  )}
                  {!selected &&
                    AXES_ORDER.map((axis) => {
                      const dir = rotateVecByQuat(socket.world_rot, AXIS_VECS[axis]);
                      const tip = projectPx(addScaled3(socket.world_pos, dir, triadScale));
                      if (!tip) return null;
                      return (
                        <line
                          key={axis}
                          className="ag-vgo-mini-axis"
                          x1={posPx[0]}
                          y1={posPx[1]}
                          x2={tip[0]}
                          y2={tip[1]}
                          stroke={AXIS_TOKENS[axis]}
                        />
                      );
                    })}
                  <g
                    className="ag-vgo-pick"
                    data-target-kind="socket"
                    data-target-name={socket.name}
                    transform={`translate(${posPx[0].toFixed(1)}, ${posPx[1].toFixed(1)})`}
                    onPointerDown={(e) => {
                      e.stopPropagation();
                      onSelectTarget(target);
                    }}
                  >
                    <title>{`挂点 ${socket.name} (${socket.bone})`}</title>
                    <circle className="ag-vgo-hit" r={10} />
                    <path className="ag-vgo-socket-diamond" d="M0 -6 L6 0 L0 6 L-6 0 Z" />
                    <text className="ag-vgo-label ag-vgo-label-socket" x={9} y={4}>
                      {socket.name}
                    </text>
                  </g>
                </g>
              );
            })}
          </g>

          {/* 4. IK Target / Pole / Aim Markers & Guide Lines */}
          <g className="ag-vgo-layer-ik">
            {data.ik.map((ik) => {
              const originPx = projectPx(ik.origin_world);
              const targetPx = toPx(ik.screen) ?? projectPx(ik.target_world);
              const polePx = ik.pole_world
                ? toPx(ik.pole_screen) ?? projectPx(ik.pole_world)
                : null;
              const mainTarget: GizmoTarget =
                ik.kind === "aim"
                  ? { kind: "ik-aim", name: ik.name }
                  : { kind: "ik-target", name: ik.name };
              const poleTarget: GizmoTarget = { kind: "ik-pole", name: ik.name };
              const mainSelected = sameTarget(selectedTarget, mainTarget);
              const poleSelected = sameTarget(selectedTarget, poleTarget);

              return (
                <g key={`ik-${ik.kind}-${ik.name}`} className="ag-vgo-ik">
                  {originPx && targetPx && (
                    <line
                      className={ik.kind === "aim" ? "ag-vgo-ik-aim-line" : "ag-vgo-ik-line"}
                      x1={originPx[0]}
                      y1={originPx[1]}
                      x2={targetPx[0]}
                      y2={targetPx[1]}
                    />
                  )}
                  {originPx && polePx && (
                    <line
                      className="ag-vgo-ik-pole-line"
                      x1={originPx[0]}
                      y1={originPx[1]}
                      x2={polePx[0]}
                      y2={polePx[1]}
                    />
                  )}

                  {targetPx && (
                    <g
                      className="ag-vgo-pick ag-vgo-ik-handle"
                      data-selected={mainSelected ? "true" : undefined}
                      data-target-kind={mainTarget.kind}
                      data-target-name={ik.name}
                      transform={`translate(${targetPx[0].toFixed(1)}, ${targetPx[1].toFixed(1)})`}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        onSelectTarget(mainTarget);
                      }}
                    >
                      <title>{`${ik.kind === "aim" ? "IK 瞄准" : "IK 目标"} · ${ik.name} (${ik.bone})`}</title>
                      <circle className="ag-vgo-hit" r={11} />
                      <circle className="ag-vgo-ik-ring" r={mainSelected ? 7.5 : 6} />
                      <path className="ag-vgo-ik-cross" d="M-9 0 H9 M0 -9 V9" />
                      <text className="ag-vgo-label ag-vgo-label-ik" x={10} y={4}>
                        {ik.name}
                      </text>
                    </g>
                  )}

                  {polePx && (
                    <g
                      className="ag-vgo-pick ag-vgo-ik-pole"
                      data-selected={poleSelected ? "true" : undefined}
                      data-target-kind="ik-pole"
                      data-target-name={ik.name}
                      transform={`translate(${polePx[0].toFixed(1)}, ${polePx[1].toFixed(1)})`}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        onSelectTarget(poleTarget);
                      }}
                    >
                      <title>{`IK 极点 · ${ik.name}`}</title>
                      <circle className="ag-vgo-hit" r={10} />
                      <path className="ag-vgo-pole-diamond" d="M0 -6 L6 0 L0 6 L-6 0 Z" />
                      {poleSelected && (
                        <text className="ag-vgo-label ag-vgo-label-pole" x={9} y={4}>
                          {`${ik.name} 极点`}
                        </text>
                      )}
                    </g>
                  )}
                </g>
              );
            })}
          </g>

          {/* 5. Interactive 3D Translate / Rotate Gizmo */}
          {gizmoAnchor && gizmoOriginPx && selectedTarget && !editingLocked && (
            <g className="ag-vgo-gizmo" data-mode={effectiveMode}>
              {effectiveMode === "translate"
                ? AXES_ORDER.map((axis) => {
                    const dir =
                      selectedTarget.kind === "socket"
                        ? normalize3(rotateVecByQuat(gizmoAnchor.rot, AXIS_VECS[axis]))
                        : AXIS_VECS[axis];
                    const tipPx = projectPx(addScaled3(gizmoAnchor.origin, dir, gizmoScale));
                    if (!tipPx) return null;
                    const dx = tipPx[0] - gizmoOriginPx[0];
                    const dy = tipPx[1] - gizmoOriginPx[1];
                    const len = Math.hypot(dx, dy);
                    if (len < 8) return null;
                    const ux = dx / len;
                    const uy = dy / len;
                    const px = -uy;
                    const py = ux;
                    const arrowLen = Math.min(13, len * 0.45);
                    const arrowW = 4.8;
                    const baseX = tipPx[0] - ux * arrowLen;
                    const baseY = tipPx[1] - uy * arrowLen;
                    const poly = [
                      `${tipPx[0].toFixed(1)},${tipPx[1].toFixed(1)}`,
                      `${(baseX + px * arrowW).toFixed(1)},${(baseY + py * arrowW).toFixed(1)}`,
                      `${(baseX - px * arrowW).toFixed(1)},${(baseY - py * arrowW).toFixed(1)}`,
                    ].join(" ");
                    const labelX = tipPx[0] + ux * 11;
                    const labelY = tipPx[1] + uy * 11 + 3.5;
                    const hot = activeAxis === axis;
                    const color = hot ? "var(--warn-text)" : AXIS_TOKENS[axis];

                    return (
                      <g
                        key={`gizmo-t-${axis}`}
                        className="ag-vgo-axis-handle"
                        data-axis={axis}
                        data-hot={hot ? "true" : undefined}
                        onPointerEnter={() => setHoverAxis(axis)}
                        onPointerLeave={() => setHoverAxis((a) => (a === axis ? null : a))}
                        onPointerDown={(e) => startAxisDrag(axis, e)}
                      >
                        <title>{`沿 ${axis.toUpperCase()} 轴拖动平移`}</title>
                        <line
                          className="ag-vgo-axis-hit"
                          x1={gizmoOriginPx[0]}
                          y1={gizmoOriginPx[1]}
                          x2={tipPx[0]}
                          y2={tipPx[1]}
                        />
                        <line
                          className="ag-vgo-axis-shaft"
                          x1={gizmoOriginPx[0]}
                          y1={gizmoOriginPx[1]}
                          x2={baseX}
                          y2={baseY}
                          stroke={color}
                          strokeWidth={hot ? 3.4 : 2.5}
                        />
                        <polygon className="ag-vgo-axis-cone" points={poly} fill={color} />
                        <text
                          className="ag-vgo-axis-label"
                          x={labelX}
                          y={labelY}
                          fill={color}
                          textAnchor="middle"
                        >
                          {axis.toUpperCase()}
                        </text>
                      </g>
                    );
                  })
                : AXES_ORDER.map((axis) => {
                    const dir =
                      selectedTarget.kind === "socket"
                        ? normalize3(rotateVecByQuat(gizmoAnchor.rot, AXIS_VECS[axis]))
                        : AXIS_VECS[axis];
                    const [u, v] = buildPlaneBasis(dir);
                    const ring3d = circlePoints3D(gizmoAnchor.origin, u, v, gizmoScale * 0.85, 48);
                    const ringPx = ring3d.map(projectPx);
                    const d = polylinePath(ringPx, true);
                    if (!d) return null;
                    const labelPt = ringPx[0] ?? ringPx.find(Boolean) ?? null;
                    const hot = activeAxis === axis;
                    const color = hot ? "var(--warn-text)" : AXIS_TOKENS[axis];

                    return (
                      <g
                        key={`gizmo-r-${axis}`}
                        className="ag-vgo-axis-handle"
                        data-axis={axis}
                        data-hot={hot ? "true" : undefined}
                        onPointerEnter={() => setHoverAxis(axis)}
                        onPointerLeave={() => setHoverAxis((a) => (a === axis ? null : a))}
                        onPointerDown={(e) => startAxisDrag(axis, e)}
                      >
                        <title>{`绕 ${axis.toUpperCase()} 轴拖动旋转`}</title>
                        <path className="ag-vgo-ring-hit" d={d} />
                        <path
                          className="ag-vgo-ring"
                          d={d}
                          stroke={color}
                          strokeWidth={hot ? 3.2 : 2.2}
                        />
                        {labelPt && (
                          <text
                            className="ag-vgo-axis-label"
                            x={labelPt[0] + 8}
                            y={labelPt[1] - 5}
                            fill={color}
                          >
                            {axis.toUpperCase()}
                          </text>
                        )}
                      </g>
                    );
                  })}

              <circle
                className="ag-vgo-gizmo-center"
                cx={gizmoOriginPx[0]}
                cy={gizmoOriginPx[1]}
                r={4.2}
              />

              {dragInfo && (
                <g
                  className="ag-vgo-drag-readout"
                  transform={`translate(${(gizmoOriginPx[0] + 14).toFixed(1)}, ${(
                    gizmoOriginPx[1] - 16
                  ).toFixed(1)})`}
                >
                  <text className="ag-vgo-label ag-vgo-label-drag">
                    {dragInfo.mode === "translate"
                      ? `Δ${dragInfo.axis.toUpperCase()} ${dragInfo.total >= 0 ? "+" : ""}${dragInfo.total.toFixed(3)}`
                      : `↻${dragInfo.axis.toUpperCase()} ${dragInfo.total >= 0 ? "+" : ""}${(
                          (dragInfo.total * 180) /
                          Math.PI
                        ).toFixed(1)}°`}
                  </text>
                </g>
              )}
            </g>
          )}
        </svg>
      )}
    </div>
  );
};
