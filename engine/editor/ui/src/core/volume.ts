// JSON wire types mirror falx_runtime::volume and the persistent component
// descriptors. The Rust host owns clock advancement, sampling and undo.
import type { AssetRecord, EditModeOptions } from "./types";
import type { TreeNode } from "./worldHierarchy";

export type Vec3 = [number, number, number];
type Vec4 = [number, number, number, number];
export type VolumeTypeKey = { native: string } | { dynamic: string };
export type VolumeOperation = "override" | "multiply" | "add" | "lerp";
export interface VolumeKinds {
  float: number; int: number; angle: number; bool: boolean; enum: string; resource: string;
  vec2: [number, number]; vec3: Vec3; vec4: Vec4; color: Vec3; quaternion: Vec4;
}
export type VolumeValue = { [K in keyof VolumeKinds]: { [P in K]: VolumeKinds[K] } }[keyof VolumeKinds];
export interface TargetKey { component: string; field: string }
export interface TargetMeta {
  key: string; semantic: string; unit: string; min: number | null; max: number | null;
  kind: keyof VolumeKinds; operations: VolumeOperation[];
}
export interface VolumeField {
  key: string; default: VolumeValue; display_name?: string; semantic?: string; unit?: string;
  min?: number | null; max?: number | null; choices?: string[]; operations?: VolumeOperation[];
  targets?: (TargetKey & { operation?: VolumeOperation | null })[];
}
export interface VolumeDefinition {
  key: VolumeTypeKey; display_name?: string; version: number; fields: VolumeField[];
}
export interface VolumeTrack {
  interpolation?: "linear" | "smoothstep";
  keys: { hour: number; value: VolumeValue }[];
}
export interface ProfileField {
  key: string; enabled: boolean; source: { constant: VolumeValue } | { track: VolumeTrack };
}
export interface VolumeGroup {
  id: string; type_key: VolumeTypeKey; version: number; fields: ProfileField[];
}
export interface VolumeProfile { uid: string; version: number; groups: VolumeGroup[] }
export type VolumeSource = { definition: VolumeDefinition } | { profile: VolumeProfile };
export interface VolumeDocument { path: string; source: VolumeSource }
export type VolumeKind = "VolumeType" | "VolumeProfile";
export interface VolumeCatalog {
  definitions: VolumeDefinition[]; engine_keys: VolumeTypeKey[];
  groups: [string, VolumeTypeKey, number][];
  targets: Record<string, TargetMeta[]>;
  assets: { uid: string; path: string; kind: VolumeKind }[];
}
export interface FieldReference {
  asset: string; path: string; group: string; field: string | null;
  entity: number | null; declaration: number | null; target: TargetKey | null;
}
export type SoftEntityRef = { kind: "self" } | { kind: "local"; source_id: number }
  | { kind: "instance_path"; root: string; path: number[] };
export interface VolumeListener {
  mode: "world" | "self" | "anchor"; layer_mask: number; anchor?: SoftEntityRef | null;
}
export interface VolumeBindingDeclaration {
  group: string; target?: SoftEntityRef; sampling?: VolumeListener | null;
  accepted?: TargetKey[]; disabled?: TargetKey[];
  rules?: { source: string; target: TargetKey; operation: VolumeOperation; weight?: number }[];
}
export interface Volume {
  enabled: boolean; layer_mask: number; priority: number; weight: number;
  blend_distance: number; falloff: "smoothstep" | "linear" | "quadratic";
}
export interface VolumeShape { kind: "global" | "box" | "sphere"; radius: number; half_extents: Vec3 }
export interface EnvironmentSettings {
  hour: number; speed: number; paused: boolean; default_weather: string; weights: Record<string, number>;
}
export interface VolumeComponents {
  "falx.volume": Volume;
  "falx.volume_shape": VolumeShape;
  "falx.volume_listener": VolumeListener;
  "falx.volume_binding": { declarations: VolumeBindingDeclaration[] };
  "falx.volume_profile_binding": { default_profile?: string | null; weather: Record<string, string> };
  "falx.environment_settings": EnvironmentSettings;
}
export interface VolumeSceneEdit {
  path: number[];
  // Each supplied component replaces its complete value. Missing fields
  // take the engine defaults. Use null to remove the component.
  components: { [K in keyof VolumeComponents]?: (Partial<VolumeComponents[K]> & { version?: number }) | null };
}
export interface VolumeWrite {
  edits?: (VolumeDocument & { create?: boolean })[];
  scene?: VolumeSceneEdit;
  repair?: boolean;
  validate_only?: boolean;
}
export interface VolumeResult { needs_repair: boolean; references: FieldReference[] }
export type VolumeRequest =
  | { op: "catalog" }
  | { op: "read"; uid: string }
  | { op: "impact"; key: VolumeTypeKey; field?: string }
  | { op: "match"; key: VolumeTypeKey; declaration: VolumeBindingDeclaration; component: string }
  | ({ op: "write" } & VolumeWrite);
