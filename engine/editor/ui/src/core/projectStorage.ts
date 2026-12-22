import { EMPTY_STREAM_PROGRESS } from "./streamProgressStore";
import type {
  AssetRecord,
  ModelInspection,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
} from "./types";

export { EMPTY_STREAM_PROGRESS };

interface HostZstdPoolModule {
  isZstdFrame: (bytes: Uint8Array) => boolean;
  getSharedZstdPool: () => {
    prewarm?: () => void;
    decode: (bytes: Uint8Array, signal?: AbortSignal) => Promise<Uint8Array>;
  };
}

let zstdPoolModulePromise: Promise<HostZstdPoolModule | null> | null = null;

function loadZstdPoolModule(): Promise<HostZstdPoolModule | null> {
  if (!zstdPoolModulePromise) {
    const url = new URL("./zstd-pool.js", window.location.href).href;
    zstdPoolModulePromise = (import(/* @vite-ignore */ url) as Promise<HostZstdPoolModule>).catch(
      () => null
    );
  }
  return zstdPoolModulePromise;
}

export function preloadZstdWorkerPool(): void {
  void loadZstdPoolModule().then((mod) => mod?.getSharedZstdPool().prewarm?.());
}

function isZstdMagic(bytes: Uint8Array): boolean {
  if (bytes.byteLength < 4) return false;
  // Falx FLXZ0001 zstd container envelope
  if (
    bytes.byteLength >= 16 &&
    bytes[0] === 0x46 &&
    bytes[1] === 0x4c &&
    bytes[2] === 0x58 &&
    bytes[3] === 0x5a &&
    bytes[4] === 0x30 &&
    bytes[5] === 0x30 &&
    bytes[6] === 0x30 &&
    bytes[7] === 0x31
  ) {
    return true;
  }
  return (
    bytes[0] === 0x28 &&
    bytes[1] === 0xb5 &&
    bytes[2] === 0x2f &&
    bytes[3] === 0xfd
  );
}

async function decodeStreamBytes(bytes: Uint8Array, signal: AbortSignal): Promise<Uint8Array> {
  if (!isZstdMagic(bytes)) return bytes;
  const mod = await loadZstdPoolModule();
  if (!mod) return bytes;
  return mod.getSharedZstdPool().decode(bytes, signal);
}

export interface RuntimeHandle {
  platform?: "pc" | "web";
  projectId?: string;
  attached?: boolean;
  nativeStream?: {
    open: (rescan: boolean) => Promise<{ data: BootstrapResponse; progress: StreamProgress & { warning?: string } }>;
    preview: (uid: string, platform: TexturePlatform, retain: boolean) => Promise<void>;
    report?: (progress: StreamProgress) => void;
  };
  begin?: () => void;
  pick?: (x: number, y: number, aspect: number) => Promise<number>;
  camera: () => { eye: [number, number, number]; lookAt: [number, number, number] };
  exports: Record<string, (...args: unknown[]) => unknown>;
  call: (name: string, ...args: unknown[]) => number;
  input: (value: string | Uint8Array) => void;
  output: () => Uint8Array;
  decoder: TextDecoder;
  state: () => {
    name: string;
    assets?: AssetRecord[];
    pendingWrites?: string[];
    pendingDeletes?: string[];
  };
  loadEditorShaders: (urlOrBytes?: string | Uint8Array) => Promise<void>;
  dispose: () => void;
}

export interface BootstrapResponse {
  project_id?: string;
  file_hashes?: Record<string, string>;
  name: string;
  engine_version: string;
  entry_scene: string;
  read_only: boolean;
  project_label: string;
  registry: unknown;
  files: Record<string, string>;
}

interface SaveFilesResponse {
  file_hashes?: Record<string, string>;
  ok: boolean;
  invalidated_uids: string[];
  registry: unknown;
}

interface ImportAssetResponse {
  uid: string;
  record: { meta_file?: string | null };
  meta_hash?: string;
  meta_text?: string | null;
  registry: unknown;
}

