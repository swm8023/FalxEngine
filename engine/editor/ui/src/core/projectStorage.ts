import type {
  AssetRecord,
  ModelInspection,
  StreamProgress,
  TextureInspection,
} from "./types";

export interface WasmEngineHandle {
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
  loadEditorShaders: (url?: string) => Promise<void>;
  dispose: () => void;
}

export interface BootstrapResponse {
  name: string;
  engine_version: string;
  entry_scene: string;
  read_only: boolean;
  project_label: string;
  registry: unknown;
  files: Record<string, string>;
}

interface SaveFilesResponse {
  ok: boolean;
  invalidated_uids: string[];
  registry: unknown;
}

interface ImportAssetResponse {
  uid: string;
  record: { meta_file?: string | null };
  meta_text?: string | null;
  registry: unknown;
}

interface MoveAssetResponse {
  uid: string;
  package_path: string;
  registry: unknown;
  files: Record<string, string>;
}

interface DeleteAssetResponse {
  deleted: boolean;
  referencers: string[];
  registry?: unknown;
  files?: Record<string, string>;
}

interface ExtractSubResponse {
  uid: string;
  registry: unknown;
  files: Record<string, string>;
}

export const EMPTY_STREAM_PROGRESS: StreamProgress = {
  queued: 0,
  loading: 0,
  loaded: 0,
  failed: 0,
  settled: true,
};

const MAX_STREAM_CONCURRENCY = 6;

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

/**
 * Backend-hosted single-project client + bounded-concurrency async UID `.fcook` streamer.
 * Never reads raw source images/models or `.falx/manifest.json`; all runtime assets arrive via
 * `GET /.falx/cache/web/<uid>.fcook`.
 */
export class ProjectClient {
  label = "连接后端…";
  readOnly = false;
  progress: StreamProgress = { ...EMPTY_STREAM_PROGRESS };

  private generation = 1;
  private queue: Array<{ uid: string; priority: number; seq: number }> = [];
  private seqCounter = 0;
  private queuedSet = new Set<string>();
  private inFlight = new Set<string>();
  private loadedSet = new Set<string>();
  private failedSet = new Set<string>();
  private kindByUid = new Map<string, string>();
  private controllers = new Map<string, AbortController>();
  private disposed = false;

  constructor(
    private readonly engine: WasmEngineHandle,
    private readonly canvas: HTMLCanvasElement,
    private readonly onProgress: (p: StreamProgress) => void,
    private readonly onLog: (msg: string, level: "info" | "warn" | "error") => void
  ) {}

  dispose(): void {
    this.disposed = true;
    this.cancelStream();
  }

  private cancelStream(): void {
    this.generation += 1;
    for (const ctrl of this.controllers.values()) ctrl.abort();
    this.controllers.clear();
    this.queue = [];
    this.queuedSet.clear();
    this.inFlight.clear();
    this.loadedSet.clear();
    this.failedSet.clear();
    this.emitProgress();
  }

  private refreshKindMap(): void {
    this.kindByUid.clear();
    const state = this.engine.state();
    for (const asset of state.assets || []) {
      this.kindByUid.set(asset.uid, asset.kind);
    }
  }

  private emitProgress(): void {
    const queued = this.queuedSet.size;
    const loading = this.inFlight.size;
    const loaded = this.loadedSet.size;
    const failed = this.failedSet.size;
    const settled = queued === 0 && loading === 0;
    this.progress = { queued, loading, loaded, failed, settled };
    this.canvas.dataset.pendingAssets = String(queued + loading);
    this.canvas.dataset.assetsSettled = String(settled);
    this.onProgress(this.progress);
  }

  private enqueueUids(uids: string[], force = false): void {
    if (!uids.length || this.disposed) return;
    let changed = false;
    for (const uid of uids) {
      if (!uid) continue;
      if (force) {
        this.loadedSet.delete(uid);
        this.failedSet.delete(uid);
      }
      if (this.loadedSet.has(uid) || this.queuedSet.has(uid) || this.inFlight.has(uid)) {
        continue;
      }
      const priority = kindPriority(this.kindByUid.get(uid));
      this.queuedSet.add(uid);
      this.queue.push({ uid, priority, seq: this.seqCounter++ });
      changed = true;
    }
    if (changed) {
      this.queue.sort((a, b) => a.priority - b.priority || a.seq - b.seq);
      this.emitProgress();
      this.pump();
    }
  }

