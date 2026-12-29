export type ResourceKind =
  | "Scene"
  | "Mesh"
  | "Material"
  | "Texture"
  | "Ibl"
  | "AnimationClip"
  | "AnimationGraph"
  | "ShaderLibrary"
  | "UiLayout"
  | "Behavior"
  | "Font"
  | string;

export interface AssetRecord {
  uid: string;
  packagePath: string;
  kind: ResourceKind;
  sourceFile: string;
  hasMeta: boolean;
  subName: string | null;
  builtin: boolean;
  contentHash: string;
}

export interface MaterialOverride {
  slot: string;
  lod?: number;
  material: string;
}
export interface MeshSlot { id: string; display_name: string; default_material: string | null }
export interface ModelDocument {
  model: MeshProjection["model"];
  hash: string;
}
export interface MeshProjection {
  model: {
    uid: string;
    aabb_min: number[];
    aabb_max: number[];
    slots: MeshSlot[];
    levels: { geometry: string; ranges: string[]; exceptions?: MeshSlot[] }[];
    lod: { metric: string; thresholds: number[]; lod_range: number | null; entry_lod: number; hysteresis_ratio: number; preload_margin_ratio: number };
  };
  component: MeshRendererData;
  tiers: {
    lod: number; geometry: string; threshold: number | null;
    ranges: { slot: string; material: string | null; source: string }[];
  }[];
  target_lod: number | null;
  active_lod: number | null;
  prefetch_lod: number | null;
  range: number | null;
  multiplier: number | null;
  bound_geometry: string | null;
  bound_materials: (string | null)[] | null;
  visible: boolean;
}
export interface MeshRendererData {
  mesh: string;
  material_overrides?: MaterialOverride[];
  cast_shadow: boolean;
  receive_shadow: boolean;
  render_layer_mask?: number;
  reflection_plane?: [number, number, number, number];
  lightmap?: {
    texture: string;
    uv_transform: [number, number, number, number];
    scale: number;
    dual_state?: boolean;
    baked_model?: number[];
  };
}

export interface LightData {
  kind: "directional" | "point" | "spot" | "rect";
  color: [number, number, number];
  intensity: number;
  range: number;
  inner_cone: number;
  outer_cone: number;
  cast_shadow: boolean;
  shadow_bias: number;
  source_radius: number;
  rect_size: [number, number];
  baked_diffuse: number;
  flicker: number;
}

export interface CameraData {
  eye: [number, number, number];
  look_at: [number, number, number];
  fov_y: number;
  near: number;
  far: number;
  is_main: boolean;
  exposure: number;
}

export type ViewPose = Pick<CameraData, "eye" | "look_at" | "fov_y" | "near" | "far"> & {
  lens?: number;
  focus?: number;
  f?: number;
};

export interface EnvironmentData {
  ibl: string | null;
  skybox_intensity: number;
  ibl_intensity: number;
  ambient_color: [number, number, number];
  ambient_intensity: number;
  probe?: {
    position: [number, number, number];
    min: [number, number, number];
    max: [number, number, number];
  };
}

export interface AnimatorData {
  clip: string;
  speed: number;
  playing: boolean;
  looping: boolean;
}

export interface SceneEntity {
  order?: number;
  components?: Record<string, ComponentValue>;
  bindingErrors?: Record<number, string>;
  id: number;
  parent: number | null;
  name: string;
  position: [number, number, number];
  rotation: [number, number, number];
  scale: [number, number, number];
  visible: boolean;
  mesh_renderer: MeshRendererData | null;
  light: LightData | null;
  camera: CameraData | null;
  environment: EnvironmentData | null;
  animator: AnimatorData | null;
}