export interface VolumeReplies {
  catalog: VolumeCatalog; read: VolumeDocument; impact: FieldReference[];
  match: TargetKey[]; write: VolumeResult;
}

export interface WorldSelection { world: number; instance?: number }
export interface VolumeWorld extends WorldSelection {
  instance: number; map: string; active: boolean; play: boolean;
  views: { view: number; main: string; cameras: { entity: string; path: number[] | null }[] }[];
}
export interface VolumeState extends WorldSelection {
  hour: number; speed: number; paused: boolean; weights: Record<string, number> | null;
  target: Record<string, number>; progress: number; ready: boolean; diagnostics: string[];
  globals: { wind: Vec4; baked_lighting_blend: number };
  stats: Record<"candidates" | "distance_tests" | "track_samples" | "programs" | "waiting" |
    "conflicts" | "rebinds" | "writes" | "removals" | "samples" | "cache_hits" | "prefixes", number>;
}
export interface PreviewInput {
  hour?: number; speed?: number; paused?: boolean; step?: number;
  weights?: Record<string, number>; seconds?: number; retry?: boolean;
}
export type VolumeTarget =
  | { kind: "world" } | { kind: "entity"; path: number[] } | { kind: "live"; entity: string }
  | { kind: "position"; position: Vec3; mask: number }
  | { kind: "view"; view: number; camera?: string };
export interface VolumeQuery extends WorldSelection {
  target: VolumeTarget; group: string; field?: string;
  android?: boolean; sampled_depth?: boolean;
}
export interface VolumePoint {
  position: Vec3 | null; mask: number; entity: string | null; path: number[] | null;
  fallback: "AnchorUnavailable" | "MissingPosition" | null;
}
export interface VolumeGeometry {
  path: number[]; error?: string; active?: boolean; entity?: string; point?: VolumePoint | null;
  volume?: Volume; bounds?: [Vec3, Vec3] | null;
  shape?: { kind: "global" } | { kind: "box"; center: Vec3; axes: [Vec3, Vec3, Vec3]; half_extents: Vec3 }
    | { kind: "sphere"; center: Vec3; radius: number };
}
export interface VolumeCandidate {
  source: string; entity: string; path: number[] | null; local: boolean;
  priority: number; distance: number; weight: number;
}
export interface TraceStep {
  source: string; origin: string; profile: string | null; weight: number; outcome: string;
}
export interface FieldTrace {
  baseline: VolumeValue; contributed: boolean; value: VolumeValue; overrides: TraceStep[];
  branches: Record<string, { weight: number; value: VolumeValue; unrounded_int: number | null; steps: TraceStep[] }>;
}
export interface BindingTrace {
  entity: string; path: number[] | null;
  component: string; field: string; operation: VolumeOperation; weight: number;
  owners: { entity: string; path: number[] | null; index: number; group: string | null }[];
  source: string; trace: FieldTrace; point: VolumePoint; candidates: VolumeCandidate[];
  base: Record<string, unknown>; resolved: boolean; final: Record<string, unknown>;
}
export interface VolumeTrace {
  state: VolumeState; group: string; point: VolumePoint; candidates: VolumeCandidate[];
  fields: Record<string, FieldTrace & { final: VolumeValue }>;
  declarations: { index: number; group: string; target: SoftEntityRef; entity: string | null;
    path: number[] | null; point: VolumePoint | null }[];
  bindings: BindingTrace[]; adjustments: { fields: string[]; reason: string }[];
}

