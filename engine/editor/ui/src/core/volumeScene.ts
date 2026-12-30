import {
  VOLUME_ENTITY_MIME, volumeAddress, dropVolumeEntity,
  type VolumeAddress, type SoftEntityRef, type VolumeComponents, type VolumeSceneEdit,
  type VolumeBindingDeclaration, type TargetKey, type VolumeOperation, type VolumeField,
  type TargetMeta, type VolumePoint, type VolumeTrace, type VolumeBridge, type VolumeGeometry, type BindingTrace,
} from "./volume.ts";

const defaults = {
  "falx.volume": { enabled: true, layer_mask: 0xffffffff, priority: 0, weight: 1, blend_distance: 0, falloff: "smoothstep" },
  "falx.volume_shape": { kind: "global", half_extents: [1, 1, 1], radius: 1 },
  "falx.volume_profile_binding": { weather: {} },
  "falx.volume_listener": { mode: "self", layer_mask: 0xffffffff },
  "falx.volume_binding": { declarations: [] },
} satisfies Partial<VolumeComponents>;

export type VolumeComponentKey = keyof typeof defaults;
export const isVolumeComponent = (key: string): key is VolumeComponentKey => Object.hasOwn(defaults, key);

// Scene documents may omit defaults. Every write replaces one whole component.
export function volumeComponent<K extends VolumeComponentKey>(key: K, value?: Record<string, unknown>): VolumeComponents[K] {
  return { ...defaults[key], ...value } as VolumeComponents[K];
}

type Row = Parameters<typeof volumeAddress>[1];
export function hasSourcePath(row: Row) {
  return typeof row === "number" || (row.live ? !!row.live.path?.length : /^\d+(\/\d+)*$/.test(row.key));
}

export function startEntityDrag(transfer: Pick<DataTransfer, "setData">, root: string, row: Row) {
  // Reparenting and ordinary references must never see a nested or indexed ID.
  const path = typeof row === "number" ? [row] : row.live?.path;
  if (path?.length === 1) transfer.setData("application/x-falx-entity", String(path[0]));
  if (!root || !hasSourcePath(row)) return;
  transfer.setData(VOLUME_ENTITY_MIME, JSON.stringify(volumeAddress(root, row)));
}

export function droppedReference(owner: VolumeAddress, transfer: Pick<DataTransfer, "getData">, target?: SoftEntityRef) {
  const ref = dropVolumeEntity(owner, transfer);
  // Local resolves relative to the declaration. Self in a sampling override
  // instead denotes the target, even if the dragged row is the declaring Volume.
  if (ref?.kind === "self" && target && target.kind !== "self")
    return { kind: "local", source_id: owner.path.at(-1)! } as const;
  return ref;
}

export function referencePath(owner: VolumeAddress, ref: SoftEntityRef, target?: SoftEntityRef): number[] {
  if (ref.kind === "instance_path") return ref.path;
  if (ref.kind === "local") return [...owner.path.slice(0, -1), ref.source_id];
  return target ? referencePath(owner, target) : owner.path;
}

export function sampleLabel(point: VolumePoint | null | undefined) {
  if (!point) return "采样位置不可用";
  if (!point.position) return point.fallback === "MissingPosition" ? "位置缺失，回退 World" : "World · 仅全局";
  const id = point.path?.join("/") ?? point.entity;
  const fallback = point.fallback === "AnchorUnavailable" ? "Anchor 不可用，回退 Self · " : "";
  return fallback + (id ? "#" + id + " · " : "") + point.position.map(n => +n.toFixed(3)).join(", ") + " m";
}

export const sameTarget = (a: TargetKey, b: TargetKey) => a.component === b.component && a.field === b.field;
type Rule = NonNullable<VolumeBindingDeclaration["rules"]>[number];
export function changeMapping(d: VolumeBindingDeclaration, target: TargetKey,
  action: "accept" | "automatic" | "enable" | "disable" | "clear" | Omit<Rule, "target">): VolumeBindingDeclaration {
  const other = (key: TargetKey) => !sameTarget(key, target);
  const disabled = (d.disabled ?? []).filter(other);
  if (action === "disable" || action === "enable")
    return { ...d, disabled: action === "disable" ? [...disabled, target] : disabled };
  const rules = (d.rules ?? []).filter(r => other(r.target));
  const accepted = (d.accepted ?? []).filter(other);
  if (action === "clear") return { ...d, disabled, accepted, rules };
  if (action === "accept" || action === "automatic")
    return { ...d, disabled, accepted: [...accepted, target], rules };
  // Keep acceptance so removing a manual override can restore the old mapping.
  return { ...d, rules: [...rules, { target, ...action }] };
}

// Narrow the operation picker using FieldMeta. The service validates the full
// source graph (including unloaded targets, their listeners and other owners).
export function allowedOperations(field: VolumeField, target: TargetMeta): VolumeOperation[] {
  if (!Object.hasOwn(field.default, target.kind)) return [];
  const semantic = field.semantic ?? "", unit = field.unit ?? "";
  return target.operations.filter(op => (field.operations ?? ["override"]).includes(op) &&
    (op === "multiply"
      ? !unit && (semantic === "scale" || (target.kind === "color" && semantic === target.semantic))
      : unit === target.unit && semantic === target.semantic));
}

export function bindingSamples(trace: VolumeTrace, path: number[]) {
  const key = path.join("/");
  const byDeclaration = new Map<number, BindingTrace[]>();
  for (const binding of trace.bindings) {
    for (const owner of binding.owners) {
      if (owner.path?.join("/") !== key) continue;
      const fields = byDeclaration.get(owner.index) ?? [];
      fields.push(binding);
      byDeclaration.set(owner.index, fields);
    }
  }
  return byDeclaration;
}

export function inspectVolume(api: VolumeBridge, path: number[], bindings: boolean) {
  let geometry: VolumeGeometry | undefined, trace: VolumeTrace | undefined, error: string | undefined;
  try {
    geometry = api.geometry([path])[0];
    // One built-in field is sufficient. The host also returns all installed
    // bindings for this entity and the targets its declarations own.
    if (bindings && !geometry.error && geometry.active)
      trace = api.trace({ world: 1, target: { kind: "entity", path }, group: "Light", field: "intensity" });
  } catch (e) {
    error = String(e);
  }
  return { geometry, trace, error: geometry?.error || error };
}

// The host coalesces immediate, local gesture writes. Only pointer release
// sends the last complete edit for project validation and history.
export function volumeGesture(api: Pick<VolumeBridge, "scene">) {
  let last: VolumeSceneEdit | undefined;
  let ended = false;
  return {
    async preview(edit: VolumeSceneEdit) {
      if (ended) return;
      last = edit;
      await api.scene(edit, { commit: false });
    },
    async finish(commit: boolean) {
      if (ended) return;
      ended = true;
      if (last) await api.scene(last, commit ? undefined : { cancelPreview: true });
    },
  };
}
