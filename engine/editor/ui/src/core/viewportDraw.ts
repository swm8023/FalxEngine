import type { ComponentValue, SceneEntity } from "./types";
import { bakedLightBounds } from "./bakedLightGuide";
import {
  type Basis,
  type Point,
  type Vec,
  Screen,
  axes,
  plus,
  dot,
  mul,
  cross,
  unit,
  tuple,
  basisOf,
  worldPoint,
} from "./viewportMath";

const ink = ["#ff8080", "#77e5a0", "#75b6ff"];
const tau = Math.PI * 2;
type Ctx = CanvasRenderingContext2D;
export type Handle = { index: number; points: Point[]; axis: Vec; pixels: number };
export type Gizmo = { origin: Point; handles: Handle[]; center: Vec; pivot: Vec; pixel: number };

function line(c: Ctx, a: Point, b: Point) {
  c.moveTo(...a);
  c.lineTo(...b);
}
function polygon(c: Ctx, points: Point[], fill: string) {
  c.beginPath();
  c.moveTo(...points[0]);
  for (const p of points.slice(1)) c.lineTo(...p);
  c.closePath();
  c.fillStyle = fill;
  c.fill();
}
function segment(c: Ctx, s: Screen, a: Vec, b: Vec) {
  const pair = s.segment(a, b);
  if (pair) line(c, ...pair);
}
function arrow(c: Ctx, a: Point, b: Point, color: string, scale: boolean, size = 1) {
  c.save();
  const dx = b[0] - a[0],
    dy = b[1] - a[1],
    len = Math.hypot(dx, dy) / size;
  c.translate(...a);
  c.rotate(Math.atan2(dy, dx));
  c.scale(size, size);
  c.strokeStyle = color;
  c.lineWidth = 2.6;
  c.beginPath();
  line(c, [0, 0], [len - 7, 0]);
  c.stroke();
  if (scale) {
    c.fillStyle = color;
    c.fillRect(len - 9, -4.5, 9, 9);
  } else {
    polygon(
      c,
      [
        [len - 13, -5],
        [len, 0],
        [len - 13, 5],
      ],
      color
    );
    polygon(
      c,
      [
        [len - 13, 0],
        [len, 0],
        [len - 13, 5],
      ],
      "#0003"
    );
  }
  c.restore();
}

// The triad uses the camera basis, never the selected entity's local orientation.
export function drawAxes(c: Ctx, screen: Screen) {
  const { right, up, forward } = screen;
  const small = screen.width < 520;
  c.save();
  c.translate(screen.width - (small ? 40 : 51), small ? 42 : 53);
  if (small) c.scale(0.88, 0.88);
  c.shadowColor = "#030710b0";
  c.shadowBlur = 3;
  c.shadowOffsetY = 1;
  c.font = "bold 11.5px Segoe UI, sans-serif";
  c.textAlign = "center";
  c.lineJoin = "round";
  const order = [0, 1, 2].sort((i, j) => forward[j] - forward[i]);
  for (const i of order) {
    const length = Math.hypot(right[i], up[i]);
    if (length < 0.16) continue;
    const dx = right[i] / length,
      dy = -up[i] / length;
    const l = 14 + 10 * length;
    c.strokeStyle = "#a8b5cc8a";
    c.lineWidth = 1.2;
    c.beginPath();
    line(c, [0, 0], [-dx * 14, -dy * 14]);
    c.stroke();
    arrow(c, [0, 0], [dx * l, dy * l], ink[i], false, 0.68);
    const x = dx * (l + 8),
      y = dy * (l + 8) + 4;
    c.lineWidth = 2.2;
    c.strokeStyle = "#0c1622b0";
    c.strokeText("XYZ"[i], x, y);
    c.fillStyle = ink[i];
    c.fillText("XYZ"[i], x, y);
  }
  c.shadowColor = "transparent";
  // Project three visible faces of a small cube.
  for (let i = 0; i < 3; i++) {
    if (Math.abs(forward[i]) < 0.001) continue;
    const face = mul(axes[i], forward[i] > 0 ? -1 : 1);
    const vertices = [
      [1, 1],
      [-1, 1],
      [-1, -1],
      [1, -1],
    ].map(([a, b]): Point => {
      const p = plus(plus(face, axes[(i + 1) % 3], a), axes[(i + 2) % 3], b);
      return [dot(p, right) * 4.65, -dot(p, up) * 4.65];
    });
    polygon(c, vertices, ["#516278", "#c3cfdd", "#8596ac"][i]);
    c.strokeStyle = "#d3dce9";
    c.lineWidth = 0.75;
    c.stroke();
  }
  c.restore();
}

