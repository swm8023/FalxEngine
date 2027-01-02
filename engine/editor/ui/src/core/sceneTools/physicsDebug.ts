import type { ComponentValue } from "../types";
import type { MapClient } from "../mapClient";
import { COLLIDER, MOTOR, type Bounds } from "../physicsScene.ts";
import { Screen, plus, type Vec } from "../viewportMath.ts";
import { drawPhysicsGuide, physicsGuide, type PhysicsEdges } from "./physicsGuide.ts";

export interface PhysicsSnapshot {
  vp: number[];
  world: number;
  total: number;
  stats: {
    tick: number;
    dynamic: number;
    sleeping: number;
    sensors: number;
    contacts: number;
    intersections: number;
    skipped: number;
  };
  contacts: [Vec, Vec][];
  rows: Array<{
    entity: string;
    matrix: number[];
    kind: "static" | "kinematic" | "dynamic";
    motor: boolean;
    value: ComponentValue;
    bounds?: Bounds;
    wire?: string | null;
  }>;
}

// A new geometry version gets a new key. Share edges between selection and
// debug drawing, evict old worlds, and amortize cold native IPC across frames.
const caches = new WeakMap<MapClient, Map<string, PhysicsEdges | null>>();
export function wireReader(maps: MapClient) {
  const cache = caches.get(maps) ?? new Map<string, PhysicsEdges | null>();
  caches.set(maps, cache);
  let requests = 2, remaining = 8192;
  return (entity: string, wire?: string | null) => {
    if (!wire || remaining <= 0) return;
    if (!cache.has(wire)) {
      if (requests-- <= 0) return;
      if (cache.size >= 32) cache.delete(cache.keys().next().value!);
      cache.set(wire, maps.command<PhysicsEdges | null>("physics_mesh", { entity, wire }));
    }
    const edges = cache.get(wire);
    if (!edges?.length || edges.length > remaining) return;
    remaining -= edges.length;
    return edges;
  };
}

export function drawPhysicsDebug(ctx: CanvasRenderingContext2D, w: number, h: number,
  data: PhysicsSnapshot, selected?: string, readWire?: ReturnType<typeof wireReader>) {
  const screen = new Screen(Float32Array.from(data.vp), w, h);
  ctx.save();
  ctx.lineJoin = "round";
  for (const row of data.rows) {
    if (row.entity === selected) continue;
    const guide = physicsGuide(row.motor ? MOTOR : COLLIDER, row.value, row.matrix, row.bounds,
      readWire?.(row.entity, row.wire));
    if (guide) drawPhysicsGuide(ctx, screen, guide, false, false, row.kind);
  }
  ctx.strokeStyle = ctx.fillStyle = "#ff8468";
  ctx.lineWidth = 2;
  for (const [point, normal] of data.contacts) {
    const p = screen.project(point);
    if (!p) continue;
    ctx.beginPath();
    ctx.arc(...p, 3, 0, 2 * Math.PI);
    ctx.fill();
    const end = screen.project(plus(point, normal, 0.22));
    if (end) {
      ctx.beginPath();
      ctx.moveTo(...p);
      ctx.lineTo(...end);
      ctx.stroke();
    }
  }
  const count = data.total > data.rows.length ? `${data.rows.length}/${data.total}` : data.total;
  const { tick, dynamic, sleeping, sensors, contacts, intersections, skipped } = data.stats;
  // Before the first step the solver has no statistics. Count authored
  // shapes in the visible sample and omit simulation-only counters.
  const bodies = tick ? dynamic : data.rows.filter(r => r.kind === "dynamic").length;
  const triggers = tick ? sensors : data.rows.filter(r => r.value.sensor).length;
  const text = `物理  ${count}    动态  ${bodies}    触发器  ${triggers}` +
    (tick ? `    休眠  ${sleeping}    接触  ${contacts}    触发  ${intersections}` : "") +
    (skipped ? `    跳过  ${skipped}` : "");
  ctx.font = "12px sans-serif";
  ctx.lineWidth = 3;
  ctx.strokeStyle = "#091727";
  ctx.strokeText(text, 14, h - 44);
  ctx.fillStyle = "#c3f8ef";
  ctx.fillText(text, 14, h - 44);
  ctx.restore();
}
