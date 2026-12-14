import type { RgCaptureMode, RgSnapshot } from "./renderGraphBinary";
import type {
  CameraData,
  EditorStateSnapshot,
  ExportPlatform,
  MaterialData,
  ModelInspection,
  PostProcessSettings,
  TextureInspection,
  TextureMetaData,
  ThumbnailIndexMap,
  ViewPose,
} from "./types";

export interface HttpOpenOptions {
  writable: boolean;
  credentials: RequestCredentials;
}

export interface EngineBridge {
  readonly mode: "wasm" | "mock";
  readonly backendLabel: string;
  readonly storageLabel: string;
  readonly canWriteThumbnails: boolean;

  init(canvas: HTMLCanvasElement, onStateSync: () => void): Promise<void>;
  dispose(): void;

  getState(): EditorStateSnapshot;

  // Project persistence
  newProject(name: string): Promise<void>;
  openLocalDirectory(): Promise<string | null>;
  openZip(bytes: ArrayBuffer, name: string): Promise<void>;
  openHttpDirectory(url: string, options: HttpOpenOptions): Promise<void>;
  saveProject(saveAs?: boolean): Promise<void>;
  downloadZip(): void;
  exportTarget(target: ExportPlatform): Promise<void>;
  compileProjectShaders(): Promise<boolean>;

  // Undo / Redo & Scenes
  undo(): void;
  redo(): void;
  switchScene(sceneUid: string): void;
  previewCamera?(pose: ViewPose, cut: boolean): void;
  focusEntity?(id: number, aspect: number): void;
  setProjection?(axis: number, height?: number): void;
  pick?(x: number, y: number, aspect: number): number;
  geometry?(id: number, aspect: number): Float32Array;
  outline?(id: number, aspect: number, width: number, height: number): Float32Array;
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
  importAsset(folder: string, filename: string, bytes: Uint8Array): string;
  createMaterial(folder: string, name: string): string;
  createScene(folder: string, name: string): string;
  moveAsset(uid: string, newRelPath: string): string;
  deleteAsset(uid: string, force: boolean): string[];
  readProjectFile(relPath: string): Uint8Array | null;

  getMaterial(uid: string): MaterialData;
  updateMaterial(uid: string, mat: MaterialData): void;
  inspectTexture(uid: string, platform: string, mipLevel: number): TextureInspection;
  updateTextureMeta(uid: string, platform: string, meta: TextureMetaData): void;
  inspectModel(uid: string): ModelInspection;
  overrideModelSlot(modelUid: string, slotKey: string, matUid: string): void;
  extractModelSub(modelUid: string, subName: string, folder: string): string;
  activatePreview(
    kind: "scene" | "model" | "material",
    uid?: string,
    shape?: "sphere" | "cube",
    animUid?: string
  ): void;

  // .falx/thumbnails persistence channel (zero custom network protocol)
  readThumbnailIndex(): Promise<ThumbnailIndexMap>;
  readThumbnailBytes(relPath: string): Promise<Uint8Array | null>;
  writeThumbnailBytes(relPath: string, bytes: Uint8Array): Promise<boolean>;
  writeThumbnailIndex(index: ThumbnailIndexMap): Promise<boolean>;

  // RenderGraph v2 binary debug snapshot (`FLXRG001`)
  setRenderGraphCaptureMode(mode: RgCaptureMode): void;
  readRenderGraphSnapshot(): RgSnapshot | null;
}
