import { createNativeEngine, isNative } from "./nativeEngine";
import type { EngineBridge, ExportBuildOptions } from "./engineBridge";
import type { EcsSnapshot } from "./ecsMonitor";
import {
  decodeHudBinary,
  type HudFrameStats,
} from "@/panels/profiler/profilerBinary";
import {
  EMPTY_STREAM_PROGRESS,
  ProjectClient,
  triggerDownload,
  type BootstrapResponse,
  type RuntimeHandle,
} from "./projectStorage";
import {
  decodeRenderGraphBinary,
  type RgCaptureMode,
  type RgSnapshot,
} from "./renderGraphBinary";
import type {
  CameraData,
  EditorInputEvent,
  EditorStateSnapshot,
  ExportPlatform,
  LightingPath,
  MaterialData,
  ModelInspection,
  PlayStateSnapshot,
  PostProcessSettings,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
  TextureMetaData,
  ViewPose,
} from "./types";
import { useConsoleStore } from "./consoleStore";
import { useEditorStore } from "./editorStore";
import { useStreamProgressStore } from "./streamProgressStore";
import { attachNavigation, useViewState } from "./navigation";
import { useViewportTools } from "./viewportTools";

interface HostEngineModule {
  createEngine: (
    canvas: HTMLCanvasElement,
    bindingsUrl: string,
    report: (msg: string, isErr?: boolean) => void
  ) => Promise<RuntimeHandle>;
}

export class EditorEngineBridge implements EngineBridge {
  readonly mode = isNative ? "native" as const : "wasm" as const;
  backendLabel = "WebGPU";
  private engine: RuntimeHandle | null = null;
  private client: ProjectClient | null = null;
  private detachNavigation?: () => void;

  get storageLabel(): string {
    return this.client?.label || "连接后端…";
  }

  get isReadOnly(): boolean {
    return this.client?.readOnly ?? false;
  }

  get streamProgress(): StreamProgress {
    return this.client?.progress ?? EMPTY_STREAM_PROGRESS;
  }

  private reqEngine(): RuntimeHandle {
    if (!this.engine) throw new Error("引擎尚未初始化");
    return this.engine;
  }

  private reqClient(): ProjectClient {
    if (!this.client) throw new Error("工程后端客户端尚未初始化");
    return this.client;
  }

  async init(canvas: HTMLCanvasElement): Promise<void> {
    const pushLog = (msg: string, isErr = false) =>
      useConsoleStore.getState().push(msg, isErr ? "error" : "info");

    // Overlap engine/WebGPU init, zstd worker pool prewarming, shaders fetch, and bootstrap JSON.
    const hostUrl = new URL("./engine.js", window.location.href).href;
    const shaderUrl = new URL("./shaders.fshader", window.location.href).href;
    const [engine, shaderBytes, bootstrapData] = await Promise.all([
      isNative ? createNativeEngine(canvas) :
      (import(/* @vite-ignore */ hostUrl) as Promise<HostEngineModule>).then((mod) =>
        mod.createEngine(canvas, "./editor-runtime.js", pushLog)
      ),
      isNative ? undefined : fetch(shaderUrl, { credentials: "same-origin", cache: "no-store" }).then(async (resp) => {
        if (!resp.ok) throw new Error(`内置 Shader 库加载失败 · HTTP ${resp.status}`);
        return new Uint8Array(await resp.arrayBuffer());
      }),
      isNative ? undefined : fetch("/api/project/bootstrap", { credentials: "same-origin", cache: "no-store" }).then(
        async (resp) => {
          if (!resp.ok) {
            throw new Error((await resp.text()) || `无法连接工程后端 (HTTP ${resp.status})`);
          }
          return (await resp.json()) as BootstrapResponse;
        }
      ),
    ]);
    if (!isNative) await engine.loadEditorShaders(shaderBytes);

    this.engine = engine;
    this.backendLabel = canvas.dataset.backend || "WebGPU";
    this.client = new ProjectClient(
      engine,
      canvas,
      (streamProgress) => useStreamProgressStore.getState().setProgress(streamProgress),
      (msg, level) => useConsoleStore.getState().push(msg, level)
    );

    await this.client.bootstrap(bootstrapData);
    useStreamProgressStore.getState().setProgress(this.client.progress);
    useEditorStore.setState({
      storageLabel: this.client.label,
      isReadOnly: this.client.readOnly,
    });

    this.detachNavigation = attachNavigation(canvas, engine);
    engine.begin?.();
    if (!isNative) void this.compileProjectShaders();
    pushLog("FalxEditor 就绪（异步资产流式加载中）", false);
  }

