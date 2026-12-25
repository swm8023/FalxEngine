import { getSharedZstdPool, isZstdFrame } from "./zstd-pool.js";

export const MAX_READ = 128 * 1024 * 1024;
const encoder = new TextEncoder();
export function validPath(path) {
  if (!path || /[\\:\0]/.test(path) || path.startsWith("/") || path.split("/").some(p => !p || p === "." || p === ".."))
    throw new Error("文件路径无效");
  return path;
}
function versionOf(response) { return response.headers.get("etag") || response.headers.get("last-modified") || ""; }
async function boundedBody(response, offset, length) {
  if (!response.body) throw new Error("文件响应没有数据流");
  const reader = response.body.getReader();
  const result = new Uint8Array(length);
  let seen = 0, copied = 0;
  try {
    while (copied < length) {
      const { value, done } = await reader.read();
      if (done) break;
      const begin = Math.max(0, offset - seen);
      const count = Math.min(value.length - begin, length - copied);
      if (count > 0) { result.set(value.subarray(begin, begin + count), copied); copied += count; }
      seen += value.length;
    }
  } finally { await reader.cancel(); }
  if (copied !== length) throw new Error("文件响应截断");
  return result;
}
export class HttpFileSystem {
  constructor(base, { writable = false, credentials = "same-origin" } = {}) {
    this.base = new URL(base, globalThis.location?.href);
    if (!["http:", "https:"].includes(this.base.protocol)) throw new Error("HTTP 地址无效");
    if (!this.base.pathname.endsWith("/")) this.base.pathname += "/";
    this.writable = writable;
    this.credentials = credentials;
    this.versions = new Map();
  }
  url(path) {
    validPath(path);
    return new URL(path.split("/").map(encodeURIComponent).join("/"), this.base);
  }
  async metadata(path, signal) {
    const response = await fetch(this.url(path), { method: "HEAD", credentials: this.credentials, cache: "no-store", signal });
    if (!response.ok) throw new Error("文件元信息读取失败 · HTTP " + response.status);
    const raw = response.headers.get("content-length");
    const length = Number(raw);
    if (raw === null || !Number.isSafeInteger(length) || length < 0) throw new Error("HTTP 服务未提供有效 Content-Length");
    const version = versionOf(response);
    this.versions.set(path, version);
    return { length, version, writable: this.writable };
  }
  async readRange(path, offset, length, signal) {
    if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isInteger(length) || length < 0 || length > MAX_READ)
      throw new Error("文件读取范围无效");
    if (!length) return new Uint8Array();
    const expected = this.versions.get(path);
    const headers = { Range: `bytes=${offset}-${offset + length - 1}` };
    if (expected) headers["If-Range"] = expected;
    const response = await fetch(this.url(path), { headers, signal, credentials: this.credentials, cache: "no-store" });
    if (response.status !== 200 && response.status !== 206) throw new Error("文件范围读取失败 · HTTP " + response.status);
    const version = versionOf(response);
    if (expected && version !== expected) { await response.body?.cancel(); throw new Error("读取期间文件版本发生变化"); }
    if (response.status === 206) {
      const match = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get("content-range") || "");
      if (!match || Number(match[1]) !== offset || Number(match[2]) !== offset + length - 1 || Number(match[3]) < offset + length) {
        await response.body?.cancel(); throw new Error("HTTP Content-Range 无效");
      }
      return boundedBody(response, 0, length);
    }
    return boundedBody(response, offset, length);
  }
  async readAll(path, signal) {
    const response = await fetch(this.url(path), { signal, credentials: this.credentials, cache: "no-store" });
    if (!response.ok) throw new Error("文件读取失败 · " + path + " · HTTP " + response.status);
    const version = versionOf(response);
    this.versions.set(path, version);
    return new Uint8Array(await response.arrayBuffer());
  }
  async write(path, bytes, expected, signal) {
    if (!this.writable) throw new Error("HTTP 存储为只读");
    const headers = { "Content-Type": "application/octet-stream" };
    if (expected) {
      if (expected.startsWith('"') && !expected.startsWith('W/')) headers["If-Match"] = expected;
      else if (Number.isFinite(Date.parse(expected))) headers["If-Unmodified-Since"] = expected;
      else throw new Error("HTTP 服务缺少可用于保存冲突检查的版本标识");
    } else headers["If-None-Match"] = "*";
    const response = await fetch(this.url(path), { method: "PUT", body: bytes, headers, signal, credentials: this.credentials });
    if (response.status === 412 || response.status === 409) throw new Error("保存冲突，远端文件已变化");
    if (!response.ok) throw new Error("保存失败 · HTTP " + response.status);
    const v = versionOf(response);
    if (v) this.versions.set(path, v);
  }
  async remove(path, signal) {
    if (!this.writable) throw new Error("HTTP 存储为只读");
    const response = await fetch(this.url(path), { method: "DELETE", signal, credentials: this.credentials });
    if (!response.ok && response.status !== 404) throw new Error("删除失败 · HTTP " + response.status);
    this.versions.delete(path);
  }
}
export function metadataBytes(metadata) {
  const version = encoder.encode(metadata.version);
  const bytes = new Uint8Array(16 + version.length);
  const view = new DataView(bytes.buffer);
  view.setBigUint64(0, BigInt(metadata.length), true);
  view.setUint32(8, version.length, true);
  bytes.set(version, 12);
  view.setUint32(12 + version.length, Number(metadata.writable), true);
  return bytes;
}
export async function readCooked(fs, path, signal) {
  const bytes = await fs.readAll(path, signal);
  return isZstdFrame(bytes) ? getSharedZstdPool().decode(bytes, signal) : bytes;
}

