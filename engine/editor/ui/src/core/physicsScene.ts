import type { ComponentValue, MeshProjection } from "./types";
import type { PropertyFieldSpec } from "./propertySchema";
import { mul, plus, tuple, type Vec } from "./viewportMath.ts";

export const COLLIDER = "falx.collider";
export const MOTOR = "falx.character_motor";
export const BODY = "falx.rigid_body";
export type Shape = "box" | "sphere" | "capsule" | "cylinder" | "convex_hull" | "tri_mesh";
export type Bounds = Pick<MeshProjection["model"], "aabb_min" | "aabb_max">;

const names: Record<string, string> = {
  static: "静态", dynamic: "动态", kinematic: "运动学",
  box: "盒体", sphere: "球体", capsule: "胶囊", cylinder: "圆柱",
  convex_hull: "凸包", tri_mesh: "三角网格",
};

export function physicsFields(key: string, value: ComponentValue, fields: PropertyFieldSpec[], motor = false) {
  if (key !== COLLIDER && key !== BODY && key !== MOTOR) return fields;
  const shape = value.shape ?? "box";
  return fields.filter(field => {
    if (field.choices) {
      field.choices = field.choices.map(c => ({ ...c, label: names[c.value] ?? c.label }));
    }
    if (key === COLLIDER) {
      // A motor consumes only the collider's layers and contact material.
      if (motor) return ["layer", "mask", "friction", "restitution"].includes(field.name);
      if (field.name === "size") {
        field.min = 0.0001;
        return shape === "box";
      }
      if (field.name === "radius") return shape === "sphere" || shape === "capsule" || shape === "cylinder";
      if (field.name === "half_height") return shape === "capsule" || shape === "cylinder";
    }
    if (key === BODY && motor && field.name === "kind") {
      field.readOnly = true;
      field.value = "kinematic";
      field.tooltip = "角色控制器接管刚体类型";
    }
    return true;
  });
}

// Use the source model's local bounds, independent of the resident LOD and
// entity scale. Replacing the full component keeps dimensions + center atomic.
export function fitCollider(value: ComponentValue, model?: Bounds): ComponentValue | undefined {
  if (!model || model.aabb_min.length !== 3 || model.aabb_max.length !== 3) return;
  const lo = tuple(model.aabb_min, 0), hi = tuple(model.aabb_max, 0);
  const extent = plus(hi, lo, -1);
  if (!extent.every(v => v >= 0 && Number.isFinite(v)) || !extent.some(v => v > 0)) return;
  const offset = mul(plus(lo, hi), 0.5);
  const size = extent.map(v => Math.max(0.0001, v));
  const radius = Math.max(0.0001, size[0] / 2, size[2] / 2);
  switch (value.shape ?? "box") {
    case "box": return { ...value, offset, size };
    case "sphere": return { ...value, offset, radius: Math.max(radius, size[1] / 2) };
    case "cylinder": return { ...value, offset, radius, half_height: Math.max(0.0001, size[1] / 2) };
    case "capsule": return { ...value, offset, radius, half_height: Math.max(0.0001, size[1] / 2 - radius) };
  }
}

export function localBounds(m: Float32Array): Bounds | undefined {
  if (m.length >= 38) return { aabb_min: tuple(m, 32), aabb_max: tuple(m, 35) };
}

export function meshShape(shape: unknown) {
  return shape === "tri_mesh" || shape === "convex_hull";
}

export type PhysicsComponent = typeof COLLIDER | typeof MOTOR;
export type LocalShape = {
  shape: Shape;
  offset: Vec;
  size: Vec;
  radius: number;
  half_height: number;
  sensor: boolean;
};

// Canonical values come from the component registry. A motor owns a Y capsule
// centered at its transform, and has no collider offset field.
export function localShape(key: PhysicsComponent, data: ComponentValue): LocalShape {
  return {
    shape: key === MOTOR ? "capsule" : (data.shape ?? "box") as Shape,
    offset: (data.offset ?? [0, 0, 0]) as Vec,
    size: (data.size ?? [1, 1, 1]) as Vec,
    radius: Number(data.radius ?? 0.5),
    half_height: Number(data.half_height ?? 0.5),
    sensor: data.sensor === true,
  };
}
