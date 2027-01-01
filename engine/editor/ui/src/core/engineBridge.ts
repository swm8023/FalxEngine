import type { RgCaptureMode, RgSnapshot } from "./renderGraphBinary";
import type { EcsSnapshot } from "./ecsMonitor";
import type { GraphReply, GraphRequest, GraphSource } from "./animationGraph";
import type { ProjectAnalysisSummary, StreamingSnapshot } from "./streamingStore";
import type { HudFrameStats } from "@/panels/profiler/profilerBinary";
import type {
  CameraData,
  DebugViewMode,
  EditModeOptions,
  EditorInputEvent,
  EditorStateSnapshot,
  ExportPlatform,
  LightingPath,
  MaterialInspectionV2,
  MaterialRenderState,
  MaterialTomlV2,
  ModelInspection,
  PlayStateSnapshot,
  PlayWindowCommand,
  PostProcessSettings,
  ShaderCompileDiagnostic,
  ShaderInspectionPayload,
  ShaderLibrarySchemaSnapshot,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
  TextureMetaData,
  VariantValue,
  ViewPose,
} from "./types";

export type SingleShaderCompileResult =
  | { ok: true; compileMs?: number; variants?: number }
  | { ok: false; uid: string; path: string; fallback: string; diagnostic: ShaderCompileDiagnostic };

export interface ExportBuildOptions {
  cloudServer?: string;
  profiler?: boolean;
  profilerPort?: number;
}

export interface EngineBridge {
  readonly volume?: import("./volume").VolumeBridge;
  readonly maps?: import("./mapClient").MapClient;
  readonly mode: "wasm" | "mock" | "native";
  readonly backendLabel: string;
  readonly storageLabel: string;
  readonly isReadOnly: boolean;
  readonly streamProgress: StreamProgress;

  init(canvas: HTMLCanvasElement, onStateSync: () => void): Promise<void>;
  dispose(): void;

  getState(): EditorStateSnapshot;

  // Project persistence (single-project backend hosted)
  saveProject(): Promise<void>;
  rescanProject(): Promise<void>;
  readAssetDocument?(uid: string): Promise<void>;
  readModelDefinition?(uid: string): Promise<import("./types").ModelDocument>;
  writeModelDefinition?(doc: import("./types").ModelDocument): Promise<void>;
  queryAssets?(folder: string, search?: string, kind?: string): Promise<Record<string, number>>;
  downloadZip(): void;
  exportTarget(target: ExportPlatform, options?: ExportBuildOptions): Promise<void>;
  retainSurfaceShader?(uid: string): () => void;
  compileProjectShaders(): Promise<boolean>;
  compileSingleShader(
    uid: string,
    extraVariants?: Record<string, VariantValue>,
  ): Promise<SingleShaderCompileResult>;
  ensureMaterialVariant?(
    shaderUid: string,
    effectiveKeywords: Record<string, VariantValue>,
    renderState?: MaterialRenderState,
  ): Promise<void>;
  getShaderSchemas(): ShaderLibrarySchemaSnapshot;
  inspectShader(uid: string): Promise<ShaderInspectionPayload>;
  setDebugViewMode(mode: DebugViewMode): void;
  getDebugViewMode(): DebugViewMode;

  // Undo / Redo & Scenes
  undo(): void;
  redo(): void;
  switchScene(sceneUid: string): void | Promise<void>;
  editComponentField(
    id: number,
    key: string,
    path: string[],
    value: unknown,
    binding?: number,
    options?: EditModeOptions
  ): void;
  changeComponent(
    id: number,
    key: string,
    value: Record<string, unknown> | null,
    options?: EditModeOptions
  ): void;
  moveEntity(id: number, parent: number, index: number): void;

  // Editor Play Mode (PIE)
  playStart(signal: AbortSignal): Promise<void>;
  playPause(paused: boolean): void;
  playStop(): void;
  getPlayState(): PlayStateSnapshot;
  takePlayWindowCommands?(): PlayWindowCommand[];
  pushInput(events: EditorInputEvent | EditorInputEvent[]): void;
  previewCamera?(pose: ViewPose, cut: boolean): void;
  focusEntity?(id: number, aspect: number): void;
  setProjection?(axis: number, height?: number): void;
  pick?(x: number, y: number, aspect: number): number | Promise<number>;
  geometry?(id: number, aspect: number): Float32Array;
  outline?(id: number, aspect: number, width: number, height: number): Float32Array;
  setLightingPath(path: LightingPath): void;
  setPostProcess(value: PostProcessSettings, commit: boolean): void;
  setPostProcessBypass(bypass: boolean): void;
  postProcessWarning(): string | null;

