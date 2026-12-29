import { assignSlot } from "@/panels/inspector/meshSlots";
import { readCompression, textureSettings, textureSettingsPath } from "./textureSettings";
import type { EngineBridge, ExportBuildOptions, SingleShaderCompileResult } from "./engineBridge";
import {
  MockProfilerGenerator,
  type HudFrameStats,
} from "@/panels/profiler/profilerBinary";
import { EMPTY_STREAM_PROGRESS } from "./projectStorage";
import {
  RgCaptureMode,
  createMockRenderGraphBinary,
  decodeRenderGraphBinary,
  type RgSnapshot,
} from "./renderGraphBinary";
import type {
  AssetRecord,
  CameraData,
  DebugViewMode,
  EditorInputEvent,
  EditorStateSnapshot,
  ExportPlatform,
  LightingPath,
  MaterialInspectionV2,
  MaterialTomlV2,
  ModelInspection,
  ParamValue,
  PlayStateSnapshot,
  PlayStatus,
  ResolvedMaterialV2,
  SceneEntity,
  ShaderInspectionPayload,
  ShaderLibrarySchemaSnapshot,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
  TextureMetaData,
} from "./types";
import { useConsoleStore } from "./consoleStore";
import { EMPTY_POST_PROCESS, type PostProcessSettings } from "./types";

type MockHistory = {
  entities: SceneEntity[];
  lightingPath: LightingPath;
  postProcess: PostProcessSettings;
};

function shortHash(seed: string): string {
  let h = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(8, "0") + ((h ^ 0x9e3779b9) >>> 0).toString(16).padStart(8, "0");
}

function makeProceduralRgba(style: string, size: number): Uint8Array {
  const out = new Uint8Array(size * size * 4);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const u = x / size;
      const v = y / size;
      const bx = Math.floor(u * 4);
      const by = Math.floor(v * 8);
      const ox = (u * 4 + (by % 2) * 0.5) % 1;
      const oy = (v * 8) % 1;
      const mortar = ox < 0.07 || oy < 0.09;
      let r = 128, g = 128, b = 128;
      if (style === "stone_normal") {
        r = mortar ? 96 : Math.round(128 + (ox - 0.5) * 44);
        g = mortar ? 152 : Math.round(128 + (oy - 0.5) * 44);
        b = 240;
      } else if (style === "stone_mr") {
        r = 24; g = mortar ? 232 : 165; b = 32;
      } else if (style === "emissive") {
        const d = Math.hypot(u - 0.5, v - 0.5);
        const glow = Math.min(1, Math.exp(-Math.pow((d - 0.28) * 14, 2)) + Math.exp(-d * d * 16));
        r = Math.round(16 + glow * 70);
        g = Math.round(24 + glow * 190);
        b = Math.round(36 + glow * 255);
      } else {
        const base = mortar ? 62 : 124 + ((bx * 17 + by * 31) % 24);
        r = base; g = Math.round(base * 0.97); b = Math.round(base * 0.92);
      }
      const idx = (y * size + x) * 4;
      out[idx] = r; out[idx + 1] = g; out[idx + 2] = b; out[idx + 3] = 255;
    }
  }
  return out;
}

/**
 * Interactive preview without loading Wasm (`?mock=1`).
 */
export class MockEngineBridge implements EngineBridge {
  readonly mode = "mock" as const;
  readonly backendLabel = "Mock Preview";
  storageLabel = "Mock · small-scene";
  readonly isReadOnly = false;
  readonly streamProgress: StreamProgress = EMPTY_STREAM_PROGRESS;

  private canvas: HTMLCanvasElement | null = null;
  private raf = 0;
  private camYaw = 0.62;
  private camPitch = 0.36;
  private camDist = 7.4;
  private previewKind: "scene" | "model" | "material" | "ui" = "scene";
  private previewUid = "";
  private previewShape: "sphere" | "cube" = "sphere";

  private projectName = "SmallSceneDemo";
  private dirty = false;
  private nextId = 10;
  private activeSceneUid = "00000000-0000-4000-8000-000000000001";
  private mockPlayStatus: PlayStatus = "editing";
  private lightingPath: LightingPath = "deferred";
  private postProcess = EMPTY_POST_PROCESS;
  private postProcessBypass = false;
  private undoStack: MockHistory[] = [];
  private redoStack: MockHistory[] = [];

  private entities: SceneEntity[] = [
    {
      id: 1, parent: null, name: "Sun Light", visible: true,
      position: [0, 6, 0], rotation: [-0.85, 0.55, 0], scale: [1, 1, 1],
      mesh_renderer: null, camera: null, environment: null, animator: null,
      light: { kind: "directional", color: [1, 0.96, 0.9], intensity: 3.4, range: 30, inner_cone: 0.4, outer_cone: 0.6, cast_shadow: true, source_radius: 0, rect_size: [1, 1], baked_diffuse: 0, flicker: 0, shadow_bias: 0.0025 },
    },
    {
      id: 2, parent: null, name: "Environment", visible: true,
      position: [0, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1],
      mesh_renderer: null, light: null, camera: null, animator: null,
      environment: { ibl: "00000000-0000-4000-8000-000000000011", skybox_intensity: 1.0, ibl_intensity: 1.1, ambient_color: [0.18, 0.22, 0.28], ambient_intensity: 0.35 },
    },
    {
      id: 3, parent: null, name: "MainCamera", visible: true,
      position: [4.2, 3.1, 6.4], rotation: [0, 0, 0], scale: [1, 1, 1],
      mesh_renderer: null, light: null, environment: null, animator: null,
      camera: { eye: [4.2, 3.1, 6.4], look_at: [0, 0.5, 0], fov_y: Math.PI / 4, near: 0.1, far: 200, is_main: true, exposure: 1.0 },
    },
    {
      id: 4, parent: null, name: "PavilionRoot", visible: true,
      position: [0, 0, 0], rotation: [0, 0.3, 0], scale: [1, 1, 1],
      mesh_renderer: null, light: null, camera: null, environment: null, animator: null,
    },
    {
      id: 5, parent: 4, name: "Pavilion_Body", visible: true,
      position: [0, 0.8, 0], rotation: [0, 0, 0], scale: [1.3, 1.3, 1.3],
      light: null, camera: null, environment: null, animator: null,
      mesh_renderer: { mesh: "00000000-0000-4000-8000-000000000002", material_overrides: [{ slot: "main", material: "00000000-0000-4000-8000-000000000003" }], cast_shadow: true, receive_shadow: true },
    },
    {
      id: 6, parent: 4, name: "Gold_Finial", visible: true,
      position: [0, 2.2, 0], rotation: [0, 0, 0], scale: [0.55, 0.55, 0.55],
      light: null, camera: null, environment: null, animator: null,
      mesh_renderer: { mesh: "builtin-sphere", material_overrides: [{ slot: "main", material: "00000000-0000-4000-8000-000000000004" }], cast_shadow: true, receive_shadow: true },
    },
    {
      id: 7, parent: null, name: "Ground", visible: true,
      position: [0, 0, 0], rotation: [0, 0, 0], scale: [12, 1, 12],
      light: null, camera: null, environment: null, animator: null,
      mesh_renderer: { mesh: "builtin-plane", material_overrides: [{ slot: "main", material: "00000000-0000-4000-8000-000000000005" }], cast_shadow: false, receive_shadow: true },
    },
  ];

