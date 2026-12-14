import type { EngineBridge, HttpOpenOptions } from "./engineBridge";
import { ProjectStorage, triggerDownload, type WasmEngineHandle } from "./projectStorage";
import {
  decodeRenderGraphBinary,
  type RgCaptureMode,
  type RgSnapshot,
} from "./renderGraphBinary";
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
import { useConsoleStore } from "./consoleStore";
import { useEditorStore } from "./editorStore";
import { attachNavigation, useViewState } from "./navigation";
import { useViewportTools } from "./viewportTools";

interface HostEngineModule {
  createEngine: (
    canvas: HTMLCanvasElement,
    bindingsUrl: string,
    report: (msg: string, isErr?: boolean) => void
  ) => Promise<WasmEngineHandle>;
}

declare global {
  interface Window {
    showDirectoryPicker?: (options?: { mode?: "read" | "readwrite" }) => Promise<FileSystemDirectoryHandle>;
  }
}

export class WasmEngineBridge implements EngineBridge {
  readonly mode = "wasm" as const;
  backendLabel = "WebGPU";
  private engine: WasmEngineHandle | null = null;
  private storage: ProjectStorage | null = null;
  private detachNavigation?: () => void;

  get storageLabel(): string {
    return this.storage?.label || "OPFS / 内存";
  }

  get canWriteThumbnails(): boolean {
    return this.storage?.canWriteThumbnails ?? false;
  }

  private reqEngine(): WasmEngineHandle {
    if (!this.engine) throw new Error("引擎尚未初始化");
    return this.engine;
  }

  private reqStorage(): ProjectStorage {
    if (!this.storage) throw new Error("存储服务尚未初始化");
    return this.storage;
  }

  async init(canvas: HTMLCanvasElement): Promise<void> {
    const pushLog = (msg: string, isErr = false) =>
      useConsoleStore.getState().push(msg, isErr ? "error" : "info");

    const hostUrl = new URL("./engine.js", window.location.href).href;
    const mod = (await import(/* @vite-ignore */ hostUrl)) as HostEngineModule;
    const engine = await mod.createEngine(canvas, "./editor-runtime.js", pushLog);
    await engine.loadEditorShaders("./shaders.fshader");

    this.engine = engine;
    this.storage = new ProjectStorage(engine, loadingProject => useEditorStore.setState({ loadingProject }));
    this.backendLabel = canvas.dataset.backend || "WebGPU";

    engine.input("MyGame");
    engine.call("editor_new");

    this.detachNavigation = attachNavigation(canvas, engine);

    // A same-origin subdirectory can be opened directly from a local preview
    // link. Keep the document editable in memory; Save As writes a local copy.
    const preview = new URLSearchParams(window.location.search).get("preview");
    if (preview && /^[a-z0-9_-]+$/i.test(preview)) {
      const url = new URL(`./${preview}/`, window.location.href);
      await this.storage.openHttpDirectory(url.href);
    }
    pushLog("FalxEditor 就绪", false);
  }

  dispose(): void {
    this.detachNavigation?.();
    this.engine?.dispose();
    this.engine = null;
  }

  getState(): EditorStateSnapshot {
    const engine = this.reqEngine();
    return engine.state() as unknown as EditorStateSnapshot;
  }

  async newProject(name: string): Promise<void> {
    const engine = this.reqEngine();
    engine.input(name || "MyGame");
    engine.call("editor_new");
    this.reqStorage().resetMemory();
  }

  async openLocalDirectory(): Promise<string | null> {
    if (!window.showDirectoryPicker) {
      throw new Error("当前浏览器不支持 File System Access API");
    }
    const dir = await window.showDirectoryPicker({ mode: "readwrite" });
    await this.reqStorage().openLocalDirectory(dir);
    return dir.name;
  }

  async openZip(bytes: ArrayBuffer, name: string): Promise<void> {
    await this.reqStorage().openZip(bytes, name);
  }

  async openHttpDirectory(url: string, options: HttpOpenOptions): Promise<void> {
    await this.reqStorage().openHttpDirectory(url, options);
  }

  async saveProject(saveAs = false): Promise<void> {
    const picker = window.showDirectoryPicker
      ? () => window.showDirectoryPicker!({ mode: "readwrite" })
      : null;
    await this.reqStorage().save(picker, saveAs);
  }

  downloadZip(): void {
    this.reqStorage().downloadZip();
  }

  async exportTarget(target: ExportPlatform): Promise<void> {
    const engine = this.reqEngine();
    const ext = target === "android" ? "apk" : "zip";
    useConsoleStore.getState().push(`正在导出 ${target.toUpperCase()}…`, "info");
    engine.call("editor_zip_bytes");
    const zipBytes = engine.output();
    const copy = new Uint8Array(zipBytes.byteLength);
    copy.set(zipBytes);
    const response = await fetch(`/api/export/${target}`, {
      method: "POST",
      headers: { "Content-Type": "application/zip" },
      body: copy.buffer,
    });
    if (!response.ok) {
      throw new Error((await response.text()) || `导出失败 HTTP ${response.status}`);
    }
    const blob = await response.blob();
    const name = (engine.state().name || "game").replace(/[^\w.-]+/g, "_");
    triggerDownload(blob, `${name}-${target}.${ext}`, blob.type || "application/octet-stream");
    useConsoleStore.getState().push(`导出 ${target.toUpperCase()} 完成`, "info");
  }