export type ComponentValue = Record<string, unknown>;
export interface ComponentMeta {
  label?: string;
  category?: string;
  icon?: string;
  description?: string;
  order?: number;
}
export interface PropertyUiMeta {
  label?: string | null;
  group?: string | null;
  group_order?: number | null;
  order?: number | null;
  tooltip?: string | null;
  widget?: string | null;
  min?: number | null;
  max?: number | null;
  step?: number | null;
  speed?: number | null;
  logarithmic?: boolean;
  unit?: string | null;
  color?: boolean;
  hdr?: boolean;
  choices?: string[];
  flags?: string[];
  read_only?: boolean;
  hidden?: boolean;
  visible_if?: string | null;
  nullable?: boolean;
  custom_props?: Record<string, unknown> | null;
}
export interface FieldHint extends PropertyUiMeta {
  field: string;
  label: string;
  color: boolean;
  choices: string[];
}
export interface ComponentType {
  key: string;
  version: number;
  addable: boolean;
  meta?: ComponentMeta;
  fields: [string, string][];
  hints?: FieldHint[];
}
export interface BehaviorProperty {
  name: string;
  kind: string;
  default?: unknown;
  ui?: PropertyUiMeta | null;
}
export interface EditModeOptions {
  commit?: boolean;
  cancelPreview?: boolean;
}

export interface SceneData {
  models?: Record<string, MeshProjection["model"]>;
  uid: string;
  name: string;
  diagnostic?: string | null;
  entities: SceneEntity[];
}

export type PlayStatus = "editing" | "starting" | "playing" | "paused" | "faulted";

export interface PlayStateSnapshot {
  active: boolean;
  status: PlayStatus;
  fault: string | null;
  activeScene: string | null;
  pendingScene?: string | null;
  uiCapturedPointer: boolean;
  uiCapturedKeyboard: boolean;
  stopRequested: boolean;
  newLogs: string[];
  newErrors: string[];
}

export type EditorInputEvent =
  | { type: "key_down"; key: string }
  | { type: "key_up"; key: string }
  | { type: "text_input"; text: string }
  | { type: "pointer_move"; x: number; y: number }
  | { type: "pointer_delta"; dx: number; dy: number }
  | { type: "pointer_down"; button: "left" | "right" | "middle"; x: number; y: number }
  | { type: "pointer_up"; button: "left" | "right" | "middle"; x: number; y: number }
  | { type: "pointer_leave" }
  | { type: "touch_start" | "touch_move" | "touch_end"; id: number; x: number; y: number }
  | { type: "touch_cancel"; id: number }
  | { type: "wheel"; dx: number; dy: number }
  | { type: "window_focus_changed"; focused: boolean }
  | { type: "safe_area_changed"; top: number; right: number; bottom: number; left: number }
  | { type: "cursor_lock_changed"; locked: boolean }
  | { type: "focus_lost" };

export type PlayWindowCommand =
  | { type: "set_cursor_visible"; visible: boolean }
  | { type: "set_cursor_locked"; locked: boolean }
  | { type: "request_exit" }
  | { type: string; [key: string]: unknown };