  private assets: AssetRecord[] = [
    { uid: "00000000-0000-4000-8000-000000000001", packagePath: "/assets/scenes/main", kind: "Scene", sourceFile: "assets/scenes/main.scene.toml", hasMeta: false, subName: null, builtin: false, contentHash: shortHash("scene-main") },
    { uid: "00000000-0000-4000-8000-000000000002", packagePath: "/assets/models/pavilion", kind: "Mesh", sourceFile: "assets/models/pavilion.glb", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("mesh-pavilion") },
    { uid: "00000000-0000-4000-8000-000000000003", packagePath: "/assets/materials/carved_stone", kind: "Material", sourceFile: "assets/materials/carved_stone.material.toml", hasMeta: false, subName: null, builtin: false, contentHash: shortHash("mat-stone") },
    { uid: "00000000-0000-4000-8000-000000000004", packagePath: "/assets/materials/polished_gold", kind: "Material", sourceFile: "assets/materials/polished_gold.material.toml", hasMeta: false, subName: null, builtin: false, contentHash: shortHash("mat-gold") },
    { uid: "00000000-0000-4000-8000-000000000005", packagePath: "/assets/materials/floor_slate", kind: "Material", sourceFile: "assets/materials/floor_slate.material.toml", hasMeta: false, subName: null, builtin: false, contentHash: shortHash("mat-slate") },
    { uid: "00000000-0000-4000-8000-000000000006", packagePath: "/assets/materials/emissive_beacon", kind: "Material", sourceFile: "assets/materials/emissive_beacon.material.toml", hasMeta: false, subName: null, builtin: false, contentHash: shortHash("mat-beacon") },
    { uid: "00000000-0000-4000-8000-000000000007", packagePath: "/assets/textures/stone_albedo", kind: "Texture", sourceFile: "assets/textures/stone_albedo.png", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("tex-albedo") },
    { uid: "00000000-0000-4000-8000-000000000008", packagePath: "/assets/textures/stone_normal", kind: "Texture", sourceFile: "assets/textures/stone_normal.png", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("tex-normal") },
    { uid: "00000000-0000-4000-8000-000000000009", packagePath: "/assets/textures/stone_mr", kind: "Texture", sourceFile: "assets/textures/stone_mr.png", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("tex-mr") },
    { uid: "00000000-0000-4000-8000-000000000010", packagePath: "/assets/textures/accent_emissive", kind: "Texture", sourceFile: "assets/textures/accent_emissive.png", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("tex-emissive") },
    { uid: "00000000-0000-4000-8000-000000000011", packagePath: "/assets/env/studio", kind: "Ibl", sourceFile: "assets/env/studio.hdr", hasMeta: true, subName: null, builtin: false, contentHash: shortHash("ibl-studio") },
    { uid: "00000000-0000-4000-8000-000000000012", packagePath: "/assets/models/pavilion.turntable", kind: "AnimationClip", sourceFile: "assets/models/pavilion.glb", hasMeta: false, subName: "turntable", builtin: false, contentHash: shortHash("anim-turn") },
  ];

