import { EMPTY_STREAM_PROGRESS } from "./streamProgressStore";
import type {
  AssetRecord,
  ModelInspection,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
} from "./types";

export { EMPTY_STREAM_PROGRESS };

export interface RuntimeHandle {
  loadGameplay?(): Promise<void>;
  platform?: "pc" | "web";
  projectId?: string;
  attached?: boolean;
  assetStream: {
    sync?: (reset: boolean, changed: string[]) => void;
    open?: (rescan: boolean) => Promise<{ data: BootstrapResponse; progress: StreamProgress & { warning?: string } }>;
    preview: (uid: string, platform: TexturePlatform, retain: boolean) => Promise<void>;
    report?: (progress: StreamProgress & { warning?: string }) => void;
  };
  begin?: () => void;
  pick?: (x: number, y: number, aspect: number) => Promise<number>;
  ecsMonitor?: (enabled: boolean) => Promise<Uint8Array>;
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
  patchEditorShader?: (uid: string) => Promise<void>;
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

/** Editing metadata and save versions. Rust owns the cooked asset queue. */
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
  private disposed = false;
  private lastProgressEmitAt = 0;
  private lastReportedSettled = true;

  constructor(
    private readonly engine: RuntimeHandle,
    private readonly canvas: HTMLCanvasElement,
    private readonly onProgress: (p: StreamProgress) => void,
    private readonly onLog: (msg: string, level: "info" | "warn" | "error") => void
  ) {
    engine.assetStream.report = (progress) => this.reportProgress(progress);
  }

  private reportProgress(progress: StreamProgress & { warning?: string }) {
    if (this.disposed) return;
    if (progress.warning) this.onLog(progress.warning, "warn");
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
    const { data, progress } = await this.engine.assetStream.open!(rescan);
    this.track(data, !rescan && this.engine.attached);
    this.label = data.project_label || `后端工程 · ${data.name}`;
    this.readOnly = Boolean(data.read_only);
    this.reportProgress(progress);
    return data;
  }

  dispose(): void {
    this.engine.assetStream.report = undefined;
    this.disposed = true;
  }

  async loadPreviewAsset(uid: string): Promise<void> {
    if (this.disposed) throw new Error("工程已关闭");
    return this.engine.assetStream.preview(uid, this.platform, false);
  }

  drainPendingDeps(): void {
    if (this.disposed) return;
    this.engine.call("editor_pending_scene_deps");
    this.engine.assetStream.sync?.(false, []);
  }

  async bootstrap(prefetched?: BootstrapResponse): Promise<BootstrapResponse> {
    if (this.engine.assetStream.open) return this.openNative(false);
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

    this.engine.input(JSON.stringify({ registry: data.registry, files: data.files }));
    this.engine.call("editor_open_bootstrap");
    this.engine.assetStream.sync?.(true, []);
    return data;
  }

  async rescan(): Promise<BootstrapResponse> {
    if (this.engine.assetStream.open) return this.openNative(true);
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

    this.engine.input(JSON.stringify({ registry: data.registry, files: data.files }));
    this.engine.call("editor_open_bootstrap");
    this.engine.assetStream.sync?.(true, []);
    return data;
  }

  async analyzeProject<T = unknown>(platform = "web"): Promise<T> {
    const resp = await fetch(`/api/project/analyze?platform=${encodeURIComponent(platform)}`, {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `依赖分析失败 (HTTP ${resp.status})`);
    }
    return (await resp.json()) as T;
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
    this.engine.assetStream.sync?.(false, saved.invalidated_uids || []);
  }

  async persistMetaAndHotSwap(uid: string | null, path: string, content: string): Promise<void> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式，无法修改资产或项目设置");
    }
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes: { [path]: content }, deletes: [], project_id: this.engine.projectId, base_hashes: this.hashes }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `写入 ${path} 失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.acknowledge(saved);
    const invalidated = [...new Set([...(uid ? [uid] : []), ...(saved.invalidated_uids || [])])];
    this.engine.input(
      JSON.stringify({
        registry: saved.registry,
        updated_files: { [path]: content },
        acknowledge_files: [path],
        invalidated_uids: invalidated,
      })
    );
    this.engine.call("editor_sync_backend");
    this.engine.assetStream.sync?.(false, invalidated);
    if (uid && this.engine.state().assets?.some(a => a.uid === uid && a.kind === "Texture")) {
      await this.engine.assetStream.preview(uid, this.platform, true);
    }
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
    this.engine.assetStream.sync?.(false, []);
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
    this.engine.assetStream.sync?.(false, []);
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
      this.engine.input(
        JSON.stringify({
          invalidated_uids: [uid],
          registry: data.registry,
          files: data.files,
          acknowledge_save: true,
        })
      );
      this.engine.call("editor_sync_backend");
      this.engine.assetStream.sync?.(false, [uid]);
    }
    return data.referencers || [];
  }

  async inspectTexture(uid: string, platform: TexturePlatform, mipLevel: number): Promise<TextureInspection> {
    if (this.disposed) throw new Error("工程已关闭");
    const readMip = () => this.engine.exports.editor_texture_mip(uid, platform, mipLevel) as Uint8Array | undefined;
    let pixels = readMip();
    if (!pixels) {
      await this.engine.assetStream.preview(uid, platform, true);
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
    this.engine.assetStream.sync?.(false, []);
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