  dispose(): void {
    this.client?.dispose();
    this.client = null;
    useStreamProgressStore.getState().reset();
    this.detachNavigation?.();
    this.engine?.dispose();
    this.engine = null;
  }

  getState(): EditorStateSnapshot {
    const engine = this.reqEngine();
    const state = engine.state() as unknown as EditorStateSnapshot;
    return { ...state, lightingPath: state.lightingPath ?? "deferred" };
  }

  async saveProject(): Promise<void> {
    await this.reqClient().saveFiles();
  }

  async rescanProject(): Promise<void> {
    const client = this.reqClient();
    if (isNative && this.getState().dirty) {
      if (!window.confirm("重新扫描前需要保存未提交的更改，是否继续？")) return;
      await client.saveFiles();
      if (this.getState().dirty) throw new Error("还有新的修改，已取消重新扫描");
    }
    await client.rescan();
    useStreamProgressStore.getState().setProgress(client.progress);
    useEditorStore.setState({
      storageLabel: client.label,
      isReadOnly: client.readOnly,
    });
  }

  downloadZip(): void {
    this.reqClient().downloadZip();
  }

  async exportTarget(target: ExportPlatform, options?: ExportBuildOptions): Promise<void> {
    const engine = this.reqEngine();
    const ext = target === "android" ? "apk" : "zip";
    const profLabel = (options?.cloudServer ? " 云包" : " 完整包") + (options?.profiler ? " (含 Profiler)" : "");
    useConsoleStore.getState().push(`正在导出 ${target.toUpperCase()}${profLabel}…`, "info");
    const params = new URLSearchParams();
    if (options?.profiler) {
      params.set("profiler", "1");
      if (options.profilerPort) params.set("profilerPort", String(options.profilerPort));
    }
    const qs = params.toString();
    const response = await fetch(`/api/export/${target}${qs ? `?${qs}` : ""}`, {
      method: "POST",
      credentials: "same-origin",
      headers: options ? { "Content-Type": "application/json" } : undefined,
      body: options ? JSON.stringify(options) : undefined,
    });
    if (!response.ok) {
      throw new Error((await response.text()) || `导出失败 HTTP ${response.status}`);
    }
    const blob = await response.blob();
    const name = (engine.state().name || "game").replace(/[^\w.-]+/g, "_");
    triggerDownload(blob, `${name}-${target}${options?.cloudServer ? "-cloud" : ""}.${ext}`, blob.type || "application/octet-stream");
    const location = options?.cloudServer ? "，资源目录在工程的 .falx/deploy" : "";
    useConsoleStore.getState().push(`导出 ${target.toUpperCase()}${profLabel} 完成${location}`, "info");
  }