  private debugViewMode: DebugViewMode = "lit";
  private mockShaderSchemas: ShaderLibrarySchemaSnapshot = {
    blob_count: 8,
    shaders: [
      {
        uid: "builtin-standard-lit",
        name: "StandardLit",
        path: "engine/surface/lit.shader.toml",
        domain: "surface",
        hidden: false,
        category: "Built-in",
        shading_model: "default_lit",
        lock_static_switches: false,
        default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
        layout: {
          layout_hash: "mock-standard-lit-v2",
          stride_bytes: 64,
          params: [
            { name: "base_color", ty: "vec4", offset: 0, size: 16, default_value: { type: "vec4", value: [1, 1, 1, 1] } },
            { name: "emissive_factor", ty: "vec3", offset: 16, size: 12, default_value: { type: "vec3", value: [0, 0, 0] } },
            { name: "metallic", ty: "f32", offset: 28, size: 4, default_value: { type: "f32", value: 0 } },
            { name: "roughness", ty: "f32", offset: 32, size: 4, default_value: { type: "f32", value: 0.5 } },
            { name: "normal_scale", ty: "f32", offset: 36, size: 4, default_value: { type: "f32", value: 1 } },
            { name: "alpha_cutoff", ty: "f32", offset: 40, size: 4, default_value: { type: "f32", value: 0.5 } },
          ],
          textures: [
            { name: "albedo_map", binding: 1, dim: "d2", srgb: true, fallback: "white", sampler: "linear_repeat" },
            { name: "normal_map", binding: 2, dim: "d2", srgb: false, fallback: "flat_normal", sampler: "linear_repeat" },
            { name: "mr_map", binding: 3, dim: "d2", srgb: false, fallback: "white", sampler: "linear_repeat" },
            { name: "emissive_map", binding: 4, dim: "d2", srgb: true, fallback: "black", sampler: "linear_repeat" },
          ],
          samplers: [],
        },
        inferred_pass_keywords: {
          forward: ["USE_ALBEDO", "USE_NORMAL", "USE_MR", "USE_EMISSIVE"],
          gbuffer: ["USE_ALBEDO", "USE_NORMAL", "USE_MR", "USE_EMISSIVE"],
          shadow: [],
          pre_depth: [],
          velocity: [],
        },
        default_keywords: {
          USE_ALBEDO: false,
          USE_NORMAL: false,
          USE_MR: false,
          USE_EMISSIVE: false,
        },
        extra_passes: [],
        ui_schema: {
          shader_uid: "builtin-standard-lit",
          display_name: "StandardLit",
          shading_model: "default_lit",
          lock_static_switches: false,
          default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
          groups: [
            { name: "基础表面", order: 10 },
            { name: "贴图输入", order: 20 },
          ],
          params: [
            { name: "base_color", display_name: "基础颜色", group: "基础表面", order: 10, tooltip: "物体基础反照率颜色", hidden: false, widget: { color: { hdr: false } } },
            { name: "metallic", display_name: "金属度", group: "基础表面", order: 20, tooltip: "", hidden: false, widget: { slider: { min: 0, max: 1 } } },
            { name: "roughness", display_name: "粗糙度", group: "基础表面", order: 30, tooltip: "", hidden: false, widget: { slider: { min: 0.04, max: 1 } } },
            { name: "normal_scale", display_name: "法线强度", group: "基础表面", order: 40, tooltip: "", hidden: false, widget: { slider: { min: -2, max: 2 } } },
            { name: "emissive_factor", display_name: "自发光", group: "基础表面", order: 50, tooltip: "", hidden: false, widget: { color: { hdr: true } } },
            { name: "alpha_cutoff", display_name: "透明裁剪阈值", group: "基础表面", order: 60, tooltip: "", hidden: false, widget: { slider: { min: 0, max: 1 } } },
          ],
          textures: [
            { name: "albedo_map", display_name: "基础色贴图", group: "贴图输入", order: 10, tooltip: "", channel_hints: ["R", "G", "B", "Alpha"], bind_keyword: "USE_ALBEDO", hidden: false },
            { name: "normal_map", display_name: "法线贴图", group: "贴图输入", order: 20, tooltip: "", channel_hints: ["Nx", "Ny", null, null], bind_keyword: "USE_NORMAL", hidden: false },
            { name: "mr_map", display_name: "金属度/粗糙度", group: "贴图输入", order: 30, tooltip: "", channel_hints: [null, "Roughness", "Metallic", null], bind_keyword: "USE_MR", hidden: false },
            { name: "emissive_map", display_name: "自发光贴图", group: "贴图输入", order: 40, tooltip: "", channel_hints: ["R", "G", "B", null], bind_keyword: "USE_EMISSIVE", hidden: false },
          ],
          keywords: [
            { name: "USE_ALBEDO", display_name: "启用基础色贴图", group: "贴图输入", order: 11, tooltip: "", locked_for_children: false, default_value: false, allowed_values: [false, true] },
            { name: "USE_NORMAL", display_name: "启用法线贴图", group: "贴图输入", order: 21, tooltip: "", locked_for_children: false, default_value: false, allowed_values: [false, true] },
            { name: "USE_MR", display_name: "启用金粗贴图", group: "贴图输入", order: 31, tooltip: "", locked_for_children: false, default_value: false, allowed_values: [false, true] },
            { name: "USE_EMISSIVE", display_name: "启用自发光贴图", group: "贴图输入", order: 41, tooltip: "", locked_for_children: false, default_value: false, allowed_values: [false, true] },
          ],
        },
        variants: [],
      },
    ],
  };

  private materials = new Map<string, MaterialTomlV2>([
    [
      "00000000-0000-4000-8000-000000000003",
      {
        schema_version: 2,
        uid: "00000000-0000-4000-8000-000000000003",
        shader: "builtin-standard-lit",
        params: {
          base_color: { type: "vec4", value: [0.55, 0.58, 0.62, 1] },
          emissive_factor: { type: "vec3", value: [0, 0, 0] },
          metallic: { type: "f32", value: 0.08 },
          roughness: { type: "f32", value: 0.76 },
          normal_scale: { type: "f32", value: 1.0 },
        },
        textures: {
          albedo_map: "00000000-0000-4000-8000-000000000007",
          normal_map: "00000000-0000-4000-8000-000000000008",
          mr_map: "00000000-0000-4000-8000-000000000009",
        },
        keywords: { USE_ALBEDO: true, USE_NORMAL: true, USE_MR: true },
        render_state: { blend: "opaque", cull: "back", depth_write: true },
      },
    ],
    [
      "00000000-0000-4000-8000-000000000004",
      {
        schema_version: 2,
        uid: "00000000-0000-4000-8000-000000000004",
        shader: "builtin-standard-lit",
        params: {
          base_color: { type: "vec4", value: [0.91, 0.72, 0.33, 1] },
          emissive_factor: { type: "vec3", value: [0, 0, 0] },
          metallic: { type: "f32", value: 0.94 },
          roughness: { type: "f32", value: 0.18 },
        },
        textures: {},
        keywords: {},
        render_state: { blend: "opaque", cull: "back", depth_write: true },
      },
    ],
    [
      "00000000-0000-4000-8000-000000000005",
      {
        schema_version: 2,
        uid: "00000000-0000-4000-8000-000000000005",
        shader: "builtin-standard-lit",
        params: {
          base_color: { type: "vec4", value: [0.23, 0.26, 0.31, 1] },
          metallic: { type: "f32", value: 0.04 },
          roughness: { type: "f32", value: 0.82 },
        },
        textures: {},
        keywords: {},
        render_state: { blend: "opaque", cull: "back", depth_write: true },
      },
    ],
    [
      "00000000-0000-4000-8000-000000000006",
      {
        schema_version: 2,
        uid: "00000000-0000-4000-8000-000000000006",
        shader: "builtin-standard-lit",
        params: {
          base_color: { type: "vec4", value: [0.23, 0.51, 0.96, 1] },
          emissive_factor: { type: "vec3", value: [0.22, 0.74, 0.97] },
          metallic: { type: "f32", value: 0.2 },
          roughness: { type: "f32", value: 0.26 },
        },
        textures: { emissive_map: "00000000-0000-4000-8000-000000000010" },
        keywords: { USE_EMISSIVE: true },
        render_state: { blend: "opaque", cull: "back", depth_write: true },
      },
    ],
  ]);

  private texMetas = new Map<string, TextureMetaData>();
  private modelSlotOverride = new Map<string, string | null>();
  private rgCaptureMode: RgCaptureMode = RgCaptureMode.Off;
  private rgFrameCounter = 0;
  private rgLastBinary: Uint8Array | null = null;
  private mockProfiler = new MockProfilerGenerator();
  private mockProfCapturing = false;
  private mockProfPending: Uint8Array[] = [];