export interface VolumeBridge {
  request<T extends VolumeRequest>(request: T): Promise<VolumeReplies[T["op"]]>;
  write(change: VolumeWrite): Promise<VolumeResult>;
  scene(change: VolumeSceneEdit, options?: EditModeOptions): Promise<void>;
  worlds(): VolumeWorld[];
  state(selection?: WorldSelection): VolumeState;
  preview(input: PreviewInput, instance?: number): void;
  trace(query: VolumeQuery): VolumeTrace;
  geometry(paths: number[][], selection?: WorldSelection): VolumeGeometry[];
  undo(): void;
  redo(): void;
}

export const isVolumeAsset = (asset: Pick<AssetRecord, "kind">) =>
  asset.kind === "VolumeType" || asset.kind === "VolumeProfile";

export function newVolumeDocument(kind: VolumeKind, folder: string, name: string, uid: string = crypto.randomUUID()) {
  const directory = folder.replace(/^\/+|\/+$/g, "").replace(/^assets(\/|$)/, "");
  const stem = name.trim();
  if (!stem || stem.startsWith(".") || /[\\/:*?"<>|]/.test(stem) ||
    directory.split("/").some(segment => segment.startsWith(".") || segment.includes("\\")))
    throw Error("Volume 资产路径无效");
  const ext = kind === "VolumeType" ? ".volume-type.toml" : ".volume.toml";
  const path = ["assets", directory, stem + ext].filter(Boolean).join("/");
  const source: VolumeSource = kind === "VolumeType"
    ? { definition: { key: { dynamic: uid }, display_name: stem, version: 1, fields: [] } }
    : { profile: { uid, version: 1, groups: [] } };
  return { path, source, create: true };
}

export const VOLUME_ENTITY_MIME = "application/x-falx-volume-entity";
export interface VolumeAddress { root: string; path: number[] }

function validPath(path: unknown): path is number[] {
  return Array.isArray(path) && path.length > 0 && path.every(id => Number.isInteger(id) && id > 0 && id <= 0xffffffff);
}

// Both hierarchy panels use source IDs. An indexed, unmounted row is valid.
// A runtime entity handle (the @... key) must never become a saved reference.
export function volumeAddress(root: string, row: number | Pick<TreeNode, "key" | "live">): VolumeAddress {
  const path = typeof row === "number" ? [row] : row.live ? row.live.path :
    /^\d+(\/\d+)*$/.test(row.key) ? row.key.split("/").map(Number) : null;
  if (!root || !validPath(path)) throw Error("实体没有可保存的源地址");
  return { root, path: [...path] };
}

export function softEntityRef(owner: VolumeAddress, target: VolumeAddress): SoftEntityRef {
  if (!owner.root || owner.root !== target.root || !validPath(owner.path) || !validPath(target.path))
    throw Error("目标不属于当前地图");
  const path = target.path;
  if (owner.path.length === path.length && owner.path.slice(0, -1).every((id, i) => id === path[i])) {
    const source_id = path.at(-1)!;
    return source_id === owner.path.at(-1) ? { kind: "self" } : { kind: "local", source_id };
  }
  return { kind: "instance_path", root: owner.root, path: [...path] };
}

export function dropVolumeEntity(owner: VolumeAddress, transfer: Pick<DataTransfer, "getData">) {
  const text = transfer.getData(VOLUME_ENTITY_MIME);
  if (!text) return undefined;
  return softEntityRef(owner, JSON.parse(text));
}

// No background polling or time integration. The timeline queues steps only
// during playback. A debugger explicitly requests its selected field.
export function volumeJSON(request: object) {
  return JSON.stringify(request, (key, value) => {
    if (typeof value === "number" && !Number.isFinite(value)) throw Error("Volume 参数必须是有限数值 · " + key);
    return value;
  });
}

export function volumeCommand<T>(engine: Pick<import("./projectStorage").RuntimeHandle, "call" | "input" | "output" | "decoder">, request: object): T {
  engine.input(volumeJSON(request));
  engine.call("editor_volume");
  return JSON.parse(engine.decoder.decode(engine.output())) as T;
}
