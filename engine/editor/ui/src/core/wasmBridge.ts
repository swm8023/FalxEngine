import { MapClient } from "./mapClient";
import { volumeCommand, type VolumeBridge, type VolumeRequest, type VolumeReplies } from "./volume";
import { createNativeEngine, isNative, nativeStatus } from "./nativeEngine";
import type { GraphReply, GraphRequest, GraphSource } from "./animationGraph";
import { savePendingGraphs } from "./animationDocuments";
import { textureSettingsPath } from "./textureSettings";
import type { EngineBridge, ExportBuildOptions, SingleShaderCompileResult } from "./engineBridge";
import type { EcsSnapshot } from "./ecsMonitor";
import type { ProjectAnalysisSummary, StreamingSnapshot } from "./streamingStore";
import {
  decodeHudBinary,
  type HudFrameStats,
} from "@/panels/profiler/profilerBinary";
import {
  EMPTY_STREAM_PROGRESS,
  ProjectClient,
  triggerDownload,
  type RuntimeHandle,
} from "./projectStorage";
import { fetchRootDocument, startPlaySession } from "./projectRequests";
import {
  decodeRenderGraphBinary,
  type RgCaptureMode,
  type RgSnapshot,
} from "./renderGraphBinary";
import type {
  CameraData,
  DebugViewMode,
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
import { buildVariantCompileTuple, hasCompiledVariant } from "./materialSchema";
import { download, DownloadError } from "../../../../launchers/web/host/download.js";
import { loadProjectShaders } from "./shaderDelivery";
import { useConsoleStore } from "./consoleStore";
import { useEditorStore } from "./editorStore";
import { markPhase, useStreamProgressStore } from "./streamProgressStore";
import { attachNavigation, useViewState } from "./navigation";
import { useViewportTools } from "./viewportTools";

interface HostEngineModule {
  createEngine: (
    canvas: HTMLCanvasElement,
    bindingsUrl: string,
    report: (msg: string, isErr?: boolean) => void,
    phase: (message: string) => void,
    signal: AbortSignal,
  ) => Promise<RuntimeHandle>;
}

export class EditorEngineBridge implements EngineBridge {
  readonly mode = isNative ? "native" as const : "wasm" as const;
  backendLabel = "WebGPU";
  private engine: RuntimeHandle | null = null;
  private client: ProjectClient | null = null;
  maps?: MapClient;
  private rescanRequest = 0;
  private volumePending: Promise<void> = Promise.resolve();
  private volumeChanged() {
    this.maps?.refresh();
    if (useEditorStore.getState().bridge === this) useEditorStore.getState().syncFromBridge();
  }

  private volumeRequest<T extends VolumeRequest>(request: T): Promise<VolumeReplies[T["op"]]> {
    const client = this.reqClient();
    const map = this.maps?.map;
    const task = this.volumePending.then(async () => {
      if (!map || map !== this.maps?.map || client !== this.client) throw Error("地图已切换");
      const result = await client.volume(request);
      if (request.op === "write" && !request.validate_only && "needs_repair" in result && !result.needs_repair)
        this.volumeChanged();
      return result;
    });
    if (request.op === "write") this.volumePending = task.then(() => {}, () => {});
    return task;
  }

  readonly volume: VolumeBridge = {
    request: request => this.volumeRequest(request),
    write: change => this.volumeRequest({ op: "write", ...change }),
    scene: async (scene, options) => {
      const engine = this.reqEngine();
      if (options?.cancelPreview) {
        volumeCommand(engine, { op: "cancel", path: scene.path });
      } else if (options?.commit === false) {
        // Drag feedback is local. The last value goes through full source
        // validation on commit, with a single history entry for the gesture.
        volumeCommand(engine, { op: "gesture", scene });
      } else {
        const { token } = volumeCommand<{ token: string }>(engine, { op: "context" });
        try {
          await this.volume.write({ scene });
          return;
        } catch (error) {
          if (this.engine === engine && this.maps && !this.maps.status().play)
            volumeCommand(engine, { op: "cancel", path: scene.path, token });
          this.volumeChanged();
          throw error;
        }
      }
      this.volumeChanged();
    },
    worlds: () => volumeCommand(this.reqEngine(), { op: "worlds" }),
    state: ({ world, instance } = { world: 1 }) => volumeCommand(this.reqEngine(), { op: "state", world, instance }),
    preview: (input, instance) => volumeCommand(this.reqEngine(), { ...input, op: "preview", world: 1, instance }),
    trace: query => volumeCommand(this.reqEngine(), { ...query, op: "trace" }),
    geometry: (paths, { world, instance } = { world: 1 }) =>
      volumeCommand(this.reqEngine(), { op: "geometry", paths, world, instance }),
    undo: () => { this.undo(); this.volumeChanged(); },
    redo: () => { this.redo(); this.volumeChanged(); },
  };
  private detachNavigation?: () => void;
  private watchTimer?: number;
  private lastWatchFingerprint = "";
  private lastEngineFingerprint = "";
  private lastWeslHashes: Record<string, string> = {};
  private watchBusy = false;
  private readonly lifetime = new AbortController();
  private shaderLoad?: AbortController;
  private pendingShaders = new Map<string, Uint8Array>();
  private shaderBaseReady = false;
  private surfaces: string[] = [];
  private inspected = new Map<string, number>();
  private installed = new Set<string>();
  private loading = new Map<string, AbortController>();
  private failed = new Set<string>();
  private requestedVariants = new Map<string, Set<string>>();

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
    const { signal } = this.lifetime;
    const stages = ["正在下载引擎", "内置 Shader", "正在连接工程"];
    const stage = (i: number, title = "") => {
      stages[i] = title;
      if (i === 0 && title && !isNative && !signal.aborted) markPhase("engine", "active", title);
      if (!isNative && !signal.aborted) {
        useStreamProgressStore.setState({ startup: (stages.filter(Boolean).join(" · ") || "正在装入内置 Shader") + "…" });
      }
    };
    markPhase("engine", "active", isNative ? "连接原生引擎" : stages[0]);
    markPhase("project", "active", stages[2]);
    stage(0, stages[0]);
    const engineReady = Promise.all([
      isNative ? createNativeEngine(canvas) :
      (import(/* @vite-ignore */ hostUrl) as Promise<HostEngineModule>).then((mod) =>
        mod.createEngine(canvas, "./editor-runtime.js", pushLog, msg => stage(0, msg), signal)
      ).then(value => { stage(0); return value; }),
      isNative ? undefined : download(shaderUrl, async r => new Uint8Array(await r.arrayBuffer()), {
        signal, onRetry: n => stage(1, `内置 Shader 重试 ${n}/3`),
      }).then(bytes => { stage(1); return bytes; }),
    ]).then(async ([engine, shaderBytes]) => {
      signal.throwIfAborted();
      if (isNative) {
        markPhase("project", "done");
      } else {
        stage(0, "正在装入内置 Shader");
        await engine.loadEditorShaders(shaderBytes);
        signal.throwIfAborted();
        stage(0);
      }
      markPhase("engine", "done", canvas.dataset.backend);
      return engine;
    });
    const [engine, bootstrapData] = await Promise.all([
      engineReady,
      fetchRootDocument(signal, (message, target) => {
        if (signal.aborted) return;
        if (target === "scene" && !useStreamProgressStore.getState().phases.scene) markPhase("project", "done");
        markPhase(target, "active", message);
        stage(2, message);
      })
        .then(data => {
          signal.throwIfAborted();
          markPhase("scene", "active", "文件已读取，等待挂载");
          stage(2);
          return data;
        }),
    ]);
    signal.throwIfAborted();
    stage(2, "正在解析工程与主场景");
    markPhase("scene", "active", isNative ? "读取并挂载主场景" : "挂载主场景");

    this.engine = engine;
    this.backendLabel = canvas.dataset.backend || "WebGPU";
    this.client = new ProjectClient(
      engine,
      canvas,
      (streamProgress) => useStreamProgressStore.getState().setProgress(streamProgress),
      (msg, level) => useConsoleStore.getState().push(msg, level),
      progress => {
        this.surfaces = progress.shader_uids ?? [];
        if (isNative && progress.shader_base_ready && !this.shaderBaseReady) {
          this.shaderBaseReady = true;
          this.installed = new Set(this.getShaderSchemas().shaders.map(s => s.uid));
          useEditorStore.getState().refreshShaderSchemas();
        }
        this.syncSurfaces();
      }
    );

    this.client.attachMap(bootstrapData);
    const maps = new MapClient(engine, bootstrapData, message => pushLog(message, true));
    const disposeMap = () => maps.dispose();
    signal.addEventListener("abort", disposeMap, {once:true});
    try {
      await maps.open();
      signal.throwIfAborted();
    } finally {
      signal.removeEventListener("abort", disposeMap);
    }
    this.maps = maps;
    if (engine.attached && maps.status().play) {
      const play = this.getPlayState();
      useEditorStore.setState({playStatus:play.status, playActiveScene:play.activeScene});
    }
    if (isNative) void this.compileProjectShaders();
    signal.throwIfAborted();
    markPhase("scene", "done", bootstrapData.editor_startup_scene);
    markPhase("frame", "active");
    useStreamProgressStore.getState().setProgress(this.client.progress);
    useEditorStore.setState({
      storageLabel: this.client.label,
      isReadOnly: this.client.readOnly,
    });

    this.detachNavigation = attachNavigation(canvas, engine);
    engine.begin?.();
    useEditorStore.getState().refreshShaderSchemas();
    if (!isNative) {
      void this.compileProjectShaders();
    }
    this.startShaderWatcher();
    pushLog("FalxEditor 就绪（异步资产流式加载中）", false);
  }

  private startShaderWatcher(): void {
    if (this.watchTimer) window.clearInterval(this.watchTimer);
    this.watchTimer = window.setInterval(() => {
      if (this.watchBusy || !this.engine) return;
      this.watchBusy = true;
      void this.pollShaderWatch().finally(() => {
        this.watchBusy = false;
      });
    }, 1500);
  }

  private async pollShaderWatch(): Promise<void> {
    try {
      const query = isNative ? "previous=" + encodeURIComponent(this.lastWatchFingerprint) : "summary=1";
      const resp = await fetch("/api/shaders/watch?" + query, { credentials: "same-origin", cache: "no-store" });
      if (!resp.ok) return;
      const data = (await resp.json()) as {
        fingerprint: string;
        engine_fingerprint?: string;
        project_revision: string;
        shaders: Array<{ uid: string; path: string; hash: string }>;
        wesl_hashes: Record<string, string>;
      };
      if (!this.lastWatchFingerprint) {
        this.lastWatchFingerprint = data.fingerprint;
        this.lastEngineFingerprint = data.engine_fingerprint ?? "";
        this.lastWeslHashes = data.wesl_hashes ?? {};
        return;
      }
      if (data.fingerprint === this.lastWatchFingerprint) return;
      if (!isNative) {
        this.lastWatchFingerprint = data.fingerprint;
        this.lastEngineFingerprint = data.engine_fingerprint ?? this.lastEngineFingerprint;
        await this.compileProjectShaders();
        return;
      }
      const engineChanged =
        Boolean(data.engine_fingerprint) &&
        data.engine_fingerprint !== this.lastEngineFingerprint;
      const changedFiles = Object.entries(data.wesl_hashes ?? {})
        .filter(([p, h]) => this.lastWeslHashes[p] !== h)
        .map(([p]) => p);
      this.lastWatchFingerprint = data.fingerprint;
      if (data.engine_fingerprint) {
        this.lastEngineFingerprint = data.engine_fingerprint;
      }
      this.lastWeslHashes = data.wesl_hashes ?? {};
      if (engineChanged) {
        await this.compileProjectShaders();
        return;
      }
      if (changedFiles.length === 0) return;

      // Determine affected shaders (matching manifest or same directory `.wesl`; fallback to all custom shaders).
      const affected = data.shaders.filter((s) => {
        const dir = s.path.includes("/") ? s.path.slice(0, s.path.lastIndexOf("/") + 1) : "";
        return changedFiles.some((f) => f === s.path || (dir && f.startsWith(dir)));
      });
      const targets = affected.length > 0 ? affected : data.shaders;
      const active = this.activeSurfaces();
      for (const sh of targets) {
        if (active.has(sh.uid)) await this.compileSingleShader(sh.uid);
        else this.installed.delete(sh.uid);
      }
    } catch {
      // Ignore transient poll errors while server restarts.
    }
  }

  dispose(): void {
    this.lifetime.abort();
    this.shaderLoad?.abort();
    this.pendingShaders.clear();
    for (const load of this.loading.values()) load.abort();
    this.loading.clear();
    if (this.watchTimer) {
      window.clearInterval(this.watchTimer);
      this.watchTimer = undefined;
    }
    this.maps?.dispose();
    this.maps = undefined;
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
    const tx = this.maps?.attachedSession();
    if (this.maps && tx) {
      const entity = this.maps.selectedEntity;
      return { ...state, dirty: tx.dirty || state.dirty, undo: !tx.play && tx.undo, redo: !tx.play && tx.redo,
        sunCascades: tx.sunCascades,
        activeScene: tx.map, scene: { uid:tx.map, name:state.assets.find(a => a.uid === tx.map)?.packagePath ?? tx.map, entities: entity ? [entity] : [] } };
    }
    return { ...state, lightingPath: state.lightingPath ?? "deferred" };
  }

  async saveProject(): Promise<void> {
    await this.volumePending;
    const client = this.reqClient();
    await savePendingGraphs(this);
    // New materials and imported definitions must exist before the Map cook.
    await client.saveFiles();
    if (this.maps) {
      this.maps.rebase(client.projectRevision);
      await this.maps.save();
      client.projectRevision = this.maps.status().revision;
    }
  }

  readAssetDocument(uid: string) {
    return this.reqClient().readDocument(uid);
  }

  async readModelDefinition(uid: string) {
    const maps = this.maps;
    if (!maps) throw new Error("请先载入地图");
    await this.reqClient().readDocument(uid, true);
    if (maps !== this.maps) throw new Error("工程已切换");
    return maps.command<import("./types").ModelDocument>("model", {uid});
  }
  async writeModelDefinition(doc: import("./types").ModelDocument) {
    const maps = this.maps;
    if (!maps || !doc.hash) throw new Error("请重新读取模型定义");
    const map = maps.map;
    const client = this.reqClient();
    const status = maps.status();
    if (status.play || this.getState().dirty) throw new Error("请先停止 Play 并保存工程与地图修改");
    const { path, content } = maps.command<{path:string;content:string}>("encode_model", {model:doc.model});
    await client.persistMetaAndHotSwap(null, path, content, doc.hash);
    if (maps !== this.maps || maps.map !== map || maps.status().play || this.getState().dirty)
      throw new Error("模型定义已写入，保留了当前编辑状态。请保存修改后重新打开地图");
    const previous = maps.tree.selected?.key;
    maps.rebase(client.projectRevision);
    await maps.open(map, false);
    if (previous) maps.select(previous);
  }

  queryAssets(folder: string, search?: string, kind?: string) {
    return this.reqClient().catalog(folder, search, kind);
  }

  async rescanProject(): Promise<void> {
    const client = this.reqClient();
    const maps = this.maps;
    if (maps) {
      const request = ++this.rescanRequest;
      await this.volumePending;
      const before = this.getState();
      if (before.dirty) throw new Error("存在本地修改，请先保存或撤销");
      const response = await fetch("/api/project/rescan", { method:"POST", cache:"no-store" });
      if (!response.ok) throw new Error(await response.text());
      const data = await fetchRootDocument(this.lifetime.signal);
      if (maps !== this.maps || client !== this.client || data.project_id !== this.reqEngine().projectId)
        throw new Error("工程已切换，请重新连接");
      const current = this.getState();
      if (request !== this.rescanRequest || current.sunCascades?.token !== before.sunCascades?.token)
        throw new Error("地图或渲染设置已更新，请重新扫描");
      if (current.dirty) throw new Error("存在本地修改，请先保存或撤销");
      await maps.open(maps.map, false, data);
      if (maps !== this.maps || client !== this.client) throw new Error("工程已切换，请重新连接");
      client.attachMap(data, false);
    } else throw new Error("地图会话尚未就绪");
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

  // The material inspector holds only its selected shader. Listing available
  // programs must not compile them or keep the previous selection active.
  retainSurfaceShader(uid: string) {
    this.inspected.set(uid, (this.inspected.get(uid) ?? 0) + 1);
    this.syncSurfaces();
    return () => {
      const refs = (this.inspected.get(uid) ?? 1) - 1;
      if (refs) this.inspected.set(uid, refs);
      else this.inspected.delete(uid);
      this.syncSurfaces();
    };
  }

  private activeSurfaces() {
    return new Set([...this.surfaces, ...this.inspected.keys()]);
  }

  private syncSurfaces() {
    if (!this.shaderBaseReady || this.lifetime.signal.aborted) return;
    const active = this.activeSurfaces();
    let changed = false;
    for (const [uid, request] of this.loading) {
      if (!active.has(uid)) {
        request.abort();
        this.loading.delete(uid);
        changed = true;
      }
    }
    for (const uid of this.failed) {
      if (!active.has(uid)) {
        this.failed.delete(uid);
        changed = true;
      }
    }
    for (const uid of active) {
      if (this.installed.has(uid) || this.loading.has(uid) || this.failed.has(uid)) continue;
      const request = new AbortController();
      this.loading.set(uid, request);
      changed = true;
      void this.loadSingleShader(uid, request.signal).then(result => {
        if (request.signal.aborted) return;
        this.loading.delete(uid);
        if (!result.ok) this.failed.add(uid);
        this.reportSurfaces();
      });
    }
    if (changed) this.reportSurfaces();
  }

  private reportSurfaces() {
    this.client?.setShaderStatus(this.loading.size
      ? { message: `正在加载材质 Shader · ${this.loading.size}`, failed: false }
      : this.failed.size ? { message: `材质 Shader 加载失败 · ${this.failed.size}`, failed: true } : null);
  }

  async compileProjectShaders(): Promise<boolean> {
    const engine = this.engine;
    if (!engine) return false;
    this.shaderBaseReady = false;
    for (const request of this.loading.values()) request.abort();
    this.loading.clear();
    this.failed.clear();
    if (isNative) {
      try {
        this.client?.setShaderStatus({ message: "正在装入工程 Shader", failed: false });
        await engine.loadEditorShaders();
        if (this.lifetime.signal.aborted) return false;
        this.client?.setShaderStatus(null);
        this.shaderBaseReady = true;
        this.installed = new Set(this.getShaderSchemas().shaders.map(s => s.uid));
        useEditorStore.getState().refreshShaderSchemas();
        this.syncSurfaces();
        return true;
      } catch (err) {
        if (this.lifetime.signal.aborted) return false;
        this.client?.setShaderStatus({ message: "Shader 热更新失败", failed: true });
        useConsoleStore.getState().push("Shader 热更新失败，保留原程序 · " + String(err), "error");
        return false;
      }
    }
    this.shaderLoad?.abort();
    const controller = this.shaderLoad = new AbortController();
    const log = useConsoleStore.getState().push;
    const report = (message: string, retry = false) => {
      if (controller.signal.aborted) return;
      this.client?.setShaderStatus({ message, failed: false });
      if (retry) log(message, "warn");
    };
    try {
      const result = await loadProjectShaders(
        engine, controller.signal, report, this.pendingShaders, undefined, [...this.activeSurfaces()],
      );
      if (controller.signal.aborted) return false;
      this.shaderBaseReady = true;
      this.installed = new Set(result.installed);
      useEditorStore.getState().refreshShaderSchemas();
      this.client?.setShaderStatus(null);
      this.syncSurfaces();
      log(`工程 Shader 已装入 · 共 ${result.total} 个，编译 ${result.compiled} 个，下载 ${result.downloaded} 个`, "info");
      return true;
    } catch (err) {
      if (controller.signal.aborted) return false;
      const detail = (err as Error).message;
      const message = err instanceof DownloadError && err.status === 422
        ? "工程 Shader 编译失败" : "工程 Shader 加载失败";
      log(`${message}，保留当前渲染程序 · ${detail}`, "warn");
      this.client?.setShaderStatus({ message, failed: true });
      return false;
    }
  }

  compileSingleShader(
    uid: string,
    extraVariants?: Record<string, VariantValue>,
  ): Promise<SingleShaderCompileResult> {
    return this.loadSingleShader(uid, this.lifetime.signal, extraVariants);
  }

  async ensureMaterialVariant(
    shaderUid: string,
    effectiveKeywords: Record<string, VariantValue>,
    renderState?: MaterialRenderState,
  ): Promise<void> {
    if (!this.engine || !this.shaderBaseReady) return;
    const schemas = this.getShaderSchemas();
    const shader = schemas.shaders.find((s) => s.uid === shaderUid);
    if (!shader || hasCompiledVariant(shader, effectiveKeywords, renderState)) return;
    const tuple = buildVariantCompileTuple(shader, effectiveKeywords, renderState);
    const key = JSON.stringify(tuple);
    let seen = this.requestedVariants.get(shaderUid);
    if (!seen) {
      seen = new Set();
      this.requestedVariants.set(shaderUid, seen);
    }
    if (seen.has(key)) return;
    seen.add(key);
    const result = await this.compileSingleShader(shaderUid, tuple);
    if (!result.ok) {
      // Allow retry if user edits the shader later.
      seen.delete(key);
    }
  }

  private async loadSingleShader(
    uid: string,
    signal: AbortSignal,
    extraVariants?: Record<string, VariantValue>,
  ): Promise<SingleShaderCompileResult> {
    const engine = this.reqEngine();
    const store = useEditorStore.getState();
    const log = useConsoleStore.getState().push;
    const variantsJson =
      extraVariants && Object.keys(extraVariants).length > 0
        ? JSON.stringify(extraVariants)
        : undefined;
    try {
      let stats: { compileMs?: number; variants?: number } = {};
      if (isNative && engine.patchEditorShader) {
        await engine.patchEditorShader(uid, variantsJson);
      } else {
        const { compileMs, variants } = await loadProjectShaders(
          engine,
          signal,
          (msg, retry) => { if (retry) log(msg, "warn"); },
          new Map(),
          uid,
          [],
          variantsJson,
        );
        stats = { compileMs, variants };
      }
      signal.throwIfAborted();
      this.installed.add(uid);
      this.failed.delete(uid);
      store.clearShaderError(uid);
      store.refreshShaderSchemas();
      log(`已增量热更新 Shader ${uid.slice(0, 8)}`, "info");
      return { ok: true, ...stats };
    } catch (err) {
      const raw = (err as Error).message || String(err);
      let path = uid;
      let fallback = "default_material";
      let diagnostic: ShaderCompileDiagnostic = { file: uid, line: 1, column: 1, message: raw };
      try {
        const parsed = JSON.parse(raw);
        if (parsed.diagnostic) {
          path = parsed.path || uid;
          fallback = parsed.fallback || fallback;
          diagnostic = parsed.diagnostic;
        }
      } catch {
        // Network and engine errors are plain text.
      }
      if (signal.aborted) return { ok: false, uid, path, fallback, diagnostic };
      store.setShaderError({ uid, path, fallback, diagnostic, timestamp: Date.now() });
      log(`Shader 热更新失败 ${diagnostic.file}:${diagnostic.line}:${diagnostic.column} · ${diagnostic.message}`, "error");
      return { ok: false, uid, path, fallback, diagnostic };
    }
  }

  getShaderSchemas(): ShaderLibrarySchemaSnapshot {
    const engine = this.engine;
    if (!engine) return { blob_count: 0, shaders: [] };
    engine.call("editor_get_shader_schemas");
    const raw = engine.output();
    if (!raw.length) return { blob_count: 0, shaders: [] };
    return JSON.parse(engine.decoder.decode(raw)) as ShaderLibrarySchemaSnapshot;
  }

  async inspectShader(uid: string): Promise<ShaderInspectionPayload> {
    const target = isNative ? (nativeStatus()?.target ?? "dx12") : "web";
    const resp = await fetch(`/api/shaders/${encodeURIComponent(uid)}/inspect?target=${target}`, {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (resp.status === 422) {
      const errPayload = (await resp.json()) as {
        uid: string;
        path: string;
        fallback: string;
        diagnostic: ShaderCompileDiagnostic;
      };
      useEditorStore.getState().setShaderError({
        uid: errPayload.uid || uid,
        path: errPayload.path || uid,
        fallback: errPayload.fallback || "default_material",
        diagnostic: errPayload.diagnostic,
        timestamp: Date.now(),
      });
      throw new Error(
        `${errPayload.diagnostic.file}:${errPayload.diagnostic.line}:${errPayload.diagnostic.column} ${errPayload.diagnostic.message}`
      );
    }
    if (!resp.ok) {
      throw new Error((await resp.text()) || `Shader 检查失败 HTTP ${resp.status}`);
    }
    const payload = (await resp.json()) as ShaderInspectionPayload;
    useEditorStore.getState().clearShaderError(uid);
    return payload;
  }

  setDebugViewMode(mode: DebugViewMode): void {
    this.reqEngine().call("editor_set_debug_view_mode", mode);
  }

  getDebugViewMode(): DebugViewMode {
    const engine = this.engine;
    if (!engine) return "lit";
    const mode = engine.exports.editor_get_debug_view_mode?.();
    return (typeof mode === "string" ? mode : "lit") as DebugViewMode;
  }

  undo(): void {
    this.reqEngine().call("editor_undo");
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }
  redo(): void {
    this.reqEngine().call("editor_redo");
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }
  switchScene(sceneUid: string) {
    if (this.maps) {
      const state = this.reqEngine().state();
      const record = state.assets?.find(asset => asset.uid === sceneUid);
      if (record && state.pendingWrites?.includes(record.sourceFile)) {
        throw new Error("请先保存新场景，再打开地图");
      }
      this.maps.rebase(this.reqClient().projectRevision);
      return this.maps.open(sceneUid, false);
    }
    throw new Error("地图会话尚未就绪");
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
    this.maps?.refresh();
  }
  focusEntity(id: number, aspect: number): void {
    try {
      const node = this.maps?.tree.get(String(id));
      if (this.maps && node?.bounds && !node.live) this.maps.focus(node.key);
      else this.reqEngine().call("editor_focus_entity", id, aspect);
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
    const engine = this.reqEngine();
    engine.call("editor_add_entity", kind, parentId, assetUid);
    if (this.maps) {
      const id = Number(engine.decoder.decode(engine.output()));
      this.maps.refresh();
      if (id) useEditorStore.getState().selectEntity(id);
    }
    this.client?.drainPendingDeps();
  }
  deleteEntity(id: number): void {
    this.reqEngine().call("editor_delete_entity", id);
    this.maps?.refresh();
  }
  duplicateEntity(id: number): number {
    const engine = this.reqEngine();
    engine.call("editor_duplicate_entity", id);
    const created = Number(engine.decoder.decode(engine.output())) || 0;
    this.maps?.refresh();
    return created;
  }
  reparentEntity(id: number, parentId: number): void {
    this.reqEngine().call("editor_reparent_entity", id, parentId);
    this.maps?.refresh();
  }
  renameEntity(id: number, name: string): void {
    this.reqEngine().call("editor_rename_entity", id, name);
    this.maps?.refresh();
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
    this.maps?.refresh();
  }
  setVisibility(id: number, visible: boolean): void {
    this.reqEngine().call("editor_set_visibility", id, visible);
    this.maps?.refresh();
  }
  setEntityMaterial(id: number, slot: number, matUid: string): void {
    this.reqEngine().call("editor_set_entity_material", id, slot, matUid);
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }
  setEntityShadows(id: number, cast: boolean, receive: boolean): void {
    this.reqEngine().call("editor_set_entity_shadows", id, cast, receive);
    this.maps?.refresh();
  }
  setReflectionPlane(id: number, plane: [number, number, number, number] | null): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(plane));
    engine.call("editor_set_reflection_plane", id);
    this.maps?.refresh();
  }
  setEntityLight(id: number, light: unknown): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(light));
    engine.call("editor_set_entity_light", id);
    this.maps?.refresh();
  }
  setEntityEnvironment(id: number, env: unknown): void {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(env));
    engine.call("editor_set_entity_environment", id);
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }
  setEntityAnimator(id: number, anim: unknown | null): void {
    const engine = this.reqEngine();
    engine.input(anim ? JSON.stringify(anim) : "");
    engine.call("editor_set_entity_animator", id);
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }

  async importAsset(folder: string, filename: string, bytes: Uint8Array): Promise<string> {
    return this.reqClient().importAsset(folder, filename, bytes);
  }
  createMaterial(folder: string, name: string): string {
    const engine = this.reqEngine();
    engine.call("editor_create_material", folder, name);
    const uid = engine.decoder.decode(engine.output());
    this.maps?.refresh();
    return uid;
  }
  createMaterialInstance(folder: string, name: string, parentUid: string): string {
    const engine = this.reqEngine();
    engine.call("editor_create_material_instance", folder, name, parentUid);
    const uid = engine.decoder.decode(engine.output());
    this.maps?.refresh();
    return uid;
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
  async saveTextureSettings(content: string): Promise<void> {
    await this.reqClient().persistMetaAndHotSwap(null, textureSettingsPath, content);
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

  getMaterial(uid: string): MaterialTomlV2 {
    const engine = this.reqEngine();
    engine.call("editor_get_material", uid);
    return JSON.parse(engine.decoder.decode(engine.output())) as MaterialTomlV2;
  }
  inspectMaterial(uid: string): MaterialInspectionV2 {
    const engine = this.reqEngine();
    engine.call("editor_inspect_material", uid);
    return JSON.parse(engine.decoder.decode(engine.output())) as MaterialInspectionV2;
  }
  updateMaterial(
    uid: string,
    mat: MaterialTomlV2 | null,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    const engine = this.reqEngine();
    if (options && (options.commit === false || options.cancelPreview)) {
      engine.input(
        JSON.stringify({
          material: mat,
          commit: options.commit ?? true,
          cancel_preview: Boolean(options.cancelPreview),
        })
      );
    } else if (mat) {
      engine.input(JSON.stringify(mat));
    } else {
      return;
    }
    engine.call("editor_update_material", uid);
    if (!options || options.commit !== false || options.cancelPreview) {
      this.maps?.refresh();
    }
    this.client?.drainPendingDeps();
  }
  async cleanGhostTextures(uid: string, activeSlots: string[]): Promise<string[]> {
    const engine = this.reqEngine();
    engine.input(JSON.stringify({ active_slots: activeSlots }));
    engine.call("editor_clean_ghost_textures", uid);
    const { removed } = JSON.parse(engine.decoder.decode(engine.output())) as { removed: string[] };
    this.maps?.refresh();
    this.client?.drainPendingDeps();
    return removed;
  }
  async fixTextureSrgb(uid: string, expectSrgb: boolean): Promise<void> {
    const engine = this.reqEngine();
    engine.call("editor_fix_texture_srgb", uid, expectSrgb);
    const { meta_path, meta_content } = JSON.parse(engine.decoder.decode(engine.output())) as {
      meta_path: string;
      meta_content: string;
    };
    await this.reqClient().persistMetaAndHotSwap(uid, meta_path, meta_content);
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
  animationGraph<R extends GraphRequest>(request: R): GraphReply[R["op"]] {
    const engine = this.reqEngine();
    engine.input(JSON.stringify(request));
    engine.call("editor_animation_graph");
    return JSON.parse(engine.decoder.decode(engine.output()));
  }
  async saveAnimationGraph(source: GraphSource): Promise<string> {
    const client = this.reqClient();
    const { path, content } = this.animationGraph({ op: "write", source });
    await client.persistMetaAndHotSwap(source.uid, path, content);
    this.maps?.rebase(client.projectRevision);
    return path;
  }
  inspectAnimationCompression(
    clipUid: string,
    tier?: import("@/panels/animation/AnimationToolsPanel").CompressionTier
  ) {
    return this.reqClient().inspectAnimationCompression(clipUid, tier, false);
  }
  setAnimationCompressionTier(
    clipUid: string,
    tier: import("@/panels/animation/AnimationToolsPanel").CompressionTier
  ) {
    return this.reqClient().inspectAnimationCompression(clipUid, tier, true);
  }
  runAnimationRetarget(request: import("@/panels/animation/AnimationToolsPanel").RetargetRequest) {
    return this.reqClient().runAnimationRetarget(request);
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

  editComponentField(
    id: number,
    key: string,
    path: string[],
    value: unknown,
    binding?: number,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    const engine = this.reqEngine();
    engine.input(
      JSON.stringify({
        id,
        key,
        path,
        value,
        binding,
        ...(options?.commit === false ? { commit: false } : {}),
        ...(options?.cancelPreview ? { cancel_preview: true } : {}),
      })
    );
    engine.call("editor_component_command");
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }

  changeComponent(
    id: number,
    key: string,
    value: Record<string, unknown> | null,
    options?: { commit?: boolean; cancelPreview?: boolean }
  ): void {
    const engine = this.reqEngine();
    engine.input(
      JSON.stringify({
        id,
        key,
        value,
        ...(options?.commit === false ? { commit: false } : {}),
        ...(options?.cancelPreview ? { cancel_preview: true } : {}),
      })
    );
    engine.call("editor_component_command");
    this.maps?.refresh();
    this.client?.drainPendingDeps();
  }

  moveEntity(id: number, parent: number, index: number): void {
    this.reqEngine().call("editor_move_entity", id, parent, index);
    this.maps?.refresh();
  }

  async playStart(signal: AbortSignal): Promise<void> {
    await this.volumePending;
    const active = AbortSignal.any([signal, this.lifetime.signal]);
    if (!this.maps) throw new Error("请先载入地图");
    this.maps.rebase(this.reqClient().projectRevision);
    await startPlaySession(this.reqEngine(), active);
    return this.maps.startPlay(active);
  }

  playPause(paused: boolean): void {
    this.reqEngine().call("editor_play_pause", paused);
  }

  playStop(): void {
    if (this.maps) return this.maps.stopPlay();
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
    if (engine.pushInput) {
      engine.pushInput(events);
      return;
    }
    engine.input(JSON.stringify(events));
    engine.call("editor_push_input");
  }

  takePlayWindowCommands(): PlayWindowCommand[] {
    const engine = this.engine;
    if (!engine || typeof engine.exports.editor_take_play_window_commands !== "function") {
      return [];
    }
    engine.call("editor_take_play_window_commands");
    return JSON.parse(engine.decoder.decode(engine.output())) as PlayWindowCommand[];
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
    const sample = decodeHudBinary(bytes);
    // Reuse the viewport's existing HUD sample. No extra GPU queries.
    if (sample?.valid && sample.drawCalls > 0 && useStreamProgressStore.getState().phases.frame?.status === "active") {
      markPhase("frame", "done", "#" + sample.frameId);
    }
    return sample;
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

  getStreamingSnapshot(): StreamingSnapshot | null {
    const engine = this.engine;
    if (!engine) return null;
    try {
      engine.call("editor_streaming_snapshot");
      const bytes = engine.output();
      if (bytes.byteLength === 0) return null;
      return JSON.parse(engine.decoder.decode(bytes)) as StreamingSnapshot;
    } catch {
      return null;
    }
  }

  setStreamingMode(cameraEnabled: boolean, loadAll: boolean, radiusScale: number): void {
    const engine = this.engine;
    if (!engine) return;
    engine.call("editor_streaming_set_mode", cameraEnabled, loadAll, radiusScale);
  }

  requestStreaming(path: string, action: string): void {
    this.engine?.call("editor_streaming_request", path, action);
  }

  pinStreamingCell(cellId: number, pin: boolean): void {
    const engine = this.engine;
    if (!engine) return;
    engine.call("editor_streaming_pin_cell", cellId, pin);
  }

  unloadStreamingCell(cellId: number): void {
    const engine = this.engine;
    if (!engine) return;
    engine.call("editor_streaming_unload_cell", cellId);
  }

  setStreamingDataLayer(name: string, active: boolean): void {
    const engine = this.engine;
    if (!engine) return;
    engine.call("editor_streaming_set_data_layer", name, active);
  }

  evictUnusedAssets(): number {
    const engine = this.engine;
    if (!engine) return 0;
    engine.call("editor_streaming_evict_unused");
    const text = engine.decoder.decode(engine.output());
    return Number.parseInt(text, 10) || 0;
  }

  async analyzeProject(platform: ExportPlatform = "web"): Promise<ProjectAnalysisSummary> {
    return this.reqClient().analyzeProject(platform);
  }
}