  async init(canvas: HTMLCanvasElement, _onStateSync: () => void): Promise<void> {
    this.canvas = canvas;
    canvas.dataset.backend = "MockPreview";
    canvas.dataset.psoWarm = "true";
    canvas.dataset.assetsSettled = "true";
    canvas.dataset.pendingAssets = "0";

    let drag: [number, number] | null = null;
    canvas.onpointerdown = (ev) => {
      drag = [ev.clientX, ev.clientY];
      canvas.setPointerCapture(ev.pointerId);
    };
    canvas.onpointermove = (ev) => {
      if (!drag) return;
      this.camYaw += (ev.clientX - drag[0]) * 0.008;
      this.camPitch = Math.max(-1.2, Math.min(1.2, this.camPitch + (ev.clientY - drag[1]) * 0.008));
      drag = [ev.clientX, ev.clientY];
    };
    canvas.onpointerup = () => { drag = null; };
    canvas.onwheel = (ev) => {
      ev.preventDefault();
      this.camDist = Math.max(2.0, Math.min(24, this.camDist * Math.exp(ev.deltaY * 0.001)));
    };

    const loop = () => {
      this.drawFrame();
      this.raf = requestAnimationFrame(loop);
    };
    this.raf = requestAnimationFrame(loop);
    useConsoleStore.getState().push("Mock 预览模式就绪（不加载 Wasm）", "info");
  }

  dispose(): void {
    cancelAnimationFrame(this.raf);
  }

