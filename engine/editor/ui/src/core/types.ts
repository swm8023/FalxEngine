export type ResourceKind =
  | "Scene"
  | "Mesh"
  | "Material"
  | "Texture"
  | "Ibl"
  | "AnimationClip"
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

export interface MeshRendererData {
  mesh: string;
  materials: Array<string | null>;
  cast_shadow: boolean;
  receive_shadow: boolean;
  reflection_plane?: [number, number, number, number];
  lightmap?: {
    texture: string;
    uv_transform: [number, number, number, number];
    scale: number;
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
export interface FieldHint {
  field: string;
  label: string;
  min?: number | null;
  max?: number | null;
  color: boolean;
  choices: string[];
}
export interface ComponentType {
  key: string;
  version: number;
  addable: boolean;
  fields: [string, string][];
  hints?: FieldHint[];
}
export interface BehaviorProperty {
  name: string;
  kind: string;
  default?: unknown;
}

export interface SceneData {
  uid: string;
  name: string;
  diagnostic?: string | null;
  entities: SceneEntity[];
}

export type PlayStatus = "editing" | "playing" | "paused" | "faulted";

export interface PlayStateSnapshot {
  active: boolean;
  status: PlayStatus;
  fault: string | null;
  activeScene: string | null;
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
  | { type: "pointer_down"; button: "left" | "right" | "middle"; x: number; y: number }
  | { type: "pointer_up"; button: "left" | "right" | "middle"; x: number; y: number }
  | { type: "pointer_leave" }
  | { type: "touch_start" | "touch_move" | "touch_end"; id: number; x: number; y: number }
  | { type: "touch_cancel"; id: number }
  | { type: "wheel"; dx: number; dy: number }
  | { type: "focus_lost" };

// Used only before engine initialization and by the UI mock. Live defaults
// (including all per-effect resets) come from Rust alongside the settings.
export const EMPTY_POST_PROCESS = {
  taa: false, history_weight: 0.9,
  ao: false, ao_strength: 0.65, ao_radius: 0.5, ao_full_res: false,
  ssr: false, ssr_strength: 1, ssr_distance: 5,
  fog: false, fog_density: 0.01, fog_color: [0.27, 0.30, 0.35], fog_anisotropy: 0.4,
  fog_sun: 1, fog_distance: 40, dust_intensity: 0, exterior_density: 0, exterior_color: [0.75, 1, 1.35],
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

export interface PbrMap {
  texture?: string | null;
  uv: number;
  offset: number[];
  scale: number[];
  rotation: number;
  wrap: number[];
  mag_filter: number;
  min_filter: number;
}

export interface PbrFeatures {
  unlit: boolean;
  emissive_strength: number;
  coat_normal_scale: number;
  specular: number;
  specular_color: number[];
  ior: number;
  transmission: number;
  thickness: number;
  attenuation_distance?: number | null;
  attenuation_color: number[];
  dispersion: number;
  sheen_color: number[];
  sheen_roughness: number;
  iridescence: number;
  iridescence_ior: number;
  thickness_min_nm: number;
  thickness_max_nm: number;
  anisotropy: number;
  anisotropy_rotation: number;
  retroreflection: number;
  maps: Record<string, PbrMap>;
}

export interface MaterialData {
  pbr?: PbrFeatures;
  uid: string;
  shader: string;
  base_color: [number, number, number, number];
  emissive_factor: [number, number, number];
  metallic: number;
  roughness: number;
  normal_scale: number;
  occlusion_strength: number;
  uv_transform: [number, number, number, number];
  sheen: number;
  translucency: number;
  clearcoat: number;
  coat_roughness: number;
  transmission?: { amount: number; ior: number; thickness: number; attenuation_distance: number; lens_radius?: number; dispersion?: number };
  detail?: { texture: string; tiling: number; albedo: number; normal: number; roughness: number };
  emissive_animation?: { columns: number; rows: number; fps: number };
  alpha_mode: "opaque" | "mask" | "blend" | "additive";
  alpha_cutoff: number;
  double_sided: boolean;
  base_color_texture: string | null;
  normal_texture: string | null;
  metallic_roughness_texture: string | null;
  occlusion_texture: string | null;
  emissive_texture: string | null;
}

export interface TextureMetaPlatform {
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

export type EditorTabKind = "scene" | "texture" | "model" | "material" | "ui";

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
  ShaderLibrary: { color: "#fb923c", label: "Shader" },
  UiLayout: { color: "#2dd4bf", label: "UI" },
  Behavior: { color: "#facc15", label: "Behavior" },
  Font: { color: "#e879f9", label: "Font" },
};
