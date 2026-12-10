import { HttpFileSystem, LocalFileSystem } from "../file-system.js";
import { download } from "../zip.js";

export class ProjectStorage {
  constructor(engine, log) {
    this.engine = engine;
    this.log = log;
    this.kind = "memory";
    this.label = "OPFS / 内存";
    this.fs = null;
    this.versions = new Map();
  }

  async openLocalDirectory(dirHandle) {
    const fs = new LocalFileSystem(dirHandle);
    const files = await fs.listFiles();
    if (!files.includes("project.toml")) {
      throw new Error("所选目录缺少 project.toml");
    }
    this.engine.exports.editor_begin_open();
    const versions = new Map();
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

  async openHttpDirectory(baseUrl, { writable = false, credentials = "same-origin" } = {}) {
    const fs = new HttpFileSystem(baseUrl, { writable, credentials });
    const manifest = await fs.readManifest();
    const fileList = Object.keys(manifest.files || {});
    if (!fileList.includes("project.toml")) {
      throw new Error("HTTP 工程清单缺少 project.toml");
    }
    this.engine.exports.editor_begin_open();
    const versions = new Map();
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
    this.label = (writable ? "HTTP 可写 · " : "HTTP 只读 · ") + fs.base.host;
    this.fs = fs;
    this.versions = versions;
  }

  async openZip(bytes, name = "project.zip") {
    this.engine.input(new Uint8Array(bytes));
    this.engine.call("editor_open_zip");
    this.kind = "memory";
    this.label = "ZIP · " + name;
    this.fs = null;
    this.versions.clear();
  }

  async save(pickDirectory) {
    const state = this.engine.state();
    if (!this.fs) {
      if (!pickDirectory) throw new Error("当前浏览器不支持目录保存，请使用“下载 ZIP”");
      const dir = await pickDirectory();
      const fs = new LocalFileSystem(dir);
      const existing = await fs.listFiles();
      if (existing.includes("project.toml")) {
        throw new Error("目录中已有工程，请先打开工程或选择空目录");
      }
      this.fs = fs;
      this.kind = "local";
      this.label = "目录 · " + dir.name;
      this.versions.clear();
    }

    const writes = state.pendingWrites || [];
    const deletes = state.pendingDeletes || [];
    for (const rel of writes) {
      this.engine.call("editor_read_file", rel);
      const bytes = this.engine.output();
      const expected = this.versions.get(rel) || null;
      if (this.kind === "local") {
        await this.fs.write(rel, bytes, expected, true);
        const meta = await this.fs.metadata(rel);
        this.versions.set(rel, meta.version);
      } else if (this.kind === "http") {
        await this.fs.write(rel, bytes, expected);
        const meta = await this.fs.metadata(rel);
        this.versions.set(rel, meta.version);
      }
    }
    for (const rel of deletes) {
      await this.fs.remove(rel);
      this.versions.delete(rel);
    }
    // Always keep .falx/manifest.json & .falx/registry.json updated for HTTP / external tooling.
    this.engine.call("editor_manifest_json");
    const manifestBytes = this.engine.output();
    if (this.kind === "local") {
      await this.fs.write(".falx/manifest.json", manifestBytes, null, true);
      try {
        this.engine.call("editor_read_file", ".falx/registry.json");
        await this.fs.write(".falx/registry.json", this.engine.output(), null, true);
      } catch {}
    } else if (this.kind === "http" && this.fs.writable) {
      const mExpected = this.versions.get(".falx/manifest.json") || null;
      await this.fs.write(".falx/manifest.json", manifestBytes, mExpected);
    }

    this.engine.exports.editor_ack_save();
  }

  downloadZip() {
    this.engine.call("editor_zip_bytes");
    const bytes = this.engine.output();
    const state = this.engine.state();
    const safe = (state.name || "project").replace(/[^\w.-]+/g, "_");
    download(bytes, `${safe}.zip`, "application/zip");
  }
}