  // Entities
  addEntity(kind: string, parentId: number, assetUid?: string): void;
  deleteEntity(id: number): void;
  duplicateEntity(id: number): number;
  reparentEntity(id: number, parentId: number): void;
  renameEntity(id: number, name: string): void;
  previewTransform?: EngineBridge["setTransform"];
  setEntityCamera?(id: number, camera: CameraData): void;
  setTransform(
    id: number,
    pos: [number, number, number],
    rotRad: [number, number, number],
    scale: [number, number, number]
  ): void;
  setVisibility(id: number, visible: boolean): void;
  setEntityMaterial(id: number, slot: number, matUid: string): void;
  setEntityShadows(id: number, cast: boolean, receive: boolean): void;
  setReflectionPlane(id: number, plane: [number, number, number, number] | null): void;
  setEntityLight(id: number, light: unknown): void;
  setEntityEnvironment(id: number, env: unknown): void;
  setEntityAnimator(id: number, anim: unknown | null): void;

  // Assets & Asset Editors
  importAsset(folder: string, filename: string, bytes: Uint8Array): Promise<string>;
  createMaterial(folder: string, name: string): string;
  createMaterialInstance(folder: string, name: string, parentUid: string): string;
  createScene(folder: string, name: string): string;
  moveAsset(uid: string, newRelPath: string): Promise<string>;
  deleteAsset(uid: string, force: boolean): Promise<string[]>;
  readProjectFile(relPath: string): Uint8Array | null;
  saveTextureSettings(content: string): Promise<void>;

  getMaterial(uid: string): MaterialTomlV2;
  inspectMaterial(uid: string): MaterialInspectionV2;
  updateMaterial(uid: string, mat: MaterialTomlV2 | null, options?: EditModeOptions): void;
  cleanGhostTextures(uid: string, activeSlots: string[]): Promise<string[]>;
  fixTextureSrgb(uid: string, expectSrgb: boolean): Promise<void>;
  inspectTexture(uid: string, platform: TexturePlatform, mipLevel: number): Promise<TextureInspection>;
  updateTextureMeta(uid: string, platform: string, meta: TextureMetaData): Promise<void>;
  inspectModel(uid: string): Promise<ModelInspection>;
  setModelVariant(modelUid: string, variant: number): Promise<void>;
  overrideModelSlot(modelUid: string, slotKey: string, matUid: string): Promise<void>;
  extractModelSub(modelUid: string, subName: string, folder: string): Promise<string>;
  loadPreviewAsset?(uid: string): Promise<void>;
  openRig?(meshes: [number, string][]): import("./motion").RigInfo;
  sampleRig?(request: import("./motion").SampleRequest): import("./motion").PoseFrame;
  animationGraph?<R extends GraphRequest>(request: R): GraphReply[R["op"]];
  saveAnimationGraph?(source: GraphSource): Promise<string>;
  inspectAnimationCompression?(
    clipUid: string,
    tier?: import("@/panels/animation/AnimationToolsPanel").CompressionTier
  ): Promise<import("@/panels/animation/AnimationToolsPanel").CompressionStats & {
    tier: import("@/panels/animation/AnimationToolsPanel").CompressionTier;
    can_override?: boolean;
  }>;
  setAnimationCompressionTier?(
    clipUid: string,
    tier: import("@/panels/animation/AnimationToolsPanel").CompressionTier
  ): Promise<import("@/panels/animation/AnimationToolsPanel").CompressionStats & {
    tier: import("@/panels/animation/AnimationToolsPanel").CompressionTier;
  }>;
  runAnimationRetarget?(
    request: import("@/panels/animation/AnimationToolsPanel").RetargetRequest
  ): Promise<import("@/panels/animation/AnimationToolsPanel").RetargetResult>;
  activatePreview(
    kind: "scene" | "model" | "material" | "ui",
    uid?: string,
    shape?: "sphere" | "cube",
    animUid?: string
  ): void;

  // RenderGraph v2 binary debug snapshot (`FLXRG001`)
  setRenderGraphCaptureMode(mode: RgCaptureMode): void;
  readRenderGraphSnapshot(): RgSnapshot | null;

  // Local editor worlds only. A false request disarms timing and clears history.
  readEcsMonitor?(enabled: boolean): Promise<EcsSnapshot | null>;

  // Local Engine Profiler & Viewport HUD (`FLXPF001`)
  readProfilerHudStats(): HudFrameStats | null;
  startLocalProfiler(categoryMaskLo: number, categoryMaskHi: number): number;
  stopLocalProfiler(): void;
  setLocalProfilerCategories(categoryMaskLo: number, categoryMaskHi: number): void;
  drainLocalProfilerChunks(): ArrayBuffer;
  resetProfilerHud(): void;

  // Edit-mode world streaming & lifecycle workbench
  getStreamingSnapshot?(): StreamingSnapshot | null;
  setStreamingMode?(cameraEnabled: boolean, loadAll: boolean, radiusScale: number): void;
  requestStreaming?(path: string, action: string): void;
  pinStreamingCell?(cellId: number, pin: boolean): void;
  unloadStreamingCell?(cellId: number): void;
  setStreamingDataLayer?(name: string, active: boolean): void;
  evictUnusedAssets?(): number;
  analyzeProject?(platform?: ExportPlatform): Promise<ProjectAnalysisSummary>;
}
