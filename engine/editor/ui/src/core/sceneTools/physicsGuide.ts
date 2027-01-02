import type { ComponentValue } from "../types";
import type { EngineBridge } from "../engineBridge";
import {
  COLLIDER, MOTOR, fitCollider, localShape, meshShape, type Bounds, type PhysicsComponent,
} from "../physicsScene.ts";
import {
  apply, cross, dot, inverse, mul, plus, tuple, unit, type Basis, type Point, type Screen, type Vec,
} from "../viewportMath.ts";
import { volumeWire } from "./volumeGuide.ts";

export type PhysicsEdges = [Vec, Vec][];

export function physicsGuide(key: PhysicsComponent, value: ComponentValue, matrix: ArrayLike<number>,
  bounds?: Bounds, edges?: PhysicsEdges) {
  const local = localShape(key, value);
  const basis: Basis = [tuple(matrix, 0), tuple(matrix, 4), tuple(matrix, 8)];
  const scale = basis.map(axis => Math.hypot(...axis));
  const axes = basis.map(unit) as Basis;
  const origin = tuple(matrix, 12);
  if (![...scale, ...origin, ...local.offset].every(Number.isFinite) ||
      Math.abs(dot(basis[0], cross(basis[1], basis[2]))) < 1e-12) return;
  const pivot = plus(origin, apply(basis, local.offset));
  const isMesh = meshShape(local.shape);
  const fit = isMesh && fitCollider({}, bounds);
  const center = fit ? plus(pivot, apply(basis, fit.offset as Vec)) : pivot;
  const size = fit ? fit.size as Vec : local.size;
  const half = size.map((v, i) => v * scale[i] / 2) as Vec;
  const radialScale = local.shape === "sphere" ? Math.max(...scale) : Math.max(scale[0], scale[2]);
  return {
    key, value, local, basis, axes, scale, pivot, center, half, radialScale,
    radius: local.radius * radialScale, height: local.half_height * scale[1],
    missingBounds: isMesh && !fit, edges,
  };
}

export type PhysicsGuide = NonNullable<ReturnType<typeof physicsGuide>>;

export function physicsWire(g: PhysicsGuide): Vec[][] {
  const { local, center, axes, half, radius, height } = g;
  if (g.edges?.length) return g.edges.map(edge => edge.map(point => plus(g.pivot, apply(g.basis, point))));
  if (g.missingBounds) return [];
  if (local.shape === "box" || meshShape(local.shape))
    return volumeWire({ kind: "box", center, axes, half_extents: half }, 0);
  if (local.shape === "sphere")
    return volumeWire({ kind: "sphere", center, radius }, 0);
  const [x, y, z] = axes;
  const lines: Vec[][] = [];
  const arc = (p: Vec, a: Vec, b: Vec, count: number) =>
    Array.from({ length: count + 1 }, (_, i) => {
      const theta = i * Math.PI / 20;
      return plus(plus(p, a, radius * Math.cos(theta)), b, radius * Math.sin(theta));
    });
  for (const side of [-1, 1]) {
    const end = plus(center, y, height * side);
    lines.push(arc(end, x, z, 40));
    for (const axis of [x, z]) {
      const edge = plus(center, axis, radius * side);
      lines.push([plus(edge, y, -height), plus(edge, y, height)]);
      if (local.shape === "capsule") lines.push(arc(end, axis, mul(y, side), 20));
    }
  }
  return lines;
}

export interface PhysicsHandle {
  guide: PhysicsGuide;
  point: Point;
  field: "size" | "offset" | "radius" | "half_height";
  axis: number;
  // Screen pixels to local component units, frozen at pointer down.
  dx: Vec;
  dy: Vec;
}

export function physicsHandles(screen: Screen, guide: PhysicsGuide) {
  const handles: PhysicsHandle[] = [];
  const { key, axes, center, half, height, radius, radialScale, scale, local, pivot, basis } = guide;
  const point = screen.project(pivot);
  if (point && key === COLLIDER) {
    const step = screen.pixel(pivot);
    handles.push({
      guide, field: "offset", point, axis: 0,
      dx: inverse(basis, mul(screen.right, step)),
      dy: inverse(basis, mul(screen.up, -step)),
    });
  }
  if (meshShape(local.shape)) return handles;
  function pair(field: PhysicsHandle["field"], dir: Vec, length: number, units: number, axis = 0) {
    for (const side of [-1, 1]) {
      const p = plus(center, dir, side * length);
      const step = screen.pixel(p);
      const point = screen.project(p), next = screen.project(plus(p, dir, side * step));
      if (!point || !next) continue;
      const x = next[0] - point[0], y = next[1] - point[1], d = x * x + y * y;
      if (d < 0.025) continue;
      const k = step * units / d;
      handles.push({ guide, point, field, axis, dx: [k * x, 0, 0], dy: [k * y, 0, 0] });
    }
  }
  if (local.shape === "box") {
    for (let i = 0; i < 3; i++) pair("size", axes[i], half[i], 2 / scale[i], i);
  } else if (local.shape === "sphere") {
    pair("radius", screen.right, radius, 1 / radialScale);
  } else {
    for (const axis of [axes[0], axes[2]]) pair("radius", axis, radius, 1 / radialScale);
    pair("half_height", axes[1], height + (local.shape === "capsule" ? radius : 0), 1 / scale[1]);
  }
  return handles;
}

