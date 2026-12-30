import { axes, plus, type Point, type Screen, type Vec } from "../viewportMath.ts";
import type { VolumeGeometry, VolumeSceneEdit, VolumeShape } from "../volume.ts";

type WorldShape = NonNullable<VolumeGeometry["shape"]>;

// The outer contour is an offset by Euclidean distance. At an oriented box's
// edges it follows quarter circles, not the corners of an expanded AABB.
export function volumeWire(shape: WorldShape, width: number): Vec[][] {
  if (shape.kind === "global") return [];
  const lines: Vec[][] = [];
  for (let i = 0; i < 3; i++) {
    const j = (i + 1) % 3, k = (i + 2) % 3;
    if (shape.kind === "sphere") {
      const r = shape.radius + width;
      lines.push(Array.from({ length: 65 }, (_, n) => {
        const angle = n * Math.PI / 32;
        return plus(plus(shape.center, axes[j], r * Math.cos(angle)), axes[k], r * Math.sin(angle));
      }));
      continue;
    }
    const { axes: basis, half_extents: size } = shape;
    for (const sign of [-1, 1]) {
      const center = plus(shape.center, basis[i], sign * size[i]);
      const ring: Vec[] = [];
      for (let corner = 0; corner < 4; corner++) {
        const x = corner === 0 || corner === 3 ? size[j] : -size[j];
        const y = corner < 2 ? size[k] : -size[k];
        for (let n = 0; n <= (width ? 8 : 0); n++) {
          const angle = (corner + n / 8) * Math.PI / 2;
          ring.push(plus(plus(center, basis[j], x + width * Math.cos(angle)), basis[k], y + width * Math.sin(angle)));
        }
      }
      lines.push([...ring, ring[0]]);
    }
  }
  return lines;
}

export interface VolumeHandle {
  field: "half_extents" | "radius" | "blend_distance";
  axis: number;
  point: Point;
  // Projected axis derivative, converted to metres per pixel.
  delta: Point;
}

export function volumeHandles(screen: Screen, { shape, volume }: VolumeGeometry): VolumeHandle[] {
  if (!shape || shape.kind === "global" || !volume) return [];
  const handles: VolumeHandle[] = [];
  const dirs = shape.kind === "sphere" ? [screen.right] : shape.axes;
  dirs.forEach((dir, axis) => {
    const radius = shape.kind === "sphere" ? shape.radius : shape.half_extents[axis];
    // Opposite sides keep width accessible when the transition is zero.
    for (const side of [1, -1]) {
      const width = side < 0;
      const position = plus(shape.center, dir, side * (radius + (width ? volume.blend_distance : 0)));
      const point = screen.project(position);
      const step = screen.pixel(position);
      const next = screen.project(plus(position, dir, side * step));
      if (!point || !next) continue;
      const x = next[0] - point[0], y = next[1] - point[1];
      const scale = x * x + y * y;
      if (scale < .025) continue;
      handles.push({
        field: width ? "blend_distance" : shape.kind === "box" ? "half_extents" : "radius",
        axis, point, delta: [step * x / scale, step * y / scale],
      });
    }
  });
  return handles;
}

// Always use the start of the gesture. The world/local ratio already includes
// parent transforms and the runtime's maximum absolute axis for spheres.
export function resizeVolume(geometry: VolumeGeometry, local: VolumeShape, handle: VolumeHandle, metres: number): VolumeSceneEdit {
  const { path, volume, shape } = geometry;
  const { field, axis } = handle;
  if (field === "blend_distance" && volume) {
    return { path, components: { "falx.volume": { ...volume, blend_distance: Math.max(0, volume.blend_distance + metres) } } };
  }
  const resize = (value: number, world: number) => Math.max(.0001, value + metres * value / world);
  if (field === "radius" && shape?.kind === "sphere")
    return { path, components: { "falx.volume_shape": { ...local, radius: resize(local.radius, shape.radius) } } };
  if (field === "half_extents" && shape?.kind === "box") {
    const size: Vec = [...local.half_extents];
    size[axis] = resize(size[axis], shape.half_extents[axis]);
    return { path, components: { "falx.volume_shape": { ...local, half_extents: size } } };
  }
  throw Error("Volume 形状已改变");
}
