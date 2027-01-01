import { download } from "../../../../launchers/web/host/download.js";
import { volumeCommand, volumeJSON, type VolumeRequest, type VolumeReplies } from "./volume";
import { baseHashes, type ProjectInfo, type DocumentSlice, type CatalogSlice } from "./projectRequests";
import { EMPTY_STREAM_PROGRESS, useStreamProgressStore } from "./streamProgressStore";
import type {
  AssetRecord,
  ModelInspection,
  StreamProgress,
  TextureInspection,
  TexturePlatform,
} from "./types";

export { EMPTY_STREAM_PROGRESS };

export interface RuntimeHandle {
  loadGameplay?(revision: string, signal: AbortSignal): Promise<void>;
  platform?: "pc" | "web";
  projectId?: string;
  attached?: boolean;
  assetStream: {
    sync?: (reset: boolean, changed: string[]) => void;
    preview: (uid: string, platform: TexturePlatform, retain: boolean) => Promise<void>;
    report?: (progress: StreamProgress & { warning?: string }) => void;
  };
  begin?: () => void;
  pick?: (x: number, y: number, aspect: number) => Promise<number>;
  pushInput?: (events: unknown) => void;
  ecsMonitor?: (enabled: boolean) => Promise<Uint8Array>;
  camera: () => { eye: [number, number, number]; lookAt: [number, number, number] };
  exports: Record<string, (...args: unknown[]) => unknown>;
  call: (name: string, ...args: unknown[]) => number;
  input: (value: string | Uint8Array) => void;
  output: () => Uint8Array;
  decoder: TextDecoder;
  state: () => {
    name: string;
    activeScene?: string;
    assets?: AssetRecord[];
    pendingWrites?: string[];
    pendingDeletes?: string[];
  };
  loadEditorShaders: (urlOrBytes?: string | Uint8Array) => Promise<void>;
  patchEditorShader?: (uid: string, variantsJson?: string) => Promise<void>;
  dispose: () => void;
}

export type BootstrapResponse = ProjectInfo & DocumentSlice;

type RegistryDelta = { records: Record<string, { kind: string }> };

interface Mutation {
  project_id: string;
  revision: string;
  versions: Record<string, string>;
  registry?: RegistryDelta;
  invalidated_uids?: string[];
  removed_uids?: string[];
  removed_files?: string[];
}

interface SaveFilesResponse extends Mutation {
  file_hashes?: Record<string, string>;
  ok: boolean;
  invalidated_uids: string[];
  registry: RegistryDelta;
}

interface ImportAssetResponse extends Mutation {
  uid: string;
  record: { meta_file?: string | null };
  meta_hash?: string;
  meta_text?: string | null;
  registry: RegistryDelta;
}

interface MoveAssetResponse extends Mutation {
  file_hashes?: Record<string, string>;
  uid: string;
  package_path: string;
  registry: RegistryDelta;
  files: Record<string, string>;
}

interface DeleteAssetResponse extends Mutation {
  file_hashes?: Record<string, string>;
  deleted: boolean;
  referencers: string[];
  files?: Record<string, string>;
}