// Always apply the total displacement to the original local shape, never to a
// previous preview. Keep the entity transform and non-geometric properties.
export function editPhysics(h: PhysicsHandle, delta: Point, snap = 0): ComponentValue {
  const { guide: { key, local, value }, field, axis } = h;
  const d = plus(mul(h.dx, delta[0]), h.dy, delta[1]);
  const quantize = (n: number) => snap > 0 ? Math.round(n / snap) * snap : n;
  if (field === "offset") return { ...value, offset: plus(local.offset, d.map(quantize) as Vec) };
  if (field === "size") {
    const size: Vec = [...local.size];
    size[axis] = Math.max(0.0001, size[axis] + quantize(d[0]));
    return { ...value, size };
  }
  const min = key === MOTOR && field === "half_height" ? 0 : 0.0001;
  return { ...value, [field]: Math.max(min, local[field] + quantize(d[0])) };
}

// The edit session folds consecutive previews into one undo record. Cancel
// through the same session, including on lost capture or a failed commit.
export function physicsGesture(bridge: Pick<EngineBridge, "changeComponent">, id: number, handle: PhysicsHandle) {
  const { key, value } = handle.guide;
  let last: ComponentValue | undefined;
  let ended = false;
  return {
    preview(delta: Point, snap: number) {
      if (ended) return;
      const next = editPhysics(handle, delta, snap);
      const field = handle.field;
      if (JSON.stringify(next[field]) === JSON.stringify((last ?? value)[field])) return;
      bridge.changeComponent(id, key, next, { commit: false });
      last = next;
    },
    finish(commit: boolean) {
      if (ended) return;
      ended = true;
      if (!last) return;
      if (commit && JSON.stringify(last[handle.field]) !== JSON.stringify(value[handle.field])) {
        try {
          bridge.changeComponent(id, key, last, { commit: true });
          return;
        } catch (error) {
          bridge.changeComponent(id, key, value, { cancelPreview: true });
          throw error;
        }
      }
      bridge.changeComponent(id, key, value, { cancelPreview: true });
    },
  };
}

export function drawPhysicsGuide(ctx: CanvasRenderingContext2D, screen: Screen, guide: PhysicsGuide,
  selected: boolean, editable: boolean, kind?: string) {
  const handles = editable ? physicsHandles(screen, guide) : [];
  const { local, key } = guide;
  const color = local.sensor ? "#ffd072" : key === MOTOR ? "#cfacff" :
    selected || kind === "dynamic" ? "#5af5ae" : kind === "kinematic" ? "#76b6ff" : "#91d9ed";
  ctx.save();
  ctx.beginPath();
  for (const line of physicsWire(guide)) {
    for (let i = 1; i < line.length; i++) {
      const pair = screen.segment(line[i - 1], line[i]);
      if (pair) { ctx.moveTo(...pair[0]); ctx.lineTo(...pair[1]); }
    }
  }
  ctx.setLineDash(meshShape(local.shape) && !guide.edges ? [2, 4] : local.sensor ? [6, 3] : []);
  ctx.lineWidth = selected ? 3.5 : 2.5;
  ctx.strokeStyle = "#07152799";
  ctx.stroke();
  ctx.lineWidth = selected ? 1.8 : 1.2;
  ctx.strokeStyle = color;
  ctx.stroke();
  ctx.setLineDash([]);
  ctx.strokeStyle = "#071527";
  ctx.lineWidth = 1.5;
  for (const handle of handles) {
    const offset = handle.field === "offset";
    ctx.save();
    ctx.translate(...handle.point);
    if (offset) ctx.rotate(Math.PI / 4);
    ctx.fillStyle = offset ? "#ffffff" : color;
    ctx.fillRect(-4, -4, 8, 8);
    ctx.strokeRect(-4, -4, 8, 8);
    ctx.restore();
  }
  ctx.restore();
  return handles;
}