  async compileProjectShaders(): Promise<boolean> {
    const engine = this.engine;
    if (!engine) return false;
    const state = this.getState();
    const customShaders = (state.assets || []).filter(
      (a) => a.kind === "ShaderLibrary" && !a.builtin
    );
    if (customShaders.length === 0) return false;
    try {
      engine.call("editor_zip_bytes");
      const zipBytes = engine.output();
      const copy = new Uint8Array(zipBytes.byteLength);
      copy.set(zipBytes);
      const response = await fetch("/api/shaders/compile", {
        method: "POST",
        headers: { "Content-Type": "application/zip" },
        body: copy.buffer,
      });
      if (!response.ok) {
        const errText = await response.text().catch(() => `HTTP ${response.status}`);
        useConsoleStore
          .getState()
          .push(`工程自定义 Shader 编译未成功，已回退内置 Lit: ${errText}`, "warn");
        return false;
      }
      const fshader = new Uint8Array(await response.arrayBuffer());
      engine.input(fshader);
      engine.call("editor_load_shaders");
      useConsoleStore
        .getState()
        .push(`已热编译并加载工程自定义 Shader (${customShaders.length} 个)`, "info");
      return true;
    } catch (err) {
      useConsoleStore
        .getState()
        .push(`自定义 Shader 热编译不可用，已回退内置 Lit: ${(err as Error).message}`, "warn");
      return false;
    }
  }