interface MoveAssetResponse {
  file_hashes?: Record<string, string>;
  uid: string;
  package_path: string;
  registry: unknown;
  files: Record<string, string>;
}

interface DeleteAssetResponse {
  file_hashes?: Record<string, string>;
  deleted: boolean;
  referencers: string[];
  registry?: unknown;
  files?: Record<string, string>;
}

interface ExtractSubResponse {
  file_hashes?: Record<string, string>;
  uid: string;
  registry: unknown;
  files: Record<string, string>;
}

const MAX_STREAM_CONCURRENCY = 24;
const PROGRESS_THROTTLE_MS = 100;

export function triggerDownload(data: BlobPart, name: string, type = "application/octet-stream"): void {
  const blob = data instanceof Blob ? data : new Blob([data], { type });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function kindPriority(kind: string | undefined): number {
  if (kind === "Scene") return 0;
  if (kind === "Material") return 1;
  if (kind === "Ibl" || kind === "Mesh" || kind === "AnimationClip") return 2;
  if (kind === "Texture") return 3;
  return 2;
}

interface StreamRequest {
  uid: string;
  platform: TexturePlatform;
  priority: number;
  retainPreview: boolean;
  controller: AbortController;
  ready: Promise<void>;
  resolve: () => void;
  reject: (reason: unknown) => void;
}

/**
 * Backend-hosted single-project client + bounded-concurrency async UID `.fcook` streamer.
 * Never reads raw source images/models or `.falx/manifest.json`; all runtime assets arrive via
 * `GET /.falx/cache/<platform>/<uid>.fcook`.
 */
export class ProjectClient {
  label = "连接后端…";
  readOnly = false;
  progress: StreamProgress = { ...EMPTY_STREAM_PROGRESS };

  private get platform() { return this.engine.platform ?? "web"; }
  private hashes?: Record<string, string>;
  private get hashKey() { return "falx.base." + this.engine.projectId; }
  private track(data: BootstrapResponse, resume = false) {
    if (!this.engine.projectId) return;
    if (data.project_id !== this.engine.projectId || !data.file_hashes) throw new Error("工程身份或版本不匹配，请重新连接");
    const previous = resume && sessionStorage.getItem(this.hashKey);
    this.hashes = previous ? JSON.parse(previous) : data.file_hashes;
    sessionStorage.setItem(this.hashKey, JSON.stringify(this.hashes));
  }
  private acknowledge(saved: Pick<SaveFilesResponse, "file_hashes">, deleted: string[] = []) {
    if (!this.hashes) return;
    Object.assign(this.hashes, saved.file_hashes);
    deleted.forEach((path) => delete this.hashes![path]);
    sessionStorage.setItem(this.hashKey, JSON.stringify(this.hashes));
  }
  private queue: StreamRequest[] = [];
  private requests = new Map<string, StreamRequest>();
  private loadedSet = new Set<string>();
  private failedSet = new Set<string>();
  private kindByUid = new Map<string, string>();
  private disposed = false;
  private lastProgressEmitAt = 0;
  private progressTimer: ReturnType<typeof setTimeout> | null = null;
  private lastReportedSettled = true;

  constructor(
    private readonly engine: RuntimeHandle,
    private readonly canvas: HTMLCanvasElement,
    private readonly onProgress: (p: StreamProgress) => void,
    private readonly onLog: (msg: string, level: "info" | "warn" | "error") => void
  ) {
    if (engine.nativeStream) engine.nativeStream.report = (progress) => this.reportNative(progress);
  }

  private reportNative(progress: StreamProgress) {
    if (this.disposed) return;
    this.progress = progress;
    this.canvas.dataset.pendingAssets = String(progress.loading + progress.queued);
    this.canvas.dataset.assetsSettled = String(progress.settled);
    const now = performance.now();
    if (progress.settled !== this.lastReportedSettled || progress.settled || now - this.lastProgressEmitAt >= PROGRESS_THROTTLE_MS) {
      this.lastReportedSettled = progress.settled;
      this.lastProgressEmitAt = now;
      this.onProgress(progress);
    }
  }

  private async openNative(rescan: boolean) {
    const { data, progress } = await this.engine.nativeStream!.open(rescan);
    this.track(data, !rescan && this.engine.attached);
    this.label = data.project_label || `后端工程 · ${data.name}`;
    this.readOnly = Boolean(data.read_only);
    if (progress.warning) this.onLog(progress.warning, "warn");
    this.reportNative(progress);
    return data;
  }

  dispose(): void {
    if (this.engine.nativeStream) this.engine.nativeStream.report = undefined;
    this.disposed = true;
    this.clearProgressTimer();
    this.cancelStream();
  }

  private clearProgressTimer(): void {
    if (this.progressTimer !== null) {
      clearTimeout(this.progressTimer);
      this.progressTimer = null;
    }
  }

  private cancelStream(): void {
    for (const req of this.requests.values()) this.cancelRequest(req);
    this.queue = [];
    this.loadedSet.clear();
    this.failedSet.clear();
    this.emitProgress(true);
  }

  private refreshKindMap(): void {
    this.kindByUid.clear();
    const state = this.engine.state();
    for (const asset of state.assets || []) {
      this.kindByUid.set(asset.uid, asset.kind);
    }
  }

  private emitProgress(immediate = false): void {
    const queued = this.queue.length;
    const loading = this.requests.size - queued;
    const loaded = this.loadedSet.size;
    const failed = this.failedSet.size;
    const settled = queued === 0 && loading === 0;
    this.progress = { queued, loading, loaded, failed, settled };
    this.canvas.dataset.pendingAssets = String(queued + loading);
    this.canvas.dataset.assetsSettled = String(settled);

    const now = performance.now();
    const settledChanged = settled !== this.lastReportedSettled;
    if (immediate || settled || settledChanged || now - this.lastProgressEmitAt >= PROGRESS_THROTTLE_MS) {
      this.clearProgressTimer();
      this.lastProgressEmitAt = now;
      this.lastReportedSettled = settled;
      this.onProgress(this.progress);
      return;
    }
    if (this.progressTimer === null) {
      const delay = Math.max(16, PROGRESS_THROTTLE_MS - (now - this.lastProgressEmitAt));
      this.progressTimer = setTimeout(() => {
        this.progressTimer = null;
        if (this.disposed) return;
        this.lastProgressEmitAt = performance.now();
        this.lastReportedSettled = this.progress.settled;
        this.onProgress(this.progress);
      }, delay);
    }
  }

  private cancelRequest(req: StreamRequest): void {
    this.requests.delete(`${req.platform}/${req.uid}`);
    req.controller.abort();
    req.reject(req.controller.signal.reason);
  }

  private invalidate(uids: string[]): void {
    if (this.engine.nativeStream || !uids.length) return;
    const changed = new Set(uids);
    for (const uid of changed) {
      this.loadedSet.delete(uid);
      this.failedSet.delete(uid);
    }
    for (const req of this.requests.values()) {
      if (changed.has(req.uid)) this.cancelRequest(req);
    }
    this.queue = this.queue.filter(req => !changed.has(req.uid));
    this.emitProgress();
  }

  // A foreground preview promotes a queued scene request or joins its in-flight promise.
  private request(
    uid: string,
    platform: TexturePlatform,
    priority: number,
    retainPreview = false
  ): Promise<void> {
    const key = `${platform}/${uid}`;
    const existing = this.requests.get(key);
    if (existing) {
      existing.priority = Math.min(priority, existing.priority);
      if (retainPreview) existing.retainPreview = true;
      return existing.ready;
    }
    let resolve!: () => void;
    let reject!: (reason: unknown) => void;
    const ready = new Promise<void>((ok, fail) => { resolve = ok; reject = fail; });
    const req: StreamRequest = {
      uid,
      platform,
      priority,
      retainPreview,
      controller: new AbortController(),
      ready,
      resolve,
      reject,
    };
    this.requests.set(key, req);
    this.queue.push(req);
    return ready;
  }

  private enqueueChanges(changed: string[], pending: string[]): void {
    // Model metadata invalidates every clip UID. Only reload clips requested by the active world.
    const eager = changed.filter(id => this.kindByUid.get(id) !== "AnimationClip");
    this.enqueueUids([...new Set([...eager, ...pending])]);
  }

  private enqueueUids(uids: string[]): void {
    if (this.engine.nativeStream || !uids.length || this.disposed) return;
    for (const uid of uids) {
      if (!uid || this.loadedSet.has(uid) || this.requests.has(`${this.platform}/${uid}`)) continue;
      void this.request(uid, this.platform, kindPriority(this.kindByUid.get(uid))).catch((err) => {
        if (err.name !== "AbortError") this.onLog(`异步加载资产 ${uid} 失败: ${err.message}`, "warn");
      });
    }
    this.queue.sort((a, b) => a.priority - b.priority);
    this.pump();
  }

  private pump(): void {
    if (this.disposed) return;
    while (this.requests.size - this.queue.length < MAX_STREAM_CONCURRENCY && this.queue.length) {
      void this.fetchOne(this.queue.shift()!);
    }
    this.emitProgress();
  }

  private async fetchOne(req: StreamRequest): Promise<void> {
    const { uid, platform, controller: { signal } } = req;
    try {
      const resp = await fetch(`/.falx/cache/${platform}/${encodeURIComponent(uid)}.fcook`, {
        credentials: "same-origin",
        cache: "no-store",
        signal,
      });
      if (!resp.ok) {
        const text = await resp.text().catch(() => `HTTP ${resp.status}`);
        throw new Error(`HTTP ${resp.status}: ${text}`);
      }
      const rawBytes = new Uint8Array(await resp.arrayBuffer());
      if (signal.aborted) return;
      const bytes = await decodeStreamBytes(rawBytes, signal);
      if (signal.aborted) return;
      if (platform === this.platform) {
        if (req.retainPreview) {
          this.engine.call("editor_cache_texture_variant", uid, platform, bytes);
        }
        if (!req.retainPreview || !this.loadedSet.has(uid)) {
          this.engine.input(bytes);
          this.engine.call("editor_apply_cooked_asset", uid);
          const nextDeps = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
          this.loadedSet.add(uid);
          this.failedSet.delete(uid);
          this.enqueueUids(nextDeps);
        }
      } else {
        this.engine.call("editor_cache_texture_variant", uid, platform, bytes);
      }
      req.resolve();
    } catch (err) {
      if (signal.aborted) return;
      if (platform === this.platform) this.failedSet.add(uid);
      req.reject(err);
    } finally {
      if (!signal.aborted) {
        this.requests.delete(`${platform}/${uid}`);
        this.pump();
      }
    }
  }

  async loadPreviewAsset(uid: string): Promise<void> {
    if (this.engine.nativeStream) return this.engine.nativeStream.preview(uid, this.platform, false);
    if (this.loadedSet.has(uid)) return;
    if (this.disposed) throw new Error("工程已关闭");
    const ready = this.request(uid, this.platform, 0);
    this.queue.sort((a, b) => a.priority - b.priority);
    this.pump();
    return ready;
  }

  drainPendingDeps(): void {
    if (this.disposed) return;
    this.engine.call("editor_pending_scene_deps");
    const deps = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    if (Array.isArray(deps) && deps.length > 0) {
      this.enqueueUids(deps);
    }
  }

  async bootstrap(prefetched?: BootstrapResponse): Promise<BootstrapResponse> {
    if (this.engine.nativeStream) return this.openNative(false);
    preloadZstdWorkerPool();
    let data: BootstrapResponse;
    if (prefetched) {
      data = prefetched;
    } else {
      const resp = await fetch("/api/project/bootstrap", {
        credentials: "same-origin",
        cache: "no-store",
      });
      if (!resp.ok) {
        throw new Error((await resp.text()) || `无法连接工程后端 (HTTP ${resp.status})`);
      }
      data = (await resp.json()) as BootstrapResponse;
    }
    this.track(data, this.engine.attached);
    this.label = data.project_label || `后端工程 · ${data.name}`;
    this.readOnly = Boolean(data.read_only);
    this.cancelStream();

    this.engine.input(JSON.stringify({ registry: data.registry, files: data.files }));
    this.engine.call("editor_open_bootstrap");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    this.emitProgress();
    this.enqueueUids(pending);
    return data;
  }

  async rescan(): Promise<BootstrapResponse> {
    if (this.engine.nativeStream) return this.openNative(true);
    const resp = await fetch("/api/project/rescan", {
      method: "POST",
      credentials: "same-origin",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `重新扫描工程失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as BootstrapResponse;
    this.track(data);
    this.label = data.project_label || `后端工程 · ${data.name}`;
    this.readOnly = Boolean(data.read_only);
    this.cancelStream();

    this.engine.input(JSON.stringify({ registry: data.registry, files: data.files }));
    this.engine.call("editor_open_bootstrap");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    this.emitProgress();
    this.enqueueUids(pending);
    return data;
  }

  async saveFiles(): Promise<void> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法保存修改");
    }
    const state = this.engine.state();
    const pendingWrites = state.pendingWrites || [];
    const pendingDeletes = state.pendingDeletes || [];
    const writes: Record<string, string> = {};
    for (const rel of pendingWrites) {
      this.engine.call("editor_read_file", rel);
      writes[rel] = this.engine.decoder.decode(this.engine.output());
    }
    if (Object.keys(writes).length === 0 && pendingDeletes.length === 0) {
      this.engine.exports.editor_ack_save();
      return;
    }
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes, deletes: pendingDeletes, project_id: this.engine.projectId, base_hashes: this.hashes }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `保存失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.acknowledge(saved, pendingDeletes);
    this.engine.input(
      JSON.stringify({
        registry: saved.registry,
        acknowledge_save: !saved.file_hashes,
        committed_hashes: saved.file_hashes,
        committed_deletes: pendingDeletes,
        invalidated_uids: saved.invalidated_uids || [],
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    const changed = saved.invalidated_uids || [];
    this.invalidate(changed);
    this.enqueueChanges(changed, pending);
  }

  async persistMetaAndHotSwap(uid: string, path: string, content: string): Promise<void> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法修改 .meta");
    }
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes: { [path]: content }, deletes: [], project_id: this.engine.projectId, base_hashes: this.hashes }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `写入 .meta 失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.acknowledge(saved);
    this.engine.input(
      JSON.stringify({
        registry: saved.registry,
        updated_files: { [path]: content },
        acknowledge_files: [path],
        invalidated_uids: [uid, ...(saved.invalidated_uids || [])],
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    if (this.engine.nativeStream) {
      if (this.kindByUid.get(uid) === "Texture") await this.engine.nativeStream.preview(uid, this.platform, true);
      return;
    }
    // Force immediate re-fetch & GPU hot-swap for the edited asset from backend cache.
    const changed = [uid, ...(saved.invalidated_uids || [])];
    this.invalidate(changed);
    // Keep the actively edited texture in the bounded Texture Editor working buffer too so
    // an intervening render frame releasing scene CPU pixels never triggers a second fetch.
    void this.request(uid, this.platform, -1, this.kindByUid.get(uid) === "Texture").catch((err) => {
      if (err.name !== "AbortError") this.onLog(`异步加载资产 ${uid} 失败: ${err.message}`, "warn");
    });
    this.enqueueChanges(changed, pending);
  }

  async importAsset(folder: string, filename: string, bytes: Uint8Array): Promise<string> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法导入资产");
    }
    const qs = new URLSearchParams({ folder, filename });
    const bodyCopy = new Uint8Array(bytes.byteLength);
    bodyCopy.set(bytes);
    const resp = await fetch(`/api/assets/import?${qs.toString()}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/octet-stream" },
      body: bodyCopy.buffer,
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `导入失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as ImportAssetResponse;
    const updatedFiles: Record<string, string> = {};
    const ackFiles: string[] = [];
    if (data.record?.meta_file && typeof data.meta_text === "string") {
      updatedFiles[data.record.meta_file] = data.meta_text;
      ackFiles.push(data.record.meta_file);
      if (data.meta_hash) this.acknowledge({ file_hashes: { [data.record.meta_file]: data.meta_hash } });
    }
    this.engine.input(
      JSON.stringify({
        registry: data.registry,
        updated_files: updatedFiles,
        acknowledge_files: ackFiles,
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    this.enqueueUids(pending);
    return data.uid;
  }

  async moveAsset(uid: string, newRelPath: string): Promise<string> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法移动资产");
    }
    const resp = await fetch("/api/assets/move", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ uid, new_path: newRelPath }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `移动资产失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as MoveAssetResponse;
    this.acknowledge(data);
    this.engine.input(
      JSON.stringify({
        registry: data.registry,
        files: data.files,
        acknowledge_save: true,
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    this.enqueueUids(pending);
    return data.package_path;
  }

  async deleteAsset(uid: string, force: boolean): Promise<string[]> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法删除资产");
    }
    const resp = await fetch("/api/assets/delete", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ uid, force }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `删除资产失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as DeleteAssetResponse;
    this.acknowledge(data);
    if (data.deleted && data.registry) {
      this.invalidate([uid]);
      this.engine.input(
        JSON.stringify({
          invalidated_uids: [uid],
          registry: data.registry,
          files: data.files,
          acknowledge_save: true,
        })
      );
      this.engine.call("editor_sync_backend");
      const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
      this.refreshKindMap();
      this.enqueueUids(pending);
    }
    return data.referencers || [];
  }

  async inspectTexture(uid: string, platform: TexturePlatform, mipLevel: number): Promise<TextureInspection> {
    if (this.disposed) throw new Error("工程已关闭");
    const readMip = () => this.engine.exports.editor_texture_mip(uid, platform, mipLevel) as Uint8Array | undefined;
    let pixels = readMip();
    if (!pixels) {
      if (this.engine.nativeStream) {
        await this.engine.nativeStream.preview(uid, platform, true);
      } else {
        const ready = this.request(uid, platform, -1, true);
        this.queue.sort((a, b) => a.priority - b.priority);
        this.pump();
        await ready;
      }
      pixels = readMip();
      if (!pixels) throw new Error("找不到已加载的贴图");
    }
    const info = JSON.parse(this.engine.decoder.decode(this.engine.output()));
    return { ...info, preview_rgba: pixels };
  }

  async inspectModel(uid: string): Promise<ModelInspection> {
    const resp = await fetch(`/api/models/${encodeURIComponent(uid)}/inspect`, {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `模型检查失败 (HTTP ${resp.status})`);
    }
    return (await resp.json()) as ModelInspection;
  }

  async extractModelSub(modelUid: string, subName: string, folder: string): Promise<string> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法提取子资产");
    }
    const resp = await fetch(`/api/models/${encodeURIComponent(modelUid)}/extract`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ sub_name: subName, folder }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `提取子资产失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as ExtractSubResponse;
    this.acknowledge(data);
    this.engine.input(
      JSON.stringify({
        registry: data.registry,
        files: data.files,
        acknowledge_save: true,
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    this.enqueueUids(pending);
    return data.uid;
  }

  downloadZip(): void {
    const state = this.engine.state();
    const safe = (state.name || "project").replace(/[^\w.-]+/g, "_");
    const a = document.createElement("a");
    a.href = "/api/project/archive.zip";
    a.download = `${safe}.zip`;
    a.click();
  }
}