export function drawGrid(c: Ctx, s: Screen, view: number) {
  const a = axes[view >= 5 ? 2 : 0],
    b = axes[view <= 2 ? 2 : 1];
  const eye = tuple(s.vp, 38);
  const pivot = plus(eye, s.forward, view ? 0 : Math.max(0.5, Math.abs(eye[1])));
  const step = 10 ** Math.floor(Math.log10(Math.max(1e-6, s.pixel(pivot) * 75)));
  const span = view ? Math.min(260, Math.ceil((s.pixel(pivot) * Math.max(s.width, s.height)) / step)) : 55;
  const mid = plus(mul(a, Math.round(dot(a, pivot) / step) * step), b, Math.round(dot(b, pivot) / step) * step);
  for (const major of [false, true]) {
    c.beginPath();
    for (let i = -span; i <= span; i++) {
      if ((i % 5 === 0) !== major) continue;
      for (const [u, v] of [
        [a, b],
        [b, a],
      ]) {
        const p = plus(mid, u, i * step);
        segment(c, s, plus(p, v, -step * span), plus(p, v, step * span));
      }
    }
    c.lineWidth = 1;
    c.strokeStyle = major ? "#a2bfd851" : "#a2bfd820";
    c.stroke();
  }
}

function boxEdges(c: Ctx, s: Screen, m: Float32Array, min: Vec, max: Vec) {
  const p = Array.from({ length: 8 }, (_, i) =>
    worldPoint(m, [i & 1 ? max[0] : min[0], i & 2 ? max[1] : min[1], i & 4 ? max[2] : min[2]])
  );
  for (let i = 0; i < 8; i++) for (const d of [1, 2, 4]) if (!(i & d)) segment(c, s, p[i], p[i | d]);
}

export function drawBounds(c: Ctx, s: Screen, m: Float32Array) {
  boxEdges(c, s, m, tuple(m, 32), tuple(m, 35));
}

export function drawBakedLightGuide(c: Ctx, s: Screen, m: Float32Array, component: ComponentValue) {
  const boxes = bakedLightBounds(component);
  if (!boxes || !m.subarray(16, 32).every(Number.isFinite)) return;
  const [x, y, z] = basisOf(m);
  if (Math.abs(dot(x, cross(y, z))) <= 1e-10) return;
  c.save();
  c.shadowColor = "#000b";
  c.shadowBlur = 2;
  c.lineWidth = 1.5;
  c.strokeStyle = "#ffca64";
  c.setLineDash([]);
  c.beginPath();
  boxEdges(c, s, m, boxes.outer.min, boxes.outer.max);
  c.stroke();
  if (boxes.core) {
    c.strokeStyle = "#85ecf5";
    c.lineWidth = 1.25;
    c.setLineDash([5, 4]);
    c.beginPath();
    boxEdges(c, s, m, boxes.core.min, boxes.core.max);
    c.stroke();
  }
  c.restore();
}

function circle(center: Vec, x: Vec, y: Vec, radius: number) {
  return Array.from({ length: 65 }, (_, i) =>
    plus(plus(center, x, Math.cos((i * tau) / 64) * radius), y, Math.sin((i * tau) / 64) * radius)
  );
}