interface ExtractSubResponse extends Mutation {
  file_hashes?: Record<string, string>;
  uid: string;
  registry: RegistryDelta;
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
  private readonly opened = new Set<string>();
  private readonly fetching = new Map<string, Promise<void>>();
  private readonly lifetime = new AbortController();
  private generation = 0;
  private revision = "";
  private versions: Record<string, string> = {};
  private get hashKey() { return "falx.base." + this.engine.projectId; }
  private rememberVersions() {
    if (this.platform !== "pc") return;
    sessionStorage.setItem(this.hashKey, JSON.stringify({
      hashes: this.hashes, versions: this.versions, documents: [...this.opened],
    }));
  }
  private track(data: BootstrapResponse, resume = false) {
    this.revision = data.revision;
    this.versions = data.versions ?? {};
    this.engine.projectId ??= data.project_id;
    if (data.project_id !== this.engine.projectId || !data.file_hashes) throw new Error("工程身份或版本不匹配，请重新连接");
    const previous = resume && sessionStorage.getItem(this.hashKey);
    const saved = previous ? JSON.parse(previous) : undefined;
    this.hashes = saved?.hashes ?? data.file_hashes;
    this.versions = saved?.versions ?? this.versions;
    for (const id of saved?.documents ?? []) this.opened.add(id);
    this.rememberVersions();
  }
  private recordChange(data: Mutation) {
    if (this.disposed || data.project_id !== this.engine.projectId) throw new Error("工程已切换，请重新连接");
    this.generation++;
    this.revision = data.revision;
    Object.assign(this.versions, data.versions);
    for (const uid of data.removed_uids ?? []) {
      this.opened.delete(uid);
      delete this.versions[uid];
    }
    this.rememberVersions();
  }
  private syncMutation(data: Mutation, changes: Record<string, unknown>, uid?: string | null) {
    // Mutation receipts contain only changed versions. A model reimport
    // lists its geometry and individual clips here, even without an explicit
    // invalidation list. Native reads the payload, Web reads sync().
    const changed = new Set([...(uid ? [uid] : []), ...(data.invalidated_uids ?? []), ...(data.removed_uids ?? [])]);
    for (const id of Object.keys(data.versions ?? {})) {
      const kind = data.registry?.records?.[id]?.kind;
      if (kind === "Mesh" || kind === "AnimationClip" || kind === "AnimationGraph") changed.add(id);
    }
    const invalidated = [...changed];
    this.engine.input(JSON.stringify({
      partial: true, registry: data.registry, removed_uids: data.removed_uids,
      invalidated_uids: invalidated, ...changes,
    }));
    this.engine.call("editor_sync_backend");
    this.engine.assetStream.sync?.(false, invalidated);
  }
  private acknowledge(saved: Pick<SaveFilesResponse, "file_hashes">, deleted: string[] = []) {
    if (!this.hashes) return;
    Object.assign(this.hashes, saved.file_hashes);
    deleted.forEach((path) => delete this.hashes![path]);
    this.rememberVersions();
  }
  private disposed = false;
  private lastProgressEmitAt = 0;
  private lastReportedSettled = true;

  constructor(
    private readonly engine: RuntimeHandle,
    private readonly canvas: HTMLCanvasElement,
    private readonly onProgress: (p: StreamProgress) => void,
    private readonly onLog: (msg: string, level: "info" | "warn" | "error") => void,
    private readonly onSurfaces?: (progress: StreamProgress) => void,
  ) {
    engine.assetStream.report = (progress) => this.reportProgress(progress);
  }

  setShaderStatus(shader: { message: string; failed: boolean } | null) {
    if (this.disposed) return;
    useStreamProgressStore.setState({ shader });
    this.canvas.dataset.shaderState = shader?.failed ? "fallback" : shader ? "pending" : "ready";
    this.canvas.dataset.assetsSettled = String(this.progress.settled && (!shader || shader.failed));
  }

  private reportProgress(progress: StreamProgress & { warning?: string }) {
    if (this.disposed) return;
    if (progress.warning) {
      this.onLog(progress.warning, "warn");
      if (this.platform === "pc" && progress.warning.startsWith("Shader 加载失败")) {
        this.setShaderStatus({ message: progress.warning, failed: true });
      }
    }
    this.progress = progress;
    if (progress.shader_uids) this.onSurfaces?.(progress);
    this.canvas.dataset.pendingAssets = String(progress.loading + progress.queued);
    this.canvas.dataset.assetsSettled = String(progress.settled && this.canvas.dataset.shaderState !== "pending");
    const now = performance.now();
    if (progress.settled !== this.lastReportedSettled || progress.settled || now - this.lastProgressEmitAt >= PROGRESS_THROTTLE_MS) {
      this.lastReportedSettled = progress.settled;
      this.lastProgressEmitAt = now;
      this.onProgress(progress);
    }
  }

