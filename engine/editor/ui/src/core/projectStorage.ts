import type { ThumbnailIndexMap } from "./types";

export interface WasmEngineHandle {
  exports: Record<string, (...args: unknown[]) => unknown>;
  call: (name: string, ...args: unknown[]) => number;
  input: (value: string | Uint8Array) => void;
  output: () => Uint8Array;
  decoder: TextDecoder;
  state: () => {
    name: string;
    pendingWrites?: string[];
    pendingDeletes?: string[];
  };
  loadEditorShaders: (url?: string) => Promise<void>;
  dispose: () => void;
}

interface HostFs {
  writable?: boolean;
  listFiles?: () => Promise<string[]>;
  readManifest?: () => Promise<{ files?: Record<string, string> }>;
  metadata: (path: string) => Promise<{ length: number; version: string; writable: boolean }>;
  readAll: (path: string) => Promise<Uint8Array>;
  write: (path: string, bytes: Uint8Array, expected: string | null, allowOverwrite?: boolean) => Promise<void>;
  remove: (path: string) => Promise<void>;
  base?: URL;
}

interface HostFsModule {
  HttpFileSystem: new (base: string, opts?: { writable?: boolean; credentials?: RequestCredentials }) => HostFs;
  LocalFileSystem: new (dir: FileSystemDirectoryHandle) => HostFs;
}

