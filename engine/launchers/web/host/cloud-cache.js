import { HttpFileSystem, MAX_READ } from "./file-system.js";

const store = "assets";
const cooked = /^\.falx\/cache\/web\/[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}\.fcook$/;

function openCache() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open("falx-cloud-v1", 1);
    const timer = setTimeout(reject, 3000);
    request.onupgradeneeded = () => request.result.createObjectStore(store);
    request.onerror = request.onblocked = reject;
    request.onsuccess = () => {
      clearTimeout(timer);
      const db = request.result;
      db.onversionchange = () => db.close();
      resolve(db);
    };
  }).catch(() => null);
}

function transaction(db, key, record, signal) {
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    const tx = db.transaction(store, record ? "readwrite" : "readonly");
    const table = tx.objectStore(store);
    const request = record ? table.put(record, key) : table.get(key);
    const abort = () => {
      try { tx.abort(); } catch { /* transaction already committing */ }
    };
    const timer = setTimeout(abort, 3000);
    signal?.addEventListener("abort", abort, { once: true });
    tx.oncomplete = tx.onabort = (event) => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      if (event.type === "abort") reject(tx.error);
      else resolve(request.result);
    };
  }).catch(() => null);
}

async function digest(bytes) {
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(hash, b => b.toString(16).padStart(2, "0")).join("");
}

// Only release cloud packages mount this filesystem. The host validates the
// cooked payload before forwarding it. The browser stores the original bytes.
export class CloudFileSystem extends HttpFileSystem {
  constructor(base, namespace, release = null) {
    super(base);
    if (this.base.origin !== location.origin || !/^[0-9a-f]{64}$/.test(namespace))
      throw new Error("云包启动清单无效");
    this.namespace = namespace;
    if (release && !/^[0-9a-f]{64}$/.test(release.id)) throw new Error("无效的云版本");
    this.release = release;
    this.db = globalThis.crypto?.subtle ? openCache() : null;
  }

  async readAll(path, signal) {
    if (!cooked.test(path)) throw new Error("无效的云资源路径");
    const uid = path.slice(".falx/cache/web/".length, -".fcook".length);
    return this.readObject(path, uid, signal);
  }

  async readObject(path, name, signal) {
    const release = this.release;
    const item = release && (name === "gameplay" || name === "shaders" ? release[name] : release.assets[name]);
    if (release && (!item || !/^[0-9a-f]{64}$/.test(item.hash) || !Number.isSafeInteger(item.size) ||
        item.size < 1 || item.size > MAX_READ)) throw new Error("发布清单缺少资源 " + name);
    if (release) path = "cloud/" + release.id + "/" + name;
    const key = this.namespace + "/" + (item?.hash ?? path);
    const db = await this.db;
    const saved = db && await transaction(db, key, null, signal);
    if (saved?.bytes instanceof Uint8Array && saved.length === saved.bytes.length &&
        (!item || (saved.length === item.size && saved.digest === item.hash)) &&
        saved.length > 0 && saved.length <= MAX_READ && saved.digest === await digest(saved.bytes)) {
      signal?.throwIfAborted();
      return saved.bytes;
    }
    for (let attempt = 0; ; attempt++) {
      signal?.throwIfAborted();
      const controller = new AbortController();
      const abort = () => controller.abort();
      const timer = setTimeout(abort, 35000);
      signal?.addEventListener("abort", abort, { once: true });
      try {
        const response = await fetch(this.url(path), {
          cache: "no-store", redirect: "error", credentials: "omit", signal: controller.signal,
        });
        const length = Number(response.headers.get("content-length"));
        const tag = response.headers.get("etag");
        if (!response.ok || !Number.isSafeInteger(length) || length < 1 || length > MAX_READ)
          throw new Error("云资源读取失败 · HTTP " + response.status);
        if (item && (item.size !== length || tag !== '"' + item.hash + '"')) throw new Error("云资源版本不匹配");
        const bytes = new Uint8Array(await response.arrayBuffer());
        if (bytes.length !== length) throw new Error("云资源响应截断");
        if (globalThis.crypto?.subtle) {
          const hash = await digest(bytes);
          if (tag !== '"' + hash + '"') throw new Error("云资源校验失败");
          if (db) await transaction(db, key, { bytes, length, digest: hash }, signal);
        }
        signal?.throwIfAborted();
        return bytes;
      } catch (error) {
        if (attempt || signal?.aborted) throw error;
      } finally {
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
      }
    }
  }
}