// Used only before engine initialization and by the UI mock. Live defaults
// (including all per-effect resets) come from Rust alongside the settings.
export const EMPTY_POST_PROCESS = {
  taa: false, history_weight: 0.9, taa_reactivity: 0,
  ao: false, ao_strength: 0.65, ao_radius: 0.5, ao_full_res: false,
  ssr: false, ssr_strength: 1, ssr_distance: 5,
  fog: false, fog_density: 0.01, fog_color: [0.27, 0.30, 0.35], fog_anisotropy: 0.4,
  fog_sun: 1, fog_local: 0, fog_distance: 40, dust_intensity: 0, exterior_density: 0, exterior_color: [0.75, 1, 1.35],
  filmic: false,
  local_exposure: false, highlight_contrast: 0.8, shadow_contrast: 0.85,
  local_detail: 1, local_radius: 4,
  exposure_mode: "camera" as "camera" | "manual" | "auto",
  exposure_ev: 0, low_percent: 10, high_percent: 90, min_ev: -4, max_ev: 4, speed_up: 3, speed_down: 1,
  bloom: false, bloom_intensity: 0.6, bloom_threshold: 1, bloom_knee: 0.5, bloom_radius: 1,
  dof: false, focal_length: 50, focus_distance: 4, aperture: 2.8, max_blur: 8,
  motion_blur: false, shutter: 0.5, max_trail: 3,
  flare: false, flare_threshold: 1, flare_intensity: 0.25, flare_size: 1, flare_tint: [1, 1, 1],
  vignette: false, vignette_strength: 0.35,
  chromatic: false, chromatic_strength: 0.3, chromatic_start: 0.4,
  white_balance: false, temperature: 6500, tint: 0,
  grading: false, saturation: [1, 1, 1, 1], contrast: [1, 1, 1, 1],
  gamma: [1, 1, 1, 1], gain: [1, 1, 1, 1], offset: [0, 0, 0, 0],
  grain: false, grain_strength: 0.1, grain_size: 1,
  sharpen: false, sharpen_strength: 0.4, sharpen_limit: 0.1,
};
export type PostProcessSettings = typeof EMPTY_POST_PROCESS;

export type LightingPath =
  | "deferred"
  | "deferred_primary"
  | "tiled_forward"
  | "forward";

export const LIGHTING_PATH_OPTIONS: ReadonlyArray<{
  value: LightingPath;
  label: string;
  summary: string;
}> = [
  {
    value: "deferred",
    label: "延迟渲染 (Deferred)",
    summary: "主视图与镜面反射均走 Compact 4x32 GBuffer 延迟着色",
  },
  {
    value: "deferred_primary",
    label: "仅主视图延迟 (DeferredPrimary)",
    summary: "主视图走延迟着色，镜面反射走前向以节省瞬态显存",
  },
  {
    value: "tiled_forward",
    label: "分块前向 (TiledForward)",
    summary: "前向不透明着色 + 16x16 Compute 光源分块裁剪",
  },
  {
    value: "forward",
    label: "前向渲染 (Forward)",
    summary: "兼容前向路径（跳过 Compute 光源分块与 GBuffer）",
  },
];

export interface EditorStateSnapshot {
  name: string;
  dirty: boolean;
  undo: boolean;
  redo: boolean;
  activeScene: string;
  entryScene: string;
  editorStartupScene?: string;
  lightingPath: LightingPath;
  postProcess: PostProcessSettings;
  postProcessDefaults: PostProcessSettings;
  postProcessBypass: boolean;
  scene: SceneData | null;
  componentTypes?: ComponentType[];
  behaviors?: Record<string, { properties?: BehaviorProperty[]; error?: string }>;
  assets: AssetRecord[];
  pendingWrites: string[];
  pendingDeletes: string[];
}

export type DebugViewMode =
  | "lit"
  | "base_color"
  | "normal"
  | "roughness"
  | "metallic"
  | "ao"
  | "emissive"
  | "shading_model"
  | "velocity";

export const DEBUG_VIEW_OPTIONS: ReadonlyArray<{
  value: DebugViewMode;
  label: string;
}> = [
  { value: "lit", label: "Lit · 完整光照" },
  { value: "base_color", label: "BaseColor · 基础反照率" },
  { value: "normal", label: "Normal · 世界法线" },
  { value: "roughness", label: "Roughness · 粗糙度" },
  { value: "metallic", label: "Metallic · 金属度" },
  { value: "ao", label: "AO · 环境光遮蔽" },
  { value: "emissive", label: "Emissive · 自发光" },
  { value: "shading_model", label: "ShadingModel · 着色模型 ID" },
  { value: "velocity", label: "Velocity · 运动向量" },
];

export type VariantValue = boolean | number | string;

export type ParamValue =
  | { type: "f32"; value: number }
  | { type: "i32"; value: number }
  | { type: "u32"; value: number }
  | { type: "bool"; value: boolean }
  | { type: "vec2"; value: [number, number] }
  | { type: "vec3"; value: [number, number, number] }
  | { type: "vec4"; value: [number, number, number, number] }
  | { type: "mat4"; value: number[] };