  private pump(): void {
    if (this.disposed) return;
    while (this.inFlight.size < MAX_STREAM_CONCURRENCY && this.queue.length > 0) {
      const item = this.queue.shift()!;
      if (!this.queuedSet.delete(item.uid)) continue;
      if (this.inFlight.has(item.uid)) continue;
      this.inFlight.add(item.uid);
      this.emitProgress();
      void this.fetchOne(this.generation, item.uid);
    }
  }

  private async fetchOne(gen: number, uid: string): Promise<void> {
    const controller = new AbortController();
    this.controllers.set(uid, controller);
    try {
      const resp = await fetch(`/.falx/cache/web/${encodeURIComponent(uid)}.fcook`, {
        credentials: "same-origin",
        cache: "no-store",
        signal: controller.signal,
      });
      if (!resp.ok) {
        const text = await resp.text().catch(() => `HTTP ${resp.status}`);
        throw new Error(`HTTP ${resp.status}: ${text}`);
      }
      const bytes = new Uint8Array(await resp.arrayBuffer());
      if (this.disposed || gen !== this.generation) return;
      this.engine.input(bytes);
      this.engine.call("editor_apply_cooked_asset", uid);
      const nextDeps = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
      this.inFlight.delete(uid);
      this.loadedSet.add(uid);
      this.failedSet.delete(uid);
      this.emitProgress();
      if (Array.isArray(nextDeps) && nextDeps.length > 0) {
        this.enqueueUids(nextDeps);
      }
    } catch (err) {
      if (this.disposed || gen !== this.generation) return;
      if ((err as Error).name === "AbortError") return;
      this.inFlight.delete(uid);
      this.failedSet.add(uid);
      this.onLog(`异步加载资产 ${uid} 失败: ${(err as Error).message}`, "warn");
      this.emitProgress();
    } finally {
      this.controllers.delete(uid);
      if (!this.disposed && gen === this.generation) {
        this.pump();
      }
    }
  }

  drainPendingDeps(): void {
    if (this.disposed) return;
    this.engine.call("editor_pending_scene_deps");
    const deps = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    if (Array.isArray(deps) && deps.length > 0) {
      this.enqueueUids(deps);
    }
  }

  async bootstrap(): Promise<BootstrapResponse> {
    const resp = await fetch("/api/project/bootstrap", {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `无法连接工程后端 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as BootstrapResponse;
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
    const resp = await fetch("/api/project/rescan", {
      method: "POST",
      credentials: "same-origin",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `重新扫描工程失败 (HTTP ${resp.status})`);
    }
    const data = (await resp.json()) as BootstrapResponse;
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
      body: JSON.stringify({ writes, deletes: pendingDeletes }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `保存失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.engine.input(
      JSON.stringify({
        registry: saved.registry,
        acknowledge_save: true,
        invalidated_uids: saved.invalidated_uids || [],
      })
    );
    this.engine.call("editor_sync_backend");
    const pending = JSON.parse(this.engine.decoder.decode(this.engine.output())) as string[];
    this.refreshKindMap();
    const toRefresh = [...new Set([...(saved.invalidated_uids || []), ...pending])];
    if (toRefresh.length > 0) {
      this.enqueueUids(toRefresh, true);
    }
  }

  async persistMetaAndHotSwap(uid: string, path: string, content: string): Promise<void> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法修改 .meta");
    }
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes: { [path]: content }, deletes: [] }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `写入 .meta 失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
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
    // Force immediate re-fetch & GPU hot-swap for the edited asset from backend cache.
    const toRefresh = [...new Set([uid, ...(saved.invalidated_uids || []), ...pending])];
    this.enqueueUids(toRefresh, true);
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
    if (data.deleted && data.registry) {
      this.loadedSet.delete(uid);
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
    }
    return data.referencers || [];
  }

  async inspectTexture(uid: string, platform: string, mipLevel: number): Promise<TextureInspection> {
    const qs = new URLSearchParams({ platform, mip: String(mipLevel) });
    const resp = await fetch(`/api/textures/${encodeURIComponent(uid)}/inspect?${qs.toString()}`, {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `贴图检查失败 (HTTP ${resp.status})`);
    }
    return (await resp.json()) as TextureInspection;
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