  dispose(): void {
    this.lifetime.abort();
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

  attachMap(data: BootstrapResponse, resume = this.engine.attached) {
    this.generation++;
    this.opened.clear();
    this.track(data, resume);
    this.label = data.project_label || data.name;
    this.readOnly = data.read_only;
  }

  get projectRevision() { return this.revision; }
  set projectRevision(value: string) { this.revision = value; }

  private merge(data: DocumentSlice | CatalogSlice, refresh = false) {
    if (this.disposed || this.engine.projectId !== data.project_id) throw new Error("工程已切换，请重新连接");
    const doc = "files" in data ? data : undefined;
    const state = doc && this.engine.state();
    const dirty = new Set([...(state?.pendingWrites ?? []), ...(state?.pendingDeletes ?? [])]);
    const invalidated = refresh ? [...new Set([...(data.invalidated_uids ?? []), ...(data.removed_uids ?? [])])] : [];
    this.engine.input(JSON.stringify({
      partial: true, query_only: !refresh, registry: data.registry,
      files: doc?.files, behavior_schemas: doc?.behavior_schemas,
      removed_uids: data.removed_uids, invalidated_uids: invalidated,
    }));
    this.engine.call("editor_sync_backend");
    Object.assign(this.versions, data.versions);
    for (const uid of data.removed_uids ?? []) delete this.versions[uid];
    if (doc) {
      // A query arriving during an edit must not advance the edit's base version.
      const file_hashes = Object.fromEntries(Object.entries(doc.file_hashes).filter(([path]) => !dirty.has(path)));
      this.acknowledge({ file_hashes });
    }
    if (refresh) this.engine.assetStream.sync?.(false, invalidated);
  }

  async catalog(folder: string, search = "", kind = "all"): Promise<Record<string, number>> {
    const query = new URLSearchParams({ folder, search, kind });
    const generation = this.generation;
    const data = await download<CatalogSlice>("/api/project/catalog?" + query, r => r.json(), { signal: this.lifetime.signal });
    if (generation !== this.generation) return this.catalog(folder, search, kind);
    this.merge(data);
    this.rememberVersions();
    return data.folders;
  }

  async readDocument(uid: string, forceModel = false): Promise<void> {
    if (!forceModel && this.opened.has(uid)) return;
    const state = this.engine.state();
    const record = state.assets?.find(a => a.uid === uid);
    if (!forceModel && record && (record.builtin && record.kind !== "Mesh" || state.pendingWrites?.includes(record.sourceFile))) return;
    const existing = this.fetching.get(uid);
    if (existing) return existing;
    const generation = this.generation;
    const request = download<DocumentSlice>("/api/project/document?uid=" + encodeURIComponent(uid),
      r => r.json(), { signal: this.lifetime.signal }).then(data => {
        if (generation !== this.generation) throw new Error("工程刚刚更新，请重新打开文件");
        this.merge(data);
        this.opened.add(uid);
        this.rememberVersions();
      }).finally(() => this.fetching.delete(uid));
    this.fetching.set(uid, request);
    return request;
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

  async volume<T extends VolumeRequest>(command: T): Promise<VolumeReplies[T["op"]]> {
    const context = volumeCommand<{ token: string; revision: string; files: Record<string, string> }>(
      this.engine, { op: "context" });
    const generation = this.generation;
    const response = await fetch("/api/project/volume", {
      method: "POST", credentials: "same-origin", cache: "no-store", signal: this.lifetime.signal,
      headers: { "Content-Type": "application/json" },
      body: volumeJSON({ ...context, revision: this.revision, command }),
    });
    if (!response.ok) throw Error(await response.text());
    const { result, file_hashes } = await response.json();
    if (generation !== this.generation || this.disposed) throw Error("工程刚刚更新，请重试");
    if (command.op === "write" && !command.validate_only && !result.needs_repair) {
      volumeCommand(this.engine, { op: "apply", token: context.token, changes: result.changes,
        scene: result.scene });
      // Files can be opened by UID through the Volume editor independently
      // of the content browser. Keep the first dirty version for CAS on save.
      this.acknowledge({ file_hashes: Object.fromEntries(
        Object.entries(file_hashes as Record<string, string>).filter(([path]) => !Object.hasOwn(context.files, path))
      ) });
    }
    return result;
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
    const volume = [...pendingWrites,...pendingDeletes].some(path => /\.volume(-type)?\.toml$/i.test(path))
      ? volumeCommand<{map: string; patches: unknown[]}>(this.engine, { op: "context" }) : null;
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes, deletes: pendingDeletes, project_id: this.engine.projectId,
        volume_map: volume && { map: volume.map, patches: volume.patches },
        base_hashes: baseHashes(this.hashes, pendingWrites, pendingDeletes) }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `保存失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.recordChange(saved);
    this.acknowledge(saved, [...pendingDeletes, ...(saved.removed_files ?? [])]);
    this.syncMutation(saved, {
      acknowledge_save: !saved.file_hashes,
      committed_hashes: saved.file_hashes,
      committed_deletes: pendingDeletes,
    });
  }

  async persistMetaAndHotSwap(uid: string | null, path: string, content: string, originalHash?: string): Promise<void> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式，无法修改资产或项目设置");
    }
    const resp = await fetch("/api/project/files", {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ writes: { [path]: content }, deletes: [], project_id: this.engine.projectId, base_hashes: originalHash ? { [path]: originalHash } : baseHashes(this.hashes, [path], []) }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `写入 ${path} 失败 (HTTP ${resp.status})`);
    }
    const saved = (await resp.json()) as SaveFilesResponse;
    this.recordChange(saved);
    this.acknowledge(saved);
    this.syncMutation(saved, { updated_files: { [path]: content }, acknowledge_files: [path] }, uid);
    const kind = uid && this.engine.state().assets?.find(a => a.uid === uid)?.kind;
    if (uid && kind === "Mesh") {
      await this.readDocument(uid, true);
    } else if (uid && kind === "Texture") {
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
    this.recordChange(data);
    const updatedFiles: Record<string, string> = {};
    const ackFiles: string[] = [];
    if (data.record?.meta_file && typeof data.meta_text === "string") {
      updatedFiles[data.record.meta_file] = data.meta_text;
      ackFiles.push(data.record.meta_file);
      if (data.meta_hash) this.acknowledge({ file_hashes: { [data.record.meta_file]: data.meta_hash } });
    }
    this.syncMutation(data, { updated_files: updatedFiles, acknowledge_files: ackFiles });
    return data.uid;
  }

  private checkPendingAsset(uid: string, deleting = false) {
    const state = this.engine.state();
    const item = state.assets?.find(a => a.uid === uid);
    if (deleting && state.activeScene === uid) throw new Error("无法删除正在编辑的场景");
    if (item && state.pendingWrites?.some(p => p === item.sourceFile || p === item.sourceFile + ".meta")) {
      throw new Error(`请先保存文件的本地修改 · ${item.sourceFile}`);
    }
  }

  async moveAsset(uid: string, newRelPath: string): Promise<string> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法移动资产");
    }
    this.checkPendingAsset(uid);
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
    this.recordChange(data);
    this.acknowledge(data, data.removed_files);
    this.syncMutation(data, { files: data.files });
    return data.package_path;
  }

  async deleteAsset(uid: string, force: boolean): Promise<string[]> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法删除资产");
    }
    this.checkPendingAsset(uid, true);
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
      this.recordChange(data);
      this.acknowledge(data, data.removed_files);
      this.syncMutation(data, { files: data.files }, uid);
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
    await this.readDocument(uid);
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
    this.recordChange(data);
    this.acknowledge(data, data.removed_files);
    this.syncMutation(data, { files: data.files });
    return data.uid;
  }

  async inspectAnimationCompression(
    clipUid: string,
    tier?: import("@/panels/animation/AnimationToolsPanel").CompressionTier,
    apply = false
  ): Promise<import("@/panels/animation/AnimationToolsPanel").CompressionStats & {
    tier: import("@/panels/animation/AnimationToolsPanel").CompressionTier;
    can_override?: boolean;
  }> {
    if (apply && this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法修改压缩档位");
    }
    const resp = await fetch("/api/animation/compression-stats", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ clip_uid: clipUid, tier, apply }),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `压缩统计查询失败 (HTTP ${resp.status})`);
    }
    const data = await resp.json();
    if (apply) {
      this.recordChange(data);
      this.acknowledge(data);
      this.syncMutation(data, { updated_files: data.updated_files }, clipUid);
    }
    return { ...data.stats, tier: data.tier, can_override: data.can_override };
  }

  async runAnimationRetarget(
    request: import("@/panels/animation/AnimationToolsPanel").RetargetRequest
  ): Promise<import("@/panels/animation/AnimationToolsPanel").RetargetResult> {
    if (this.readOnly) {
      throw new Error("当前工程后端处于只读模式 (--read-only)，无法生成重定向动画");
    }
    const resp = await fetch("/api/animation/retarget", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(request),
    });
    if (!resp.ok) {
      throw new Error((await resp.text()) || `骨架重定向失败 (HTTP ${resp.status})`);
    }
    const data = await resp.json();
    this.recordChange(data);
    this.acknowledge(data);
    this.syncMutation(data, {});
    return data;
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