export type MaterialBlendMode = "opaque" | "mask" | "blend" | "additive" | "premultiply";
export type MaterialCullMode = "none" | "front" | "back";
export type MaterialDepthCompare = "always" | "never" | "less" | "less_equal" | "greater" | "greater_equal";

export interface MaterialRenderState {
  blend: MaterialBlendMode;
  cull: MaterialCullMode;
  depth_write: boolean;
  depth_test: MaterialDepthCompare;
  queue_offset: number;
}

export interface MaterialRenderStateOverrides {
  blend?: MaterialBlendMode | null;
  cull?: MaterialCullMode | null;
  depth_write?: boolean | null;
  depth_test?: MaterialDepthCompare | null;
  queue_offset?: number | null;
}

export interface MaterialSamplerDesc {
  wrap_u: "repeat" | "clamp_to_edge" | "mirror_repeat";
  wrap_v: "repeat" | "clamp_to_edge" | "mirror_repeat";
  wrap_w: "repeat" | "clamp_to_edge" | "mirror_repeat";
  min_filter: "nearest" | "linear";
  mag_filter: "nearest" | "linear";
  mip_filter: "nearest" | "linear";
  anisotropy: number;
}

export interface MaterialTomlV2 {
  schema_version: number;
  uid: string;
  shader?: string | null;
  parent?: string | null;
  lock_static_switches?: boolean;
  render_state?: MaterialRenderStateOverrides;
  params?: Record<string, ParamValue>;
  textures?: Record<string, string | null>;
  samplers?: Record<string, MaterialSamplerDesc>;
  keywords?: Record<string, VariantValue>;
}

export interface ResolvedMaterialV2 {
  shader_uid: string;
  parent_uid?: string | null;
  lock_static_switches: boolean;
  render_state: MaterialRenderState;
  keywords: Record<string, VariantValue>;
  params: Record<string, ParamValue>;
  textures: Record<string, string | null>;
  samplers: Record<string, MaterialSamplerDesc>;
}

export interface MaterialChainNode {
  uid: string;
  package_path: string;
  source_file: string;
  lock_static_switches: boolean;
}

export interface TextureSlotDiagnostic {
  uid: string;
  package_path: string;
  source_file: string;
  texture_type: TextureType;
  is_srgb_meta: boolean;
  effective_format: string;
}

export interface MaterialInspectionV2 {
  uid: string;
  package_path: string;
  source_file: string;
  authoring: MaterialTomlV2;
  resolved: ResolvedMaterialV2;
  parent_resolved: ResolvedMaterialV2 | null;
  inheritance_chain: MaterialChainNode[];
  effective_lock_static_switches: boolean;
  overridden_params: string[];
  overridden_textures: string[];
  overridden_samplers: string[];
  overridden_keywords: string[];
  overridden_render_state: MaterialRenderStateOverrides;
  texture_diagnostics: Record<string, TextureSlotDiagnostic>;
}

export interface MixVecChannel {
  label: string;
  min?: number | null;
  max?: number | null;
}

export type UiWidgetKind =
  | "default"
  | "channel_mask"
  | { slider: { min: number; max: number } }
  | { color: { hdr: boolean } }
  | { enum: { labels: string[] } }
  | { mix_vec: { channels: MixVecChannel[] } };

export interface UiGroupMeta {
  name: string;
  order: number;
}

export interface UiParamSchema {
  name: string;
  display_name: string;
  group: string;
  order: number;
  tooltip: string;
  hidden: boolean;
  visible_if?: string | null;
  widget: UiWidgetKind;
  ui_meta?: PropertyUiMeta | null;
}

export interface UiTextureSchema {
  name: string;
  display_name: string;
  group: string;
  order: number;
  tooltip: string;
  channel_hints: [string | null, string | null, string | null, string | null];
  bind_keyword?: string | null;
  hidden: boolean;
  visible_if?: string | null;
}