  private drawFrame(): void {
    const canvas = this.canvas;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width < 2 || rect.height < 2) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.round(rect.width), h = Math.round(rect.height);
    if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
      canvas.width = w * dpr;
      canvas.height = h * dpr;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const bg = ctx.createLinearGradient(0, 0, 0, h);
    bg.addColorStop(0, "#151a24");
    bg.addColorStop(0.55, "#11151d");
    bg.addColorStop(1, "#0b0d12");
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, w, h);

    if (this.previewKind === "material") {
      const m = this.materials.get(this.previewUid);
      const r = Math.min(w, h) * 0.25;
      const bc = m?.params?.base_color;
      const col =
        bc && (bc.type === "vec4" || bc.type === "vec3")
          ? `rgb(${Math.round(bc.value[0] * 255)},${Math.round(bc.value[1] * 255)},${Math.round(bc.value[2] * 255)})`
          : "#7c8798";
      const grad = ctx.createRadialGradient(w * 0.44, h * 0.42, r * 0.1, w * 0.5, h * 0.5, r);
      grad.addColorStop(0, "#ffffff");
      grad.addColorStop(0.35, col);
      grad.addColorStop(1, "#0f1218");
      ctx.fillStyle = grad;
      if (this.previewShape === "cube") {
        ctx.fillRect(w * 0.5 - r * 0.85, h * 0.5 - r * 0.85, r * 1.7, r * 1.7);
      } else {
        ctx.beginPath();
        ctx.arc(w * 0.5, h * 0.5, r, 0, Math.PI * 2);
        ctx.fill();
      }
      return;
    }

    const project = (x: number, y: number, z: number): [number, number, number] | null => {
      const cy = Math.cos(this.camYaw), sy = Math.sin(this.camYaw);
      const cp = Math.cos(this.camPitch), sp = Math.sin(this.camPitch);
      const rx = x * cy - z * sy;
      const rz0 = x * sy + z * cy;
      const ry = y * cp - rz0 * sp;
      const rz = y * sp + rz0 * cp + this.camDist;
      if (rz < 0.2) return null;
      const fov = Math.min(w, h) * 0.9;
      return [w * 0.5 + (rx / rz) * fov, h * 0.52 - (ry / rz) * fov, rz];
    };

    ctx.lineWidth = 1;
    for (let i = -8; i <= 8; i++) {
      const a = project(i, 0, -8), b = project(i, 0, 8);
      const c = project(-8, 0, i), d = project(8, 0, i);
      if (a && b) {
        ctx.strokeStyle = i === 0 ? "rgba(59,130,246,0.45)" : "rgba(255,255,255,0.05)";
        ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
      }
      if (c && d) {
        ctx.strokeStyle = i === 0 ? "rgba(239,68,68,0.45)" : "rgba(255,255,255,0.05)";
        ctx.beginPath(); ctx.moveTo(c[0], c[1]); ctx.lineTo(d[0], d[1]); ctx.stroke();
      }
    }

    for (const e of this.entities) {
      if (!e.visible || !e.mesh_renderer || e.mesh_renderer.mesh === "builtin-plane") continue;
      const p = project(e.position[0], e.position[1], e.position[2]);
      if (!p) continue;
      const rad = Math.max(14, (e.scale[0] * 140) / p[2]);
      ctx.fillStyle = "rgba(59, 130, 246, 0.2)";
      ctx.strokeStyle = "#60a5fa";
      ctx.lineWidth = 1.4;
      ctx.fillRect(p[0] - rad * 0.5, p[1] - rad * 0.5, rad, rad);
      ctx.strokeRect(p[0] - rad * 0.5, p[1] - rad * 0.5, rad, rad);
    }
  }

  private historySnapshot(): MockHistory {
    return structuredClone({
      entities: this.entities,
      lightingPath: this.lightingPath,
      postProcess: this.postProcess,
    });
  }

  private pushUndo(): void {
    this.undoStack.push(this.historySnapshot());
    this.redoStack = [];
    this.dirty = true;
  }

  getState(): EditorStateSnapshot {
    return {
      name: this.projectName,
      dirty: this.dirty,
      undo: this.undoStack.length > 0,
      redo: this.redoStack.length > 0,
      activeScene: this.activeSceneUid,
      entryScene: this.activeSceneUid,
      lightingPath: this.lightingPath,
      postProcess: this.postProcess,
      postProcessDefaults: EMPTY_POST_PROCESS,
      postProcessBypass: this.postProcessBypass,
      scene: {
        uid: this.activeSceneUid,
        name: "Main Scene",
        models: Object.fromEntries(this.entities.flatMap(({ mesh_renderer }) => {
          if (!mesh_renderer) return [];
          const uid = mesh_renderer.mesh;
          return [[uid, {
            uid, aabb_min: [-0.5, -0.5, -0.5], aabb_max: [0.5, 0.5, 0.5],
            slots: [{ id: "main", display_name: "主材质", default_material: null }],
            levels: [{ geometry: uid, ranges: ["main"] }],
            lod: { metric: "distance", thresholds: [], lod_range: null, entry_lod: 0, hysteresis_ratio: 0, preload_margin_ratio: 0 },
          }]];
        })),
        entities: JSON.parse(JSON.stringify(this.entities)),
      },
      assets: this.assets.map((a) => ({ ...a })),
      pendingWrites: [],
      pendingDeletes: [],
    };
  }

  async saveProject(): Promise<void> { this.dirty = false; }
  async rescanProject(): Promise<void> { this.dirty = false; }
  downloadZip(): void { useConsoleStore.getState().push("Mock 模式：模拟下载工程 ZIP", "info"); }
  async exportTarget(target: ExportPlatform, options?: ExportBuildOptions): Promise<void> {
    const suffix = options?.profiler ? ` (含 Profiler, 端口 ${options.profilerPort ?? 9100})` : "";
    useConsoleStore.getState().push(`Mock 模式：导出 ${target.toUpperCase()}${suffix} 完成`, "info");
  }
  async compileProjectShaders(): Promise<boolean> { return false; }
  async compileSingleShader(_uid: string): Promise<SingleShaderCompileResult> {
    return { ok: true, compileMs: 12, variants: 1 };
  }
  getShaderSchemas(): ShaderLibrarySchemaSnapshot {
    return structuredClone(this.mockShaderSchemas);
  }
  async inspectShader(uid: string): Promise<ShaderInspectionPayload> {
    const found = this.mockShaderSchemas.shaders.find((s) => s.uid === uid) ?? this.mockShaderSchemas.shaders[0];
    return {
      ...structuredClone(found),
      ok: true,
      audit: {
        material_stride_bytes: found.layout.stride_bytes,
        texture_count: found.layout.textures.length,
        sampler_count: found.layout.samplers.length,
        total_variants: 4,
        unique_blobs: 8,
        raw_stages: 12,
        dedup_ratio: 0.333,
        passes: [],
      },
    };
  }
  setDebugViewMode(mode: DebugViewMode): void {
    this.debugViewMode = mode;
  }
  getDebugViewMode(): DebugViewMode {
    return this.debugViewMode;
  }

  undo(): void {
    const prev = this.undoStack.pop();
    if (!prev) return;
    this.redoStack.push(this.historySnapshot());
    this.entities = prev.entities;
    this.lightingPath = prev.lightingPath;
    this.postProcess = prev.postProcess;
  }
  redo(): void {
    const next = this.redoStack.pop();
    if (!next) return;
    this.undoStack.push(this.historySnapshot());
    this.entities = next.entities;
    this.lightingPath = next.lightingPath;
    this.postProcess = next.postProcess;
  }
  setLightingPath(path: LightingPath): void {
    if (path === this.lightingPath) return;
    this.pushUndo();
    this.lightingPath = path;
  }
  setPostProcess(value: PostProcessSettings, commit: boolean): void {
    if (!commit || JSON.stringify(value) === JSON.stringify(this.postProcess)) return;
    this.pushUndo();
    this.postProcess = value;
  }
  setPostProcessBypass(bypass: boolean): void { this.postProcessBypass = bypass; }
  postProcessWarning(): string | null { return null; }
  switchScene(sceneUid: string): void { this.activeSceneUid = sceneUid; }

  addEntity(kind: string, parentId: number, assetUid = ""): void {
    this.pushUndo();
    const id = ++this.nextId;
    const entity: SceneEntity = {
      id,
      parent: parentId || null,
      name: `${kind} ${id}`,
      position: [0, 0.5, 0],
      rotation: [0, 0, 0],
      scale: [1, 1, 1],
      visible: true,
      mesh_renderer: null,
      light: null,
      camera: null,
      environment: null,
      animator: null,
    };
    if (kind === "cube" || kind === "sphere" || kind === "plane" || kind === "mesh") {
      entity.mesh_renderer = {
        mesh: assetUid || `builtin-${kind}`,
        material_overrides: kind === "mesh" ? [] : [{ slot: "main", material: "00000000-0000-4000-8000-000000000003" }],
        cast_shadow: kind !== "plane",
        receive_shadow: true,
      };
    } else if (kind === "camera") {
      entity.camera = {
        eye: [...entity.position], look_at: [0, 0.5, -1], fov_y: Math.PI / 4,
        near: 0.1, far: 200, is_main: false, exposure: 1,
      };
    } else if (kind.endsWith("_light")) {
      entity.light = {
        kind: kind === "directional_light" ? "directional" : kind === "spot_light" ? "spot" : "point",
        color: [1, 0.94, 0.85],
        intensity: 4,
        range: 15,
        inner_cone: 0.4,
        outer_cone: 0.6,
        cast_shadow: kind === "directional_light",
        source_radius: 0, rect_size: [1, 1], baked_diffuse: 0, flicker: 0, shadow_bias: 0.002,
      };
    }
    this.entities.push(entity);
  }

  deleteEntity(id: number): void {
    this.pushUndo();
    const drop = new Set<number>([id]);
    let changed = true;
    while (changed) {
      changed = false;
      for (const e of this.entities) {
        if (e.parent !== null && drop.has(e.parent) && !drop.has(e.id)) {
          drop.add(e.id);
          changed = true;
        }
      }
    }
    this.entities = this.entities.filter((e) => !drop.has(e.id));
  }

  duplicateEntity(id: number): number {
    const src = this.entities.find((e) => e.id === id);
    if (!src) throw new Error("entity not found");
    this.pushUndo();
    const order: number[] = [id];
    for (let i = 0; i < order.length; i++) {
      for (const e of this.entities) {
        if (e.parent === order[i] && !order.includes(e.id)) order.push(e.id);
      }
    }
    const idMap = new Map<number, number>();
    for (const oldId of order) idMap.set(oldId, ++this.nextId);
    for (const oldId of order) {
      const clone: SceneEntity = JSON.parse(JSON.stringify(this.entities.find((e) => e.id === oldId)));
      clone.id = idMap.get(oldId)!;
      if (clone.camera) clone.camera.is_main = false;
      if (oldId === id) {
        clone.name = `${clone.name} (Copy)`;
        clone.position[0] += 0.5;
        if (clone.camera) {
          clone.camera.eye[0] += 0.5;
          clone.camera.look_at[0] += 0.5;
        }
      } else if (clone.parent !== null) {
        clone.parent = idMap.get(clone.parent) ?? null;
      }
      this.entities.push(clone);
    }
    return idMap.get(id)!;
  }

  reparentEntity(id: number, parentId: number): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    e.parent = parentId || null;
  }

  renameEntity(id: number, name: string): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e || !name.trim()) return;
    this.pushUndo();
    e.name = name.trim();
  }

  setTransform(id: number, pos: [number, number, number], rotRad: [number, number, number], scale: [number, number, number]): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    if (e.camera) {
      for (let i = 0; i < 3; i++) {
        e.camera.look_at[i] += pos[i] - e.position[i];
        e.camera.eye[i] += pos[i] - e.position[i];
      }
    }
    e.position = pos;
    e.rotation = rotRad;
    e.scale = scale;
  }

  setVisibility(id: number, visible: boolean): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    e.visible = visible;
  }

  setEntityMaterial(id: number, slot: number, matUid: string): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e?.mesh_renderer) return;
    if (slot !== 0) throw new Error("材质槽位不存在");
    this.pushUndo();
    e.mesh_renderer = assignSlot(e.mesh_renderer, "main", undefined, matUid || null);
  }

  setEntityShadows(id: number, cast: boolean, receive: boolean): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e?.mesh_renderer) return;
    this.pushUndo();
    e.mesh_renderer.cast_shadow = cast;
    e.mesh_renderer.receive_shadow = receive;
  }

  setReflectionPlane(id: number, plane: [number, number, number, number] | null): void {
    const mesh = this.entities.find(e => e.id === id)?.mesh_renderer;
    if (!mesh) return;
    this.pushUndo();
    mesh.reflection_plane = plane ?? undefined;
  }

  setEntityLight(id: number, light: unknown): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    e.light = light as SceneEntity["light"];
  }

  setEntityCamera(id: number, camera: CameraData): void {
    const e = this.entities.find(x => x.id === id);
    if (!e?.camera) throw new Error("entity has no camera");
    this.pushUndo();
    e.position = [...camera.eye];
    e.camera = structuredClone(camera);
  }

  setEntityEnvironment(id: number, env: unknown): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    e.environment = env as SceneEntity["environment"];
  }

  setEntityAnimator(id: number, anim: unknown | null): void {
    const e = this.entities.find((x) => x.id === id);
    if (!e) return;
    this.pushUndo();
    e.animator = anim as SceneEntity["animator"];
  }

  async importAsset(folder: string, filename: string, _bytes: Uint8Array): Promise<string> {
    const uid = `mock-${Date.now().toString(16)}`;
    const ext = filename.split(".").at(-1)?.toLowerCase() || "";
    const kind = ext === "glb" || ext === "gltf" ? "Mesh" : ext === "hdr" ? "Ibl" : "Texture";
    const stem = filename.replace(/\.[^.]+$/, "");
    const cleanFolder = folder.replace(/^\/+|\/+$/g, "") || "assets";
    this.assets.push({
      uid,
      packagePath: `/${cleanFolder}/${stem}`,
      kind,
      sourceFile: `${cleanFolder}/${filename}`,
      hasMeta: true,
      subName: null,
      builtin: false,
      contentHash: shortHash(uid),
    });
    this.dirty = true;
    return uid;
  }

  createMaterial(folder: string, name: string): string {
    const uid = `mat-${Date.now().toString(16)}`;
    const clean = folder.replace(/^\/+|\/+$/g, "") || "assets";
    this.assets.push({
      uid,
      packagePath: `/${clean}/${name}`,
      kind: "Material",
      sourceFile: `${clean}/${name}.material.toml`,
      hasMeta: false,
      subName: null,
      builtin: false,
      contentHash: shortHash(uid),
    });
    this.materials.set(uid, {
      schema_version: 2,
      uid,
      shader: "builtin-standard-lit",
      params: {
        base_color: { type: "vec4", value: [0.78, 0.52, 0.34, 1] },
        metallic: { type: "f32", value: 0.75 },
        roughness: { type: "f32", value: 0.3 },
      },
      textures: {},
      keywords: {},
      render_state: { blend: "opaque", cull: "back", depth_write: true },
    });
    this.dirty = true;
    return uid;
  }

  createMaterialInstance(folder: string, name: string, parentUid: string): string {
    const uid = `mat-${Date.now().toString(16)}`;
    const clean = folder.replace(/^\/+|\/+$/g, "") || "assets";
    this.assets.push({
      uid,
      packagePath: `/${clean}/${name}`,
      kind: "Material",
      sourceFile: `${clean}/${name}.material.toml`,
      hasMeta: false,
      subName: null,
      builtin: false,
      contentHash: shortHash(uid),
    });
    this.materials.set(uid, {
      schema_version: 2,
      uid,
      parent: parentUid,
      params: {},
      textures: {},
      keywords: {},
    });
    this.dirty = true;
    return uid;
  }

  createScene(folder: string, name: string): string {
    const uid = `scene-${Date.now().toString(16)}`;
    const clean = folder.replace(/^\/+|\/+$/g, "") || "assets";
    this.assets.push({
      uid,
      packagePath: `/${clean}/${name}`,
      kind: "Scene",
      sourceFile: `${clean}/${name}.scene.toml`,
      hasMeta: false,
      subName: null,
      builtin: false,
      contentHash: shortHash(uid),
    });
    this.dirty = true;
    return uid;
  }

  async moveAsset(uid: string, newRelPath: string): Promise<string> {
    const a = this.assets.find((x) => x.uid === uid);
    if (!a) throw new Error("asset not found");
    a.sourceFile = newRelPath;
    a.packagePath = "/" + newRelPath.replace(/\.(material|scene|anim|shader)\.toml$|\.[^.]+$/, "");
    this.dirty = true;
    return a.packagePath;
  }

  async deleteAsset(uid: string, _force: boolean): Promise<string[]> {
    this.assets = this.assets.filter((x) => x.uid !== uid);
    this.dirty = true;
    return [];
  }

  private compression: Uint8Array | null = null;
  readProjectFile(relPath: string): Uint8Array | null {
    return relPath === textureSettingsPath ? this.compression : null;
  }
  async saveTextureSettings(content: string): Promise<void> {
    this.compression = new TextEncoder().encode(content);
  }

  getMaterial(uid: string): MaterialTomlV2 {
    const m = this.materials.get(uid);
    if (!m) throw new Error("material not found");
    return JSON.parse(JSON.stringify(m));
  }

  inspectMaterial(uid: string): MaterialInspectionV2 {
    const chainUids: string[] = [];
    const docs: MaterialTomlV2[] = [];
    let cur: string | undefined = uid;
    const seen = new Set<string>();
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      const doc = this.materials.get(cur);
      if (!doc) break;
      chainUids.unshift(cur);
      docs.unshift(doc);
      cur = doc.parent ?? undefined;
    }
    const raw = this.materials.get(uid);
    if (!raw) throw new Error("material not found");
    const resolveDocs = (subset: MaterialTomlV2[]): ResolvedMaterialV2 => {
      const params: Record<string, ParamValue> = {};
      const textures: Record<string, string | null> = {};
      const keywords: Record<string, boolean | number | string> = {};
      let shader_uid = "builtin-standard-lit";
      let lock_static_switches = false;
      const rs: ResolvedMaterialV2["render_state"] = {
        blend: "opaque",
        cull: "back",
        depth_write: true,
        depth_test: "less_equal",
        queue_offset: 0,
      };
      for (const d of subset) {
        if (d.shader) shader_uid = d.shader;
        if (d.lock_static_switches) lock_static_switches = true;
        Object.assign(params, d.params ?? {});
        Object.assign(textures, d.textures ?? {});
        Object.assign(keywords, d.keywords ?? {});
        if (d.render_state) {
          if (d.render_state.blend != null) rs.blend = d.render_state.blend;
          if (d.render_state.cull != null) rs.cull = d.render_state.cull;
          if (d.render_state.depth_write != null) rs.depth_write = d.render_state.depth_write;
          if (d.render_state.depth_test != null) rs.depth_test = d.render_state.depth_test;
          if (d.render_state.queue_offset != null) rs.queue_offset = d.render_state.queue_offset;
        }
      }
      return {
        shader_uid,
        parent_uid: subset.at(-1)?.parent ?? null,
        lock_static_switches,
        render_state: rs,
        params,
        textures,
        samplers: {},
        keywords,
      };
    };
    const resolved = resolveDocs(docs);
    const parent_resolved = docs.length > 1 ? resolveDocs(docs.slice(0, -1)) : null;
    const asset = this.assets.find((a) => a.uid === uid);
    const inheritance_chain = chainUids.map((id) => {
      const a = this.assets.find((x) => x.uid === id);
      const d = this.materials.get(id);
      return {
        uid: id,
        package_path: a?.packagePath ?? id,
        source_file: a?.sourceFile ?? "",
        lock_static_switches: Boolean(d?.lock_static_switches),
      };
    });
    return {
      uid,
      package_path: asset?.packagePath ?? uid,
      source_file: asset?.sourceFile ?? "",
      authoring: JSON.parse(JSON.stringify(raw)),
      resolved,
      parent_resolved,
      inheritance_chain,
      effective_lock_static_switches: Boolean(parent_resolved?.lock_static_switches),
      overridden_params: Object.keys(raw.params ?? {}),
      overridden_textures: Object.keys(raw.textures ?? {}),
      overridden_samplers: Object.keys(raw.samplers ?? {}),
      overridden_keywords: Object.keys(raw.keywords ?? {}),
      overridden_render_state: raw.render_state ?? {},
      texture_diagnostics: {},
    };
  }

  updateMaterial(
    uid: string,
    mat: MaterialTomlV2 | null,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    if (options?.cancelPreview || !mat) return;
    this.materials.set(uid, JSON.parse(JSON.stringify(mat)));
    const a = this.assets.find((x) => x.uid === uid);
    if (a) a.contentHash = shortHash(JSON.stringify(mat));
    if (options?.commit !== false) this.dirty = true;
  }

  async cleanGhostTextures(uid: string, activeSlots: string[]): Promise<string[]> {
    const raw = this.materials.get(uid);
    if (!raw?.textures) return [];
    const active = new Set(activeSlots);
    const removed: string[] = [];
    for (const k of Object.keys(raw.textures)) {
      if (!active.has(k)) {
        delete raw.textures[k];
        removed.push(k);
      }
    }
    if (removed.length > 0) this.dirty = true;
    return removed;
  }

  async fixTextureSrgb(uid: string, expectSrgb: boolean): Promise<void> {
    const prev = this.texMetas.get(uid) ?? { texture_type: "color" };
    this.texMetas.set(uid, { ...prev, texture_type: expectSrgb ? "color" : "masks" });
    this.dirty = true;
  }

  async inspectTexture(uid: string, platform: TexturePlatform, mipLevel: number): Promise<TextureInspection> {
    const a = this.assets.find((x) => x.uid === uid);
    const meta: TextureMetaData = this.texMetas.get(uid) ?? {
      texture_type: a?.packagePath.includes("normal") ? "normal" : a?.packagePath.includes("mr") ? "masks" : "color",
    };
    const settings = textureSettings(meta, readCompression(this));
    const plat = platform === "pc" || platform === "android" ? platform : "web";
    const defaults: Record<string, string> = {
      pc: settings.defaultFormat("pc"),
      android: settings.defaultFormat("android"),
      web: settings.defaultFormat("web"),
    };
    const rule = meta.platforms?.[plat];
    const fmt = settings.format(plat);
    const size = Math.min(512, settings.sizeRule(plat).limit || 512);
    const mipCount = (meta.generate_mips ?? settings.defaults.generate_mips) ? 1 + Math.floor(Math.log2(size)) : 1;
    const level = Math.min(mipLevel, mipCount - 1);
    const dim = size >> level;
    const style = a?.packagePath.includes("normal") ? "stone_normal" : a?.packagePath.includes("mr") ? "stone_mr" : a?.packagePath.includes("emissive") ? "emissive" : "stone_albedo";
    return {
      uid,
      package_path: a?.packagePath || "/assets/textures/unknown",
      source_file: a?.sourceFile || "",
      width: size,
      height: size,
      mip_count: mipCount,
      cooked_format: fmt,
      effective_format: fmt,
      is_override: rule?.format != null || rule?.max_size != null || !!rule?.auto_size,
      platform_defaults: defaults,
      compressed_bytes: Math.floor(size * size * (fmt.startsWith("rgba8") ? 4 : 4 / 3)),
      meta,
      preview_mip: level,
      preview_width: dim,
      preview_height: dim,
      preview_rgba: makeProceduralRgba(style, dim),
    };
  }

  async updateTextureMeta(uid: string, _platform: string, meta: TextureMetaData): Promise<void> {
    this.texMetas.set(uid, meta);
    const a = this.assets.find((x) => x.uid === uid);
    if (a) a.contentHash = shortHash(JSON.stringify(meta));
    this.dirty = true;
  }

  async inspectModel(uid: string): Promise<ModelInspection> {
    const a = this.assets.find((x) => x.uid === uid);
    return {
      uid,
      package_path: a?.packagePath || "/assets/models/pavilion",
      source_file: a?.sourceFile || "assets/models/pavilion.glb",
      vertex_count: 924,
      triangle_count: 1420,
      aabb_min: [-1, 0, -1],
      aabb_max: [1, 2.4, 1],
      sub_assets: [
        { sub_name: "turntable", package_path: `${a?.packagePath}.turntable`, uid: "00000000-0000-4000-8000-000000000012", kind: "AnimationClip", source_index: 0, extracted_to: null },
      ],
      material_slots: [
        { slot_key: "slot_0", mesh_name: "pavilion", submesh_name: "slot_0", current_material: this.modelSlotOverride.get(uid) ?? "00000000-0000-4000-8000-000000000003" },
      ],
      animations: [["turntable", "00000000-0000-4000-8000-000000000012", 4.0]],
    };
  }

  async setModelVariant(): Promise<void> { throw new Error("模拟工程没有材质变体"); }
  async overrideModelSlot(modelUid: string, _slotKey: string, matUid: string): Promise<void> {
    this.modelSlotOverride.set(modelUid, matUid || null);
    this.dirty = true;
  }

  async extractModelSub(_modelUid: string, subName: string, folder: string): Promise<string> {
    const uid = `ext-${Date.now().toString(16)}`;
    this.assets.push({
      uid,
      packagePath: `/${folder}/${subName}`,
      kind: "AnimationClip",
      sourceFile: `${folder}/${subName}.anim.toml`,
      hasMeta: false,
      subName: null,
      builtin: false,
      contentHash: shortHash(uid),
    });
    this.dirty = true;
    return uid;
  }

  activatePreview(kind: "scene" | "model" | "material" | "ui", uid = "", shape: "sphere" | "cube" = "sphere"): void {
    this.previewKind = kind;
    this.previewUid = uid;
    this.previewShape = shape;
  }

  editComponentField(
    id: number,
    key: string,
    path: string[],
    value: unknown,
    binding?: number,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    if (options?.cancelPreview) return;
    const component = structuredClone(this.entities.find(e => e.id === id)?.components?.[key]);
    if (!component) return;
    let dest = binding === undefined ? component :
      (component.bindings as Record<string,unknown>[]).find(b => b.key === binding);
    if (!dest) return;
    for (const name of path.slice(0,-1)) dest = (dest[name] ??= {}) as Record<string,unknown>;
    if (value === undefined) delete dest[path.at(-1)!];
    else dest[path.at(-1)!] = value;
    this.changeComponent(id, key, component, options);
  }

  changeComponent(
    id: number,
    key: string,
    value: Record<string, unknown> | null,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    if (options?.cancelPreview) return;
    const row = this.entities.find(e => e.id === id);
    if (!row) return;
    if (options?.commit !== false) this.pushUndo();
    row.components ??= {};
    if (value) row.components[key] = value;
    else delete row.components[key];
  }
  moveEntity(id: number, parent: number, index: number): void {
    this.reparentEntity(id, parent);
    const siblings = this.entities.filter(e => (e.parent ?? 0) === parent && e.id !== id);
    const row = this.entities.find(e => e.id === id);
    if (row) siblings.splice(index, 0, row);
    siblings.forEach((e, order) => { e.order = order; });
  }

  async playStart(): Promise<void> {
    this.mockPlayStatus = "playing";
  }

  playPause(paused: boolean): void {
    if (this.mockPlayStatus !== "editing") {
      this.mockPlayStatus = paused ? "paused" : "playing";
    }
  }

  playStop(): void {
    this.mockPlayStatus = "editing";
  }

  getPlayState(): PlayStateSnapshot {
    return {
      active: this.mockPlayStatus !== "editing",
      status: this.mockPlayStatus,
      fault: null,
      activeScene: this.mockPlayStatus !== "editing" ? this.activeSceneUid : null,
      uiCapturedPointer: false,
      uiCapturedKeyboard: false,
      stopRequested: false,
      newLogs: [],
      newErrors: [],
    };
  }

  pushInput(_events: EditorInputEvent | EditorInputEvent[]): void {
    // Mock preview ignores runtime gameplay input.
  }

  takePlayWindowCommands(): [] {
    return [];
  }

  setRenderGraphCaptureMode(mode: RgCaptureMode): void {
    if (mode === RgCaptureMode.CaptureNextFrame) {
      this.rgFrameCounter += 1;
      this.rgLastBinary = createMockRenderGraphBinary(this.rgFrameCounter);
      this.rgCaptureMode = RgCaptureMode.Off;
      return;
    }
    this.rgCaptureMode = mode;
    if (mode === RgCaptureMode.Live) {
      this.rgFrameCounter += 1;
      this.rgLastBinary = createMockRenderGraphBinary(this.rgFrameCounter);
    }
  }

  readRenderGraphSnapshot(): RgSnapshot | null {
    if (this.rgCaptureMode === RgCaptureMode.Live) {
      this.rgFrameCounter += 1;
      this.rgLastBinary = createMockRenderGraphBinary(this.rgFrameCounter);
    }
    if (!this.rgLastBinary) return null;
    return decodeRenderGraphBinary(this.rgLastBinary);
  }

  readProfilerHudStats(): HudFrameStats | null {
    return this.mockProfiler.currentHud(this.mockProfCapturing);
  }

  startLocalProfiler(categoryMaskLo: number, _categoryMaskHi: number): number {
    this.mockProfCapturing = true;
    this.mockProfPending = [this.mockProfiler.start(categoryMaskLo >>> 0)];
    return 1;
  }

  stopLocalProfiler(): void {
    if (!this.mockProfCapturing) return;
    this.mockProfCapturing = false;
    this.mockProfPending.push(this.mockProfiler.stop());
  }

  setLocalProfilerCategories(categoryMaskLo: number, _categoryMaskHi: number): void {
    this.mockProfiler.setCategoryMask(categoryMaskLo >>> 0);
  }

  drainLocalProfilerChunks(): ArrayBuffer {
    if (this.mockProfCapturing) {
      this.mockProfPending.push(this.mockProfiler.nextFrames(2));
    }
    if (this.mockProfPending.length === 0) return new ArrayBuffer(0);
    const total = this.mockProfPending.reduce((acc, b) => acc + b.byteLength, 0);
    const out = new Uint8Array(total);
    let pos = 0;
    for (const part of this.mockProfPending) {
      out.set(part, pos);
      pos += part.byteLength;
    }
    this.mockProfPending = [];
    return out.buffer;
  }

  resetProfilerHud(): void {
    // Mock keeps generating synthetic local scene stats on next poll.
  }
}