  async compileProjectShaders(): Promise<boolean> {
    const engine = this.engine;
    if (!engine) return false;
    if (isNative) {
      try { await engine.loadEditorShaders(); return true; }
      catch (err) {
        useConsoleStore.getState().push("Shader 热更新失败，保留原程序 · " + String(err), "error");
        return false;
      }
    }
    const state = this.getState();
    const customShaders = (state.assets || []).filter(
      (a) => a.kind === "ShaderLibrary" && !a.builtin
    );
    if (customShaders.length === 0) return false;
    try {
      const response = await fetch("/api/shaders/compile", {
        method: "POST",
        credentials: "same-origin",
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
    this.client?.drainPendingDeps();
  }
  redo(): void {
    this.reqEngine().call("editor_redo");
    this.client?.drainPendingDeps();
  }
  switchScene(sceneUid: string): void {
    this.reqEngine().call("editor_switch_scene", sceneUid);
    this.client?.drainPendingDeps();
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
    const engine = this.reqEngine();
    return engine.pick?.(x, y, aspect) ?? Number(engine.exports.editor_pick(x, y, aspect));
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
  setLightingPath(path: LightingPath): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(path));
    engine.call("editor_set_lighting_path");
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
    this.client?.drainPendingDeps();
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
    this.client?.drainPendingDeps();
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
    this.client?.drainPendingDeps();
  }
  setEntityAnimator(id: number, anim: unknown | null): void {
    const engine = this.reqEngine();
    engine.input(anim ? JSON.stringify(anim) : "");
    engine.call("editor_set_entity_animator", id);
    this.client?.drainPendingDeps();
  }

  async importAsset(folder: string, filename: string, bytes: Uint8Array): Promise<string> {
    return this.reqClient().importAsset(folder, filename, bytes);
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
  async moveAsset(uid: string, newRelPath: string): Promise<string> {
    return this.reqClient().moveAsset(uid, newRelPath);
  }
  async deleteAsset(uid: string, force: boolean): Promise<string[]> {
    return this.reqClient().deleteAsset(uid, force);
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
    this.client?.drainPendingDeps();
  }
  async inspectTexture(uid: string, platform: TexturePlatform, mipLevel: number): Promise<TextureInspection> {
    return this.reqClient().inspectTexture(uid, platform, mipLevel);
  }
  async updateTextureMeta(uid: string, _platform: string, meta: TextureMetaData): Promise<void> {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(meta));
    engine.call("editor_prepare_texture_meta_write", uid);
    const { path, content } = JSON.parse(engine.decoder.decode(engine.output())) as {
      path: string;
      content: string;
    };
    await this.reqClient().persistMetaAndHotSwap(uid, path, content);
  }
  async inspectModel(uid: string): Promise<ModelInspection> {
    return this.reqClient().inspectModel(uid);
  }
  async setModelVariant(modelUid: string, variant: number): Promise<void> {
    const engine = this.reqEngine();
    engine.call("editor_prepare_model_variant_write", modelUid, variant);
    const { path, content } = JSON.parse(engine.decoder.decode(engine.output()));
    await this.reqClient().persistMetaAndHotSwap(modelUid, path, content);
  }
  async overrideModelSlot(modelUid: string, slotKey: string, matUid: string): Promise<void> {
    const engine = this.reqEngine();
    engine.call("editor_prepare_model_slot_write", modelUid, slotKey, matUid);
    const { path, content } = JSON.parse(engine.decoder.decode(engine.output())) as {
      path: string;
      content: string;
    };
    await this.reqClient().persistMetaAndHotSwap(modelUid, path, content);
  }
  async extractModelSub(modelUid: string, subName: string, folder: string): Promise<string> {
    return this.reqClient().extractModelSub(modelUid, subName, folder);
  }
  loadPreviewAsset(uid: string) {
    return this.reqClient().loadPreviewAsset(uid);
  }
  openRig(meshes: [number, string][]) {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(meshes));
    engine.call("editor_rig_open");
    return JSON.parse(engine.decoder.decode(engine.output())) as import("./motion").RigInfo;
  }
  sampleRig(request: import("./motion").SampleRequest) {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(request));
    engine.call("editor_rig_sample");
    return JSON.parse(engine.decoder.decode(engine.output())) as import("./motion").PoseFrame;
  }
  activatePreview(
    kind: "scene" | "model" | "material" | "ui",
    uid = "",
    shape: "sphere" | "cube" = "sphere",
    animUid = ""
  ): void {
    this.reqEngine().call("editor_activate_preview", kind, uid, shape, animUid);
    this.client?.drainPendingDeps();
  }