export function triggerDownload(data: BlobPart, name: string, type = "application/octet-stream"): void {
  const blob = data instanceof Blob ? data : new Blob([data], { type });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

let cachedFsMod: HostFsModule | null = null;
async function loadHostFs(): Promise<HostFsModule> {
  if (cachedFsMod) return cachedFsMod;
  const url = new URL("./file-system.js", window.location.href).href;
  cachedFsMod = (await import(/* @vite-ignore */ url)) as HostFsModule;
  return cachedFsMod;
}

export class ProjectStorage {
  kind: "memory" | "local" | "http" = "memory";
  label = "OPFS / 内存";
  fs: HostFs | null = null;
  versions = new Map<string, string>();
  private readonly encoder = new TextEncoder();

  constructor(private readonly engine: WasmEngineHandle) {}

  get canWriteThumbnails(): boolean {
    if (this.kind === "local" && this.fs) return true;
    if (this.kind === "http" && this.fs?.writable) return true;
    return false;
  }

  resetMemory(): void {
    this.fs = null;
    this.kind = "memory";
    this.label = "OPFS / 内存";
    this.versions.clear();
  }

  async openLocalDirectory(dirHandle: FileSystemDirectoryHandle): Promise<void> {
    const { LocalFileSystem } = await loadHostFs();
    const fs = new LocalFileSystem(dirHandle);
    const files = (await fs.listFiles?.()) || [];
    if (!files.includes("project.toml")) {
      throw new Error("所选目录缺少 project.toml");
    }
    this.engine.exports.editor_begin_open();
    const versions = new Map<string, string>();
    for (const rel of files) {
      const meta = await fs.metadata(rel);
      const data = await fs.readAll(rel);
      versions.set(rel, meta.version);
      this.engine.input(data);
      this.engine.exports.editor_stage_file(rel);
    }
    this.engine.call("editor_finish_open");
    this.kind = "local";
    this.label = "目录 · " + dirHandle.name;
    this.fs = fs;
    this.versions = versions;
  }

  async openHttpDirectory(
    baseUrl: string,
    { writable = false, credentials = "same-origin" }: { writable?: boolean; credentials?: RequestCredentials } = {}
  ): Promise<void> {
    const { HttpFileSystem } = await loadHostFs();
    const fs = new HttpFileSystem(baseUrl, { writable, credentials });
    const manifest = await fs.readManifest?.();
    const fileList = Object.keys(manifest?.files || {});
    if (!fileList.includes("project.toml")) {
      throw new Error("HTTP 工程清单缺少 project.toml");
    }
    this.engine.exports.editor_begin_open();
    const versions = new Map<string, string>();
    for (const rel of fileList) {
      if (rel.startsWith(".falx/")) continue;
      const meta = await fs.metadata(rel);
      const data = await fs.readAll(rel);
      versions.set(rel, meta.version);
      this.engine.input(data);
      this.engine.exports.editor_stage_file(rel);
    }
    this.engine.call("editor_finish_open");
    this.kind = "http";
    this.label = (writable ? "HTTP 可写 · " : "HTTP 只读 · ") + (fs.base?.host || baseUrl);
    this.fs = fs;
    this.versions = versions;
  }

  async openZip(bytes: ArrayBuffer, name = "project.zip"): Promise<void> {
    this.engine.input(new Uint8Array(bytes));
    this.engine.call("editor_open_zip");
    this.kind = "memory";
    this.label = "ZIP · " + name;
    this.fs = null;
    this.versions.clear();
  }

  async save(pickDirectory: (() => Promise<FileSystemDirectoryHandle>) | null, saveAs = false): Promise<void> {
    const fullCopy = saveAs || !this.fs;
    let { fs, kind, label, versions } = this;
    let existing: Set<string> | undefined;
    if (fullCopy) {
      if (!pickDirectory) throw new Error("当前浏览器不支持目录保存，请使用“下载 ZIP”");
      const dir = await pickDirectory();
      const { LocalFileSystem } = await loadHostFs();
      fs = new LocalFileSystem(dir);
      existing = new Set(await fs.listFiles?.());
      kind = "local";
      label = "目录 · " + dir.name;
      versions = new Map();
    }
    if (!fs) throw new Error("尚未选择工程目录");

    // A ZIP and a saved project can both have zero pending writes. A new
    // destination needs every authoring file, including unchanged settings.
    this.engine.call("editor_manifest_json");
    const manifestBytes = this.engine.output();
    const state = this.engine.state();
    const writes = fullCopy
      ? Object.keys(JSON.parse(this.engine.decoder.decode(manifestBytes)).files).filter((p) => !p.startsWith(".falx/"))
      : state.pendingWrites || [];
    const deletes = fullCopy ? [] : state.pendingDeletes || [];
    if (existing) {
      const conflict = [...writes, ".falx/manifest.json", ".falx/registry.json"].find((path) => existing.has(path));
      if (conflict) throw new Error(`另存目录中已有 ${conflict}，请选择其他目录`);
    }
    for (const rel of writes) {
      this.engine.call("editor_read_file", rel);
      const bytes = this.engine.output();
      const expected = versions.get(rel) || null;
      if (kind === "local") await fs.write(rel, bytes, expected, !fullCopy);
      else await fs.write(rel, bytes, expected);
      const meta = await fs.metadata(rel);
      versions.set(rel, meta.version);
    }
    for (const rel of deletes) {
      await fs.remove(rel);
      versions.delete(rel);
    }

    if (kind === "local") {
      await fs.write(".falx/manifest.json", manifestBytes, null, true);
      try {
        this.engine.call("editor_read_file", ".falx/registry.json");
        await fs.write(".falx/registry.json", this.engine.output(), null, true);
      } catch {}
    } else if (kind === "http" && fs.writable) {
      const mExpected = versions.get(".falx/manifest.json") || null;
      await fs.write(".falx/manifest.json", manifestBytes, mExpected);
    }

    Object.assign(this, { fs, kind, label, versions });
    this.engine.exports.editor_ack_save();
  }

  downloadZip(): void {
    this.engine.call("editor_zip_bytes");
    const bytes = this.engine.output();
    const state = this.engine.state();
    const safe = (state.name || "project").replace(/[^\w.-]+/g, "_");
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    triggerDownload(copy.buffer, `${safe}.zip`, "application/zip");
  }

  // .falx/thumbnails/ derived cache channel — completely outside authoring_hashes()
  async readThumbnailIndex(): Promise<ThumbnailIndexMap> {
    if (!this.fs) return {};
    try {
      const bytes = await this.fs.readAll(".falx/thumbnails/index.json");
      return JSON.parse(this.engine.decoder.decode(bytes)) as ThumbnailIndexMap;
    } catch {
      return {};
    }
  }

  async readThumbnailBytes(relPath: string): Promise<Uint8Array | null> {
    if (!this.fs) return null;
    try {
      return await this.fs.readAll(relPath);
    } catch {
      return null;
    }
  }

  async writeThumbnailBytes(relPath: string, bytes: Uint8Array): Promise<boolean> {
    if (!this.canWriteThumbnails || !this.fs) return false;
    try {
      if (this.kind === "local") {
        await this.fs.write(relPath, bytes, null, true);
      } else {
        const expected = this.versions.get(relPath) || null;
        await this.fs.write(relPath, bytes, expected);
        const meta = await this.fs.metadata(relPath).catch(() => null);
        if (meta) this.versions.set(relPath, meta.version);
      }
      return true;
    } catch {
      return false;
    }
  }

  async writeThumbnailIndex(index: ThumbnailIndexMap): Promise<boolean> {
    const bytes = this.encoder.encode(JSON.stringify(index, null, 2));
    return this.writeThumbnailBytes(".falx/thumbnails/index.json", bytes);
  }
}