export function fileImports(memory, mounts) {
  let next = 1;
  const jobs = new Map(), decoder = new TextDecoder();
  const text = (pointer, length) => decoder.decode(new Uint8Array(memory().buffer, pointer, length));
  return {
    fs_start(mount, op, pathPtr, pathLength, offset, length, dataPtr, dataLength, versionPtr, versionLength) {
      const id = next++, controller = new AbortController();
      const job = { status: -1, controller, bytes: new Uint8Array() };
      jobs.set(id, job);
      const path = text(pathPtr, pathLength), version = text(versionPtr, versionLength);
      const data = new Uint8Array(memory().buffer, dataPtr, dataLength).slice();
      Promise.resolve().then(async () => {
        const fs = mounts.get(mount);
        if (!fs) throw new Error("文件来源不存在");
        if (op === 0) return metadataBytes(await fs.metadata(path, controller.signal));
        if (op === 1) return fs.readRange(path, offset, length, controller.signal);
        if (op === 2) { await fs.write(path, data, version || null, controller.signal); return new Uint8Array(); }
        if (op === 3) return readCooked(fs, path, controller.signal);
        throw new Error("文件操作不支持");
      }).then(bytes => {
        if (jobs.has(id)) { job.bytes = bytes; job.status = bytes.length; }
      }, error => { if (jobs.has(id)) { job.bytes = encoder.encode(error.message); job.status = -2; } });
      return id;
    },
    fs_status(id) { return jobs.get(id)?.status ?? -2; },
    fs_copy_chunk(id, offset, pointer, capacity) {
      const bytes = jobs.get(id)?.bytes || encoder.encode("文件请求已取消");
      const start = Math.max(0, Math.min(offset >>> 0, bytes.length));
      const size = Math.min(bytes.length - start, capacity >>> 0);
      if (size > 0) new Uint8Array(memory().buffer, pointer, size).set(bytes.subarray(start, start + size));
      return size;
    },
    fs_copy(id, pointer, capacity) {
      const bytes = jobs.get(id)?.bytes || encoder.encode("文件请求已取消");
      const size = Math.min(bytes.length, capacity >>> 0);
      if (size > 0) new Uint8Array(memory().buffer, pointer, size).set(bytes.subarray(0, size));
      return size;
    },
    fs_close(id) { jobs.get(id)?.controller.abort(); jobs.delete(id); },
  };
}

let imports;
export function installFileImports(next) { imports = next; }
export function fs_start(...args) { return imports.fs_start(...args); }
export function fs_status(...args) { return imports.fs_status(...args); }
export function fs_copy(...args) { return imports.fs_copy(...args); }
export function fs_copy_chunk(...args) { return imports.fs_copy_chunk(...args); }
export function fs_close(...args) { return imports.fs_close(...args); }