  editComponentField(id: number, key: string, path: string[], value: unknown, binding?: number): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify({id,key,path,value,binding}));
    engine.call("editor_component_command");
    this.client?.drainPendingDeps();
  }

  changeComponent(id: number, key: string, value: Record<string, unknown> | null): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify({ id, key, value }));
    engine.call("editor_component_command");
    this.client?.drainPendingDeps();
  }

  moveEntity(id: number, parent: number, index: number): void {
    this.reqEngine().call("editor_move_entity", id, parent, index);
  }

  async playStart(): Promise<void> {
    const engine = this.reqEngine();
    let hotFiles: Record<string, string> = {};
    try {
      const resp = await fetch("/api/project/scripts", {
        credentials: "same-origin",
        cache: "no-store",
      });
      if (resp.ok) {
        const data = (await resp.json()) as { files?: Record<string, string> };
        if (data?.files) hotFiles = data.files;
      }
    } catch {
      // Ignore if running without /api/project/scripts; local cached files will be used.
    }
    engine.input(JSON.stringify({ hot_files: hotFiles }));
    engine.call("editor_play_start");
    this.client?.drainPendingDeps();
  }

  playPause(paused: boolean): void {
    this.reqEngine().call("editor_play_pause", paused);
  }

  playStop(): void {
    this.reqEngine().call("editor_play_stop");
  }

  getPlayState(): PlayStateSnapshot {
    const engine = this.engine;
    if (!engine) {
      return {
        active: false,
        status: "editing",
        fault: null,
        activeScene: null,
        uiCapturedPointer: false,
        uiCapturedKeyboard: false,
        stopRequested: false,
        newLogs: [],
        newErrors: [],
      };
    }
    engine.call("editor_play_state");
    return JSON.parse(engine.decoder.decode(engine.output())) as PlayStateSnapshot;
  }

  pushInput(events: EditorInputEvent | EditorInputEvent[]): void {
    const engine = this.engine;
    if (!engine) return;
    engine.input(JSON.stringify(events));
    engine.call("editor_push_input");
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

  async readEcsMonitor(enabled: boolean): Promise<EcsSnapshot | null> {
    const engine = this.engine;
    if (!engine) return null;
    let bytes: Uint8Array;
    if (engine.ecsMonitor) {
      bytes = await engine.ecsMonitor(enabled);
    } else {
      if (typeof engine.exports.editor_ecs_monitor !== "function") {
        throw new Error("当前编辑器未包含 ECS Monitor，请重新构建启用 Profiler 的编辑器。");
      }
      engine.call("editor_ecs_monitor", enabled);
      bytes = engine.output();
    }
    return bytes.length ? JSON.parse(engine.decoder.decode(bytes)) as EcsSnapshot : null;
  }

  readProfilerHudStats(): HudFrameStats | null {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_hud !== "function") return null;
    engine.call("engine_profiler_hud");
    const bytes = engine.output();
    if (bytes.byteLength === 0) return null;
    return decodeHudBinary(bytes);
  }

  startLocalProfiler(categoryMaskLo: number, categoryMaskHi: number): number {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_start !== "function") return 0;
    return Number(engine.exports.engine_profiler_start(categoryMaskLo >>> 0, categoryMaskHi >>> 0));
  }

  stopLocalProfiler(): void {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_stop !== "function") return;
    engine.call("engine_profiler_stop");
  }

  setLocalProfilerCategories(categoryMaskLo: number, categoryMaskHi: number): void {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_set_categories !== "function") return;
    engine.exports.engine_profiler_set_categories(categoryMaskLo >>> 0, categoryMaskHi >>> 0);
  }

  drainLocalProfilerChunks(): ArrayBuffer {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_drain !== "function") {
      return new ArrayBuffer(0);
    }
    engine.call("engine_profiler_drain");
    const bytes = engine.output();
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    return copy.buffer;
  }

  resetProfilerHud(): void {
    const engine = this.engine;
    if (!engine || typeof engine.exports.engine_profiler_reset_hud !== "function") return;
    engine.call("engine_profiler_reset_hud");
  }
}
