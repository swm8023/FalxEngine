const ZSTD_MAGIC_0 = 0x28;
const ZSTD_MAGIC_1 = 0xb5;
const ZSTD_MAGIC_2 = 0x2f;
const ZSTD_MAGIC_3 = 0xfd;

export function isZstdFrame(bytes) {
  if (!bytes || bytes.byteLength < 4) return false;
  // Falx FLXZ0001 compressed .fcook envelope (16-byte header + RFC 8878 zstd frame).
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
    bytes[0] === ZSTD_MAGIC_0 &&
    bytes[1] === ZSTD_MAGIC_1 &&
    bytes[2] === ZSTD_MAGIC_2 &&
    bytes[3] === ZSTD_MAGIC_3
  );
}

function abortError(signal) {
  if (signal?.reason) return signal.reason;
  if (typeof DOMException === "function") return new DOMException("Aborted", "AbortError");
  const err = new Error("Aborted");
  err.name = "AbortError";
  return err;
}

function defaultWorkerCount() {
  const cores = Number(globalThis.navigator?.hardwareConcurrency) || 4;
  return Math.min(6, Math.max(4, Math.floor(cores / 2) || 4));
}

export class ZstdWorkerPool {
  constructor({ workerCount = defaultWorkerCount(), workerUrl, decoderUrl } = {}) {
    this.maxWorkers = Math.max(1, Math.min(8, workerCount));
    this.workerUrl = workerUrl || new URL("./zstd-worker.js", import.meta.url);
    this.decoderUrl = decoderUrl || new URL("./zstd-decoder.js", import.meta.url);
    this.workers = [];
    this.idle = [];
    this.queue = [];
    this.nextId = 1;
    this.disposed = false;
    this.workerSupported = typeof Worker === "function";
    this.fallbackDecoderPromise = null;
  }

  prewarm() {
    if (this.disposed || !this.workerSupported) return;
    while (this.workers.length < this.maxWorkers) {
      try {
        const slot = this.spawnSlot();
        this.idle.push(slot);
        slot.worker.postMessage({ id: 0, warm: true });
      } catch {
        break;
      }
    }
  }

  async decode(input, signal) {
    const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
    if (!isZstdFrame(bytes)) return bytes;
    if (signal?.aborted) throw abortError(signal);
    if (this.disposed) throw new Error("ZstdWorkerPool 已释放");
    if (!this.workerSupported) {
      return this.decodeFallback(bytes, signal);
    }
    try {
      return await this.dispatchToWorker(bytes, signal);
    } catch (err) {
      if (signal?.aborted || err?.name === "AbortError") throw err;
      // If module workers cannot spawn in this environment before transfer, degrade gracefully once.
      if (this.workers.length === 0 && bytes.byteLength > 0) {
        this.workerSupported = false;
        return this.decodeFallback(bytes, signal);
      }
      throw err;
    }
  }

  async decodeFallback(bytes, signal) {
    if (signal?.aborted) throw abortError(signal);
    try {
      if (!this.fallbackDecoderPromise) {
        const wasmUrl = new URL("./zstd-decoder_bg.wasm", this.decoderUrl);
        this.fallbackDecoderPromise = import(this.decoderUrl.href).then(async (mod) => {
          await mod.default({ module_or_path: wasmUrl });
          return mod.decode_zstd;
        });
      }
      const decodeFn = await this.fallbackDecoderPromise;
      if (signal?.aborted) throw abortError(signal);
      return decodeFn(bytes);
    } catch {
      // Rust CookedAsset::decode_auto also natively decodes zstd frames; keep bytes intact as last resort.
      return bytes;
    }
  }

  dispatchToWorker(bytes, signal) {
    const transferBuffer =
      bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
        ? bytes.buffer
        : bytes.slice().buffer;
    const byteLength = bytes.byteLength;
    return new Promise((resolve, reject) => {
      const job = {
        id: this.nextId++,
        buffer: transferBuffer,
        byteLength,
        signal,
        aborted: false,
        onAbort: null,
        resolve,
        reject,
      };
      if (signal) {
        job.onAbort = () => {
          job.aborted = true;
          const idx = this.queue.indexOf(job);
          if (idx >= 0) this.queue.splice(idx, 1);
          reject(abortError(signal));
        };
        signal.addEventListener("abort", job.onAbort, { once: true });
      }
      this.queue.push(job);
      this.pump();
    });
  }

  spawnSlot() {
    const worker = new Worker(this.workerUrl, { type: "module" });
    const slot = { worker, active: null };
    worker.onmessage = (event) => {
      const msg = event.data;
      if (msg && msg.warmed) return;
      const job = slot.active;
      slot.active = null;
      if (job) {
        if (job.signal && job.onAbort) {
          job.signal.removeEventListener("abort", job.onAbort);
        }
        if (!job.aborted) {
          if (msg && msg.ok) {
            job.resolve(new Uint8Array(msg.buffer, msg.byteOffset || 0, msg.byteLength));
          } else {
            job.reject(new Error(msg?.error || "zstd worker 解压失败"));
          }
        }
      }
      if (!this.disposed) {
        this.idle.push(slot);
        this.pump();
      }
    };
    worker.onerror = (event) => {
      const job = slot.active;
      slot.active = null;
      this.removeSlot(slot);
      if (job && !job.aborted) {
        if (job.signal && job.onAbort) {
          job.signal.removeEventListener("abort", job.onAbort);
        }
        job.reject(new Error(event?.message || "zstd worker 运行异常"));
      }
      if (!this.disposed) this.pump();
    };
    this.workers.push(slot);
    return slot;
  }

  removeSlot(slot) {
    try {
      slot.worker.terminate();
    } catch {}
    const wIdx = this.workers.indexOf(slot);
    if (wIdx >= 0) this.workers.splice(wIdx, 1);
    const iIdx = this.idle.indexOf(slot);
    if (iIdx >= 0) this.idle.splice(iIdx, 1);
  }

  pump() {
    if (this.disposed) return;
    while (this.queue.length > 0) {
      let slot = this.idle.pop();
      if (!slot) {
        if (this.workers.length >= this.maxWorkers) return;
        try {
          slot = this.spawnSlot();
        } catch (err) {
          const job = this.queue.shift();
          if (job && !job.aborted) {
            if (job.signal && job.onAbort) {
              job.signal.removeEventListener("abort", job.onAbort);
            }
            job.reject(err);
          }
          return;
        }
      }
      const job = this.queue.shift();
      if (!job || job.aborted) {
        this.idle.push(slot);
        continue;
      }
      slot.active = job;
      const buf = job.buffer;
      job.buffer = null;
      slot.worker.postMessage(
        { id: job.id, buffer: buf, byteOffset: 0, byteLength: job.byteLength },
        [buf]
      );
    }
  }

  dispose() {
    this.disposed = true;
    const err = new Error("ZstdWorkerPool 已释放");
    for (const job of this.queue.splice(0)) {
      if (job.signal && job.onAbort) job.signal.removeEventListener("abort", job.onAbort);
      if (!job.aborted) job.reject(err);
    }
    for (const slot of this.workers.splice(0)) {
      const job = slot.active;
      slot.active = null;
      if (job) {
        if (job.signal && job.onAbort) job.signal.removeEventListener("abort", job.onAbort);
        if (!job.aborted) job.reject(err);
      }
      try {
        slot.worker.terminate();
      } catch {}
    }
    this.idle.length = 0;
  }
}

let sharedPool = null;
export function getSharedZstdPool() {
  if (!sharedPool || sharedPool.disposed) {
    sharedPool = new ZstdWorkerPool();
  }
  return sharedPool;
}
