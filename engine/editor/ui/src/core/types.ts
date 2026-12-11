export type ResourceKind =
  | "Scene"
  | "Mesh"
  | "Material"
  | "Texture"
  | "Ibl"
  | "AnimationClip"
  | "ShaderLibrary"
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
}

export interface LightData {
  kind: "Directional" | "Point" | "Spot";
  color: [number, number, number];
  intensity: number;
  range: number;
  inner_cone: number;
  outer_cone: number;
  cast_shadow: boolean;
  shadow_bias: number;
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

export interface EnvironmentData {
  ibl: string | null;
  skybox_intensity: number;
  ibl_intensity: number;
  ambient_color: [number, number, number];
  ambient_intensity: number;
}

export interface AnimatorData {
  clip: string;
  speed: number;
  playing: boolean;
  looping: boolean;
}

export interface SceneEntity {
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

export interface SceneData {
  uid: string;
  name: string;
  entities: SceneEntity[];
}

export interface EditorStateSnapshot {
  name: string;
  dirty: boolean;
  undo: boolean;
  redo: boolean;
  activeScene: string;
  entryScene: string;
  scene: SceneData | null;
  assets: AssetRecord[];
  pendingWrites: string[];
  pendingDeletes: string[];
}

export interface MaterialData {
  uid: string;
  shader: string;
  base_color: [number, number, number, number];
  emissive_factor: [number, number, number];
  metallic: number;
  roughness: number;
  normal_scale: number;
  occlusion_strength: number;
  alpha_mode: string;
  alpha_cutoff: number;
  double_sided: boolean;
  base_color_texture: string | null;
  normal_texture: string | null;
  metallic_roughness_texture: string | null;
  occlusion_texture: string | null;
  emissive_texture: string | null;
}

export interface TextureMetaPlatform {
  format: string;
  max_size: number | null;
}

export interface TextureMetaData {
  color_space: "srgb" | "linear" | string;
  generate_mips: boolean;
  max_size: number;
  sampler: unknown;
  platforms: {
    pc?: TextureMetaPlatform;
    android?: TextureMetaPlatform;
    web?: TextureMetaPlatform;
    [key: string]: TextureMetaPlatform | undefined;
  };
}

export interface TextureInspection {
  uid: string;
  package_path: string;
  source_file: string;
  width: number;
  height: number;
  mip_count: number;
  cooked_format: string;
  compressed_bytes: number;
  meta: TextureMetaData;
  preview_mip: number;
  preview_width: number;
  preview_height: number;
  preview_rgba: number[];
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

export type EditorTabKind = "scene" | "texture" | "model" | "material";

export interface EditorTab {
  id: string;
  kind: EditorTabKind;
  label: string;
  uid: string;
  packagePath?: string;
}

export type ExportPlatform = "web" | "dx12" | "vulkan" | "android";

export type ThumbnailIndexMap = Record<string, { hash: string; path: string }>;

export const KIND_STYLE: Record<string, { color: string; label: string }> = {
  Scene: { color: "#60a5fa", label: "Scene" },
  Mesh: { color: "#38bdf8", label: "Mesh" },
  Material: { color: "#a78bfa", label: "Material" },
  Texture: { color: "#34d399", label: "Texture" },
  Ibl: { color: "#fbbf24", label: "HDRI" },
  AnimationClip: { color: "#f472b6", label: "Anim" },
  ShaderLibrary: { color: "#fb923c", label: "Shader" },
};