export interface UiKeywordOption {
  value: VariantValue;
  name: string;
  label: string;
}

export interface UiKeywordSchema {
  name: string;
  display_name: string;
  group: string;
  order: number;
  tooltip: string;
  locked_for_children: boolean;
  default_value: VariantValue;
  allowed_values: VariantValue[];
  options?: UiKeywordOption[];
  hidden?: boolean;
  visible_if?: string | null;
  surface_option?: boolean;
}

export type ShaderDomain = "surface" | "system" | "post_process" | "ui" | "skybox" | "compute";

export interface ShaderUiSchema {
  shader_uid: string;
  display_name: string;
  domain?: ShaderDomain;
  hidden?: boolean;
  category?: string;
  shading_model: string;
  lock_static_switches: boolean;
  default_render_state: MaterialRenderState;
  groups: UiGroupMeta[];
  params: UiParamSchema[];
  textures: UiTextureSchema[];
  keywords: UiKeywordSchema[];
}

export interface MaterialParamLayout {
  name: string;
  ty: "f32" | "i32" | "u32" | "bool" | "vec2" | "vec3" | "vec4" | "mat4";
  offset: number;
  size: number;
  default_bytes?: number[];
  default_value?: ParamValue;
}

export interface MaterialTextureLayout {
  name: string;
  binding: number;
  dim: "d2" | "cube" | "d2_array" | "d3";
  srgb?: boolean;
  expected_srgb?: boolean;
  fallback?: "white" | "black" | "flat_normal" | "orm" | "error_magenta";
  default_fallback?: "white" | "black" | "flat_normal" | "orm" | "error_magenta";
  sampler?: string;
  sampler_ref?: string | Record<string, string>;
}

export interface MaterialSamplerLayout {
  name: string;
  binding: number;
  default_desc: MaterialSamplerDesc;
}

export interface MaterialLayout {
  layout_hash: string | number[];
  stride_bytes: number;
  params: MaterialParamLayout[];
  textures: MaterialTextureLayout[];
  samplers: MaterialSamplerLayout[];
}

export interface ShaderCapabilities {
  shading_model: string;
  supports_deferred: boolean;
  has_wpo: boolean;
  has_alpha_clip: boolean;
  has_pdo: boolean;
  needs_prev_frame: boolean;
  is_transparent: boolean;
  can_fallback_default_shadow_depth: boolean;
  can_fallback_default_velocity: boolean;
  active_params: number[];
  active_textures: number[];
}

export interface ShaderVariantSummary {
  pass: string;
  role: string;
  variant_key_hash: string;
  values: Record<string, VariantValue>;
  capabilities: ShaderCapabilities;
  default_render_state: MaterialRenderState;
}

export interface ShaderEntrySchema {
  uid: string;
  path: string;
  name: string;
  domain?: ShaderDomain;
  hidden?: boolean;
  category?: string;
  shading_model: string;
  lock_static_switches: boolean;
  default_render_state: MaterialRenderState;
  layout: MaterialLayout;
  inferred_pass_keywords: Record<string, string[]>;
  default_keywords: Record<string, VariantValue>;
  extra_passes: Array<{ name: string; role: string; render_state: MaterialRenderState }>;
  ui_schema?: ShaderUiSchema | null;
  variants: ShaderVariantSummary[];
}

export interface ShaderLibrarySchemaSnapshot {
  blob_count: number;
  shaders: ShaderEntrySchema[];
}

export interface ShaderCompileDiagnostic {
  file: string;
  line: number;
  column: number;
  message: string;
}

export interface ShaderCompileError {
  uid: string;
  path: string;
  fallback: string;
  diagnostic: ShaderCompileDiagnostic;
  timestamp: number;
}