export function drawGuide(c: Ctx, s: Screen, entity: SceneEntity, m: Float32Array, selected: boolean) {
  const { camera, light } = entity;
  const p = camera?.eye ?? tuple(m, 28);
  const screen = s.project(p),
    col = camera ? "#7dc9ff" : "#ffca64";
  const connect = (points: Vec[]) => points.forEach((a, i) => segment(c, s, a, points[(i + 1) % points.length]));
  const rect = (p: Vec, x: Vec, y: Vec, w: number, h: number) =>
    [
      [1, 1],
      [1, -1],
      [-1, -1],
      [-1, 1],
    ].map(([a, b]) => plus(plus(p, x, w * a), y, h * b));
  if (selected) {
    c.save();
    c.beginPath();
    c.strokeStyle = col;
    c.lineWidth = 1.3;
    c.globalAlpha = 0.85;
    if (camera) {
      const f = unit(plus(camera.look_at, p, -1));
      const x = Math.abs(f[1]) > 0.99999 ? axes[0] : unit(cross(f, axes[1])),
        y = cross(x, f);
      const planes = [camera.near, camera.far].map((d) => {
        const h = d * Math.tan(camera.fov_y * 0.5);
        return rect(plus(p, f, d), x, y, (h * s.width) / s.height, h);
      });
      planes.forEach(connect);
      planes[0].forEach((v, i) => segment(c, s, v, planes[1][i]));
      segment(c, s, p, camera.look_at);
    } else if (light) {
      const [x, y, z] = basisOf(m).map(unit);
      const f = mul(z, -1),
        r = light.range;
      if (light.kind === "point") {
        for (let i = 0; i < 3; i++) connect(circle(p, axes[i], axes[(i + 1) % 3], r));
      } else if (light.kind === "spot") {
        for (const angle of [light.inner_cone, light.outer_cone]) {
          const cone = circle(plus(p, f, r * Math.cos(angle)), x, y, r * Math.sin(angle));
          connect(cone);
          for (const i of [0, 16, 32, 48]) segment(c, s, p, cone[i]);
        }
      } else if (light.kind === "rect") {
        const [w, h] = light.rect_size;
        connect(rect(p, x, y, w / 2, h / 2));
        segment(c, s, p, plus(p, f, r));
      } else {
        for (const i of [-0.18, 0, 0.18]) {
          const v = plus(p, x, i);
          segment(c, s, v, plus(v, f, 1));
        }
      }
    }
    c.stroke();
    c.restore();
  }
  if (!screen) return null;
  c.save();
  c.translate(...screen);
  c.fillStyle = "#19202cde";
  c.strokeStyle = col;
  c.lineWidth = 1.4;
  c.beginPath();
  c.arc(0, 0, 10, 0, tau);
  c.fill();
  if (selected) c.stroke();
  c.beginPath();
  if (camera) {
    c.rect(-6, -3, 12, 7);
    c.moveTo(2.3, 0.5);
    c.arc(0, 0.5, 2.3, 0, tau);
    line(c, [-2, -5], [2, -5]);
  } else {
    c.arc(0, 0, 3, 0, tau);
    for (let i = 0; i < 8; i++) {
      c.rotate(Math.PI / 4);
      line(c, [5, 0], [6.6, 0]);
    }
  }
  c.stroke();
  c.restore();
  return screen;
}

export function drawGizmo(
  c: Ctx,
  s: Screen,
  m: Float32Array,
  entity: SceneEntity,
  tool: number,
  local: boolean,
  centered: boolean,
  active: number | null
): Gizmo | null {
  const center: Vec = centered && entity.mesh_renderer ? mul(plus(tuple(m, 32), tuple(m, 35)), 0.5) : [0, 0, 0];
  const pivot = entity.camera?.eye ?? worldPoint(m, center);
  const origin = s.project(pivot);
  if (!origin) return null;
  const pixel = s.pixel(pivot);
  const dirs = local ? basisOf(m).map(unit) : axes;
  const size = Math.min(76, Math.max(42, Math.min(s.width, s.height) * 0.19));
  const handles: Handle[] = [];
  c.save();
  c.shadowColor = "#0009";
  c.shadowBlur = 3;
  for (let i = 0; i < 3; i++) {
    const axis = dirs[i],
      color = active === i ? "#ffdc69" : ink[i];
    if (tool === 2) {
      const points = circle(pivot, dirs[(i + 1) % 3], dirs[(i + 2) % 3], size * pixel * 0.83).map((v) =>
        s.project(v)
      );
      if (points.some((p) => !p)) continue;
      const ring = points as Point[];
      c.strokeStyle = color;
      c.lineWidth = 2.5;
      c.beginPath();
      ring.forEach((p) => c.lineTo(...p));
      c.stroke();
      handles.push({ index: i, axis, points: ring, pixels: size });
    } else {
      const end = s.project(plus(pivot, axis, pixel * size));
      if (!end) continue;
      const pixels = Math.hypot(end[0] - origin[0], end[1] - origin[1]);
      if (pixels < 10) continue;
      arrow(c, origin, end, color, tool === 3);
      handles.push({ index: i, axis, points: [origin, end], pixels });
    }
  }
  if (tool !== 2) {
    c.fillStyle = active === 3 ? "#ffdc69" : "#f5f8fc";
    c.fillRect(origin[0] - 4, origin[1] - 4, 8, 8);
  }
  c.restore();
  return { origin, handles, center, pivot, pixel };
}