  undo(): void {
    this.reqEngine().call("editor_undo");
  }
  redo(): void {
    this.reqEngine().call("editor_redo");
  }
  switchScene(sceneUid: string): void {
    this.reqEngine().call("editor_switch_scene", sceneUid);
  }
  previewCamera(pose: ViewPose, cut: boolean): void {
    const engine = this.reqEngine();
    if (useViewportTools.getState().projection) this.setProjection(0);
    engine.input(JSON.stringify(pose));
    engine.call("editor_preview_camera", cut);
    if (useViewState.getState().free) useViewState.setState({ free: false });
  }
  setProjection(axis: number, height = 0) {
    this.reqEngine().call("editor_projection", axis, height);
    useViewportTools.setState({ projection: axis });
    useViewState.setState({ free: true });
  }
  pick(x: number, y: number, aspect: number) {
    return Number(this.reqEngine().exports.editor_pick(x, y, aspect));
  }
  geometry(id: number, aspect: number) {
    return this.reqEngine().exports.editor_geometry(id, aspect) as Float32Array;
  }
  outline(id: number, aspect: number, width: number, height: number) {
    return this.reqEngine().exports.editor_outline(id, aspect, width, height) as Float32Array;
  }
  previewTransform(...[id, pos, rot, scale]: Parameters<EngineBridge["setTransform"]>) {
    this.reqEngine().call("editor_preview_transform", id, ...pos, ...rot, ...scale);
  }
  setEntityCamera(id: number, camera: CameraData) {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(camera));
    engine.call("editor_set_entity_camera", id);
  }
  focusEntity(id: number, aspect: number): void {
    try {
      this.reqEngine().call("editor_focus_entity", id, aspect);
      useViewState.setState({ free: true });
    } catch (error) {
      useConsoleStore.getState().push(String(error), "error");
    }
  }
  setPostProcess(value: PostProcessSettings, commit: boolean): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(value));
    engine.call("editor_set_post_process", commit);
  }
  setPostProcessBypass(bypass: boolean): void {
    this.reqEngine().call("editor_set_post_process_bypass", bypass);
  }
  postProcessWarning(): string | null {
    const warning = this.reqEngine().exports.editor_post_warning();
    return typeof warning === "string" ? warning : null;
  }

  addEntity(kind: string, parentId: number, assetUid = ""): void {
    this.reqEngine().call("editor_add_entity", kind, parentId, assetUid);
  }
  deleteEntity(id: number): void {
    this.reqEngine().call("editor_delete_entity", id);
  }
  duplicateEntity(id: number): number {
    const engine = this.reqEngine();
    engine.call("editor_duplicate_entity", id);
    return Number(engine.decoder.decode(engine.output())) || 0;
  }
  reparentEntity(id: number, parentId: number): void {
    this.reqEngine().call("editor_reparent_entity", id, parentId);
  }
  renameEntity(id: number, name: string): void {
    this.reqEngine().call("editor_rename_entity", id, name);
  }
  setTransform(
    id: number,
    pos: [number, number, number],
    rotRad: [number, number, number],
    scale: [number, number, number]
  ): void {
    this.reqEngine().call(
      "editor_transform",
      id,
      pos[0],
      pos[1],
      pos[2],
      rotRad[0],
      rotRad[1],
      rotRad[2],
      scale[0],
      scale[1],
      scale[2]
    );
  }
  setVisibility(id: number, visible: boolean): void {
    this.reqEngine().call("editor_set_visibility", id, visible);
  }
  setEntityMaterial(id: number, slot: number, matUid: string): void {
    this.reqEngine().call("editor_set_entity_material", id, slot, matUid);
  }
  setEntityShadows(id: number, cast: boolean, receive: boolean): void {
    this.reqEngine().call("editor_set_entity_shadows", id, cast, receive);
  }
  setReflectionPlane(id: number, plane: [number, number, number, number] | null): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(plane));
    engine.call("editor_set_reflection_plane", id);
  }
  setEntityLight(id: number, light: unknown): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(light));
    engine.call("editor_set_entity_light", id);
  }
  setEntityEnvironment(id: number, env: unknown): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(env));
    engine.call("editor_set_entity_environment", id);
  }
  setEntityAnimator(id: number, anim: unknown | null): void {
    const engine = this.reqEngine();
    engine.input(anim ? JSON.stringify(anim) : "");
    engine.call("editor_set_entity_animator", id);
  }

  importAsset(folder: string, filename: string, bytes: Uint8Array): string {
    const engine = this.reqEngine();
    engine.input(bytes);
    engine.call("editor_import_asset", folder, filename);
    return engine.decoder.decode(engine.output());
  }
  createMaterial(folder: string, name: string): string {
    const engine = this.reqEngine();
    engine.call("editor_create_material", folder, name);
    return engine.decoder.decode(engine.output());
  }
  createScene(folder: string, name: string): string {
    const engine = this.reqEngine();
    engine.call("editor_create_scene", folder, name);
    return engine.decoder.decode(engine.output());
  }
  moveAsset(uid: string, newRelPath: string): string {
    const engine = this.reqEngine();
    engine.call("editor_move_asset", uid, newRelPath);
    return engine.decoder.decode(engine.output());
  }
  deleteAsset(uid: string, force: boolean): string[] {
    const engine = this.reqEngine();
    engine.call("editor_delete_asset", uid, force);
    return JSON.parse(engine.decoder.decode(engine.output())) as string[];
  }
  readProjectFile(relPath: string): Uint8Array | null {
    const engine = this.engine;
    if (!engine || !relPath) return null;
    try {
      engine.call("editor_read_file", relPath);
      return engine.output();
    } catch {
      return null;
    }
  }

  getMaterial(uid: string): MaterialData {
    const engine = this.reqEngine();
    engine.call("editor_get_material", uid);
    return JSON.parse(engine.decoder.decode(engine.output())) as MaterialData;
  }
  updateMaterial(uid: string, mat: MaterialData): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(mat));
    engine.call("editor_update_material", uid);
  }
  inspectTexture(uid: string, platform: string, mipLevel: number): TextureInspection {
    const engine = this.reqEngine();
    engine.call("editor_inspect_texture", uid, platform, mipLevel);
    return JSON.parse(engine.decoder.decode(engine.output())) as TextureInspection;
  }
  updateTextureMeta(uid: string, platform: string, meta: TextureMetaData): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(meta));
    engine.call("editor_update_texture_meta", uid, platform);
  }
  inspectModel(uid: string): ModelInspection {
    const engine = this.reqEngine();
    engine.call("editor_inspect_model", uid);
    return JSON.parse(engine.decoder.decode(engine.output())) as ModelInspection;
  }
  overrideModelSlot(modelUid: string, slotKey: string, matUid: string): void {
    this.reqEngine().call("editor_override_model_slot", modelUid, slotKey, matUid);
  }
  extractModelSub(modelUid: string, subName: string, folder: string): string {
    const engine = this.reqEngine();
    engine.call("editor_extract_model_sub", modelUid, subName, folder);
    return engine.decoder.decode(engine.output());
  }
  activatePreview(
    kind: "scene" | "model" | "material",
    uid = "",
    shape: "sphere" | "cube" = "sphere",
    animUid = ""
  ): void {
    this.reqEngine().call("editor_activate_preview", kind, uid, shape, animUid);
  }

  readThumbnailIndex(): Promise<ThumbnailIndexMap> {
    return this.storage?.readThumbnailIndex() ?? Promise.resolve({});
  }
  readThumbnailBytes(relPath: string): Promise<Uint8Array | null> {
    return this.storage?.readThumbnailBytes(relPath) ?? Promise.resolve(null);
  }
  writeThumbnailBytes(relPath: string, bytes: Uint8Array): Promise<boolean> {
    return this.storage?.writeThumbnailBytes(relPath, bytes) ?? Promise.resolve(false);
  }
  writeThumbnailIndex(index: ThumbnailIndexMap): Promise<boolean> {
    return this.storage?.writeThumbnailIndex(index) ?? Promise.resolve(false);
  }

  setRenderGraphCaptureMode(mode: RgCaptureMode): void {
    const engine = this.engine;
    if (!engine) return;
    engine.call("editor_rg_set_capture", mode);
  }

  readRenderGraphSnapshot(): RgSnapshot | null {
    const engine = this.engine;
    if (!engine) return null;
    engine.call("editor_rg_snapshot");
    const bytes = engine.output();
    if (bytes.byteLength === 0) return null;
    return decodeRenderGraphBinary(bytes);
  }
}