export interface ShaderAuditPassSummary {
  pass: string;
  role: string;
  inferred_keywords: string[];
  variant_count: number;
  fallback_default_variants: number;
  custom_wpo_or_clip_variants: number;
}

export interface ShaderInspectionPayload extends ShaderEntrySchema {
  ok: true;
  audit: {
    material_stride_bytes: number;
    texture_count: number;
    sampler_count: number;
    total_variants: number;
    raw_stages: number;
    unique_blobs: number;
    dedup_ratio: number;
    passes: ShaderAuditPassSummary[];
  };
}

export interface TextureMetaPlatform {
  auto_size?: boolean;
  format?: string;
  max_size?: number;
}

export type TextureType = "color" | "normal" | "masks" | "grayscale" | "height" | "lightmap" | "ui" | "custom";
export type TexturePlatform = "pc" | "android" | "web";

export interface TextureMetaData {
  texture_type: TextureType;
  color_space?: "srgb" | "linear";
  generate_mips?: boolean;
  detail_from_height?: boolean;
  max_size?: number;
  sampler?: unknown;
  platforms?: Record<string, TextureMetaPlatform>;
}

export interface TextureInspection {
  uid: string;
  package_path: string;
  source_file: string;
  width: number;
  height: number;
  mip_count: number;
  cooked_format: string;
  effective_format: string;
  is_override: boolean;
  platform_defaults: Record<string, string>;
  compressed_bytes: number;
  meta: TextureMetaData;
  preview_mip: number;
  preview_width: number;
  preview_height: number;
  preview_rgba: Uint8Array;
}

export interface StreamProgress {
  shader_uids?: string[];
  shader_base_ready?: boolean;
  queued: number;
  loading: number;
  loaded: number;
  failed: number;
  settled: boolean;
}

export interface ModelSubAssetInfo {
  sub_name: string;
  package_path: string;
  uid: string;
  kind: ResourceKind;
  source_index: number;
  extracted_to: string | null;
}

export interface ModelSlotInfo {
  slot_id?: string;
  slot_key: string;
  mesh_name: string;
  submesh_name: string;
  current_material: string | null;
}

export interface ModelInspection {
  binding_error?: string | null;
  active_variant?: number | null;
  info?: {
    variants?: string[];
    skins: Array<{
      name: string;
      joints: string[];
      meshes: string[];
      inverse_bind_matrices: boolean;
      weighted_primitives: number;
    }>;
    animations: Array<{ name: string; duration: number; tracks: number; keyframes: number }>;
    texture_types: TextureType[];
  };
  uid: string;
  package_path: string;
  source_file: string;
  vertex_count: number;
  triangle_count: number;
  aabb_min: [number, number, number];
  aabb_max: [number, number, number];
  sub_assets: ModelSubAssetInfo[];
  material_slots: ModelSlotInfo[];
  animations: Array<[string, string, number]>;
}

export type EditorTabKind = "scene" | "texture" | "model" | "material" | "ui" | "animation";

export interface EditorTab {
  id: string;
  kind: EditorTabKind;
  label: string;
  uid: string;
  packagePath?: string;
}

export type ExportPlatform = "web" | "dx12" | "vulkan" | "android";

export const KIND_STYLE: Record<string, { color: string; label: string }> = {
  Scene: { color: "#60a5fa", label: "Scene" },
  Mesh: { color: "#38bdf8", label: "Mesh" },
  Material: { color: "#a78bfa", label: "Material" },
  Texture: { color: "#34d399", label: "Texture" },
  Ibl: { color: "#fbbf24", label: "HDRI" },
  AnimationClip: { color: "#f472b6", label: "Anim" },
  AnimationGraph: { color: "#5eead4", label: "动画图" },
  ShaderLibrary: { color: "#fb923c", label: "Shader" },
  UiLayout: { color: "#2dd4bf", label: "UI" },
  Behavior: { color: "#facc15", label: "Behavior" },
  Font: { color: "#e879f9", label: "Font" },
};
