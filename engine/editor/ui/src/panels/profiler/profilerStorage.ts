import {
  CHUNK_FLAG,
  CHUNK_HEADER_BYTES,
  CHUNK_KIND,
  FILE_FOOTER_BYTES,
  NO_FRAME,
  decodeChunk,
  decodeConcatenatedChunks,
  decodeFileFooter,
  encodeChunk,
  encodeFileIndexAndFooter,
  type DecodedChunk,
  type FileIndexEntry,
  type FileIndexPayload,
  type SessionHeaderPayload,
} from "./profilerBinary.ts";
import { ProfilerStoreCore, selectIndexEntriesForRange } from "./profilerStoreCore.ts";

export interface RecordingWriteSink {
  readonly label: string;
  write(bytes: Uint8Array): Promise<void>;
  close(): Promise<void>;
  readAllForDownload?(): Promise<Uint8Array | null>;
}

export interface SliceableFile {
  readonly size: number;
  readonly name?: string;
  slice(start: number, end: number): { arrayBuffer(): Promise<ArrayBuffer> };
}

export interface RecorderStats {
  active: boolean;
  sinkLabel: string;
  bytesWritten: number;
  chunksWritten: number;
  failedError: string | null;
}

/**
 * Streams `FLXPF001` chunks incrementally to a local sink (direct FileSystemFileHandle,
 * Worker OPFS, or memory fallback) and finalizes an EOF `FileIndex` + `FLXPFIDX` footer.
 */
export class StreamingFileRecorder {
  private readonly sink: RecordingWriteSink;
  private readonly sessionId: number;
  private entries: FileIndexEntry[] = [];
  private offset = 0;
  private dictChunkOffset = 0;
  private dictChunkLen = 0;
  private lastSeq = 0;
  private closed = false;
  private failedError: string | null = null;

  constructor(sessionId: number, sink: RecordingWriteSink) {
    this.sessionId = sessionId;
    this.sink = sink;
  }

  get stats(): RecorderStats {
    return {
      active: !this.closed && this.failedError === null,
      sinkLabel: this.sink.label,
      bytesWritten: this.offset,
      chunksWritten: this.entries.length,
      failedError: this.failedError,
    };
  }

  async writeBootstrapHeader(header: SessionHeaderPayload): Promise<void> {
    const raw = encodeChunk(
      this.sessionId,
      0,
      CHUNK_FLAG.DictSnapshot,
      Number.POSITIVE_INFINITY,
      0,
      { kind: "sessionHeader", data: header }
    );
    await this.writeRawChunk(raw);
  }

  async writeRawChunk(raw: Uint8Array): Promise<void> {
    if (this.closed || this.failedError !== null || raw.byteLength === 0) return;
    try {
      const { chunk } = decodeChunk(raw);
      let frameMin = NO_FRAME;
      let frameMax = NO_FRAME;
      if (chunk.payload.kind === "eventBatch") {
        let minF = Number.POSITIVE_INFINITY;
        let maxF = -1;
        const obs = (f: number) => {
          if (f >= 0) {
            minF = Math.min(minF, f);
            maxF = Math.max(maxF, f);
          }
        };
        for (const s of chunk.payload.data.cpuScopes) obs(s.frameId);
        for (const g of chunk.payload.data.gpuScopes) obs(g.frameId);
        for (const c of chunk.payload.data.counters) obs(c.frameId);
        for (const m of chunk.payload.data.markers) obs(m.frameId);
        for (const f of chunk.payload.data.frames) obs(f.frameId);
        if (Number.isFinite(minF)) {
          frameMin = minF;
          frameMax = maxF;
        }
      }
      if (chunk.header.chunkKind === CHUNK_KIND.SessionHeader && this.dictChunkLen === 0) {
        this.dictChunkOffset = this.offset;
        this.dictChunkLen = raw.byteLength;
      }
      await this.sink.write(raw);
      this.entries.push({
        offset: this.offset,
        length: raw.byteLength,
        chunkKind: chunk.header.chunkKind,
        flags: chunk.header.flags & 0xffff,
        seq: chunk.header.seq,
        minTimeNs: chunk.header.minTimeNs,
        maxTimeNs: chunk.header.maxTimeNs,
        frameMin,
        frameMax,
      });
      this.lastSeq = Math.max(this.lastSeq, chunk.header.seq);
      this.offset += raw.byteLength;
    } catch (err) {
      this.failedError = `录制写入失败 (偏移 ${this.offset} 字节): ${(err as Error).message || String(err)}`;
      this.closed = true;
      try {
        await this.sink.close();
      } catch {}
      throw new Error(this.failedError);
    }
  }

  async finish(): Promise<{ bytesWritten: number; chunksWritten: number; downloadBytes: Uint8Array | null }> {
    if (this.closed) {
      const downloadBytes = this.sink.readAllForDownload ? await this.sink.readAllForDownload() : null;
      return { bytesWritten: this.offset, chunksWritten: this.entries.length, downloadBytes };
    }
    this.closed = true;
    try {
      const tail = encodeFileIndexAndFooter(this.sessionId, this.lastSeq + 1, this.offset, {
        dictChunkOffset: this.dictChunkOffset,
        dictChunkLen: this.dictChunkLen,
        entries: this.entries,
      });
      await this.sink.write(tail);
      this.offset += tail.byteLength;
      await this.sink.close();
      const downloadBytes = this.sink.readAllForDownload ? await this.sink.readAllForDownload() : null;
      return { bytesWritten: this.offset, chunksWritten: this.entries.length, downloadBytes };
    } catch (err) {
      this.failedError = `录制收尾写入索引失败 (偏移 ${this.offset} 字节): ${(err as Error).message || String(err)}`;
      try {
        await this.sink.close();
      } catch {}
      throw new Error(this.failedError);
    }
  }
}

export interface OpenedPlaybackFile {
  fileName: string;
  fileSize: number;
  indexed: boolean;
  truncated: boolean;
  truncatedAtOffset: number | null;
  totalEntries: number;
  loadedEntries: number;
  bytesReadTotal: number;
  minTimeNs: number;
  maxTimeNs: number;
}

/**
 * Demand-paged `.fprof` reader backed by `File.slice()` so large recordings can be
 * browsed and seeked by time window without loading the entire file into memory.
 */
export class IndexedPlaybackReader {
  private readonly file: SliceableFile;
  private index: FileIndexPayload | null = null;
  private loadedOffsets = new Set<number>();
  private bytesReadTotal = 0;
  private truncated = false;
  private truncatedAtOffset: number | null = null;
  private minTimeNs = Number.POSITIVE_INFINITY;
  private maxTimeNs = 0;

  constructor(file: SliceableFile) {
    this.file = file;
  }

  private async readRange(start: number, end: number): Promise<Uint8Array> {
    const ab = await this.file.slice(start, end).arrayBuffer();
    this.bytesReadTotal += ab.byteLength;
    return new Uint8Array(ab);
  }

  async open(store: ProfilerStoreCore): Promise<OpenedPlaybackFile> {
    store.reset(false);
    this.loadedOffsets.clear();
    this.bytesReadTotal = 0;
    this.truncated = false;
    this.truncatedAtOffset = null;
    this.minTimeNs = Number.POSITIVE_INFINITY;
    this.maxTimeNs = 0;

    if (this.file.size === 0) {
      throw new Error("空的 Profiler 录制文件");
    }

    // Attempt O(1) indexed open from 24-byte EOF footer.
    if (this.file.size >= FILE_FOOTER_BYTES + CHUNK_HEADER_BYTES) {
      const tail = await this.readRange(this.file.size - FILE_FOOTER_BYTES, this.file.size);
      const footer = decodeFileFooter(tail, this.file.size);
      if (footer) {
        const idxRaw = await this.readRange(
          footer.indexOffset,
          footer.indexOffset + footer.indexTotalLen
        );
        const { chunk } = decodeChunk(idxRaw);
        if (chunk.payload.kind === "fileIndex") {
          this.index = chunk.payload.data;
          for (const e of this.index.entries) {
            if (Number.isFinite(e.minTimeNs)) this.minTimeNs = Math.min(this.minTimeNs, e.minTimeNs);
            if (e.maxTimeNs > 0) this.maxTimeNs = Math.max(this.maxTimeNs, e.maxTimeNs);
          }
          // Load dictionary/header + metadata chunks upfront, plus initial preview window.
          const metaEntries = this.index.entries.filter(
            (e) =>
              e.chunkKind === CHUNK_KIND.SessionHeader ||
              e.chunkKind === CHUNK_KIND.MetadataDelta
          );
          for (const entry of metaEntries) {
            await this.loadEntry(entry, store);
          }
          // Load initial first few EventBatch chunks so overview and first view populate immediately.
          const firstBatches = this.index.entries
            .filter((e) => e.chunkKind === CHUNK_KIND.EventBatch)
            .slice(0, 6);
          for (const entry of firstBatches) {
            await this.loadEntry(entry, store);
          }
          return this.summary();
        }
      }
    }

    // Fallback: sequential scan for unindexed or truncated files.
    const allBytes = await this.readRange(0, this.file.size);
    const decoded = decodeConcatenatedChunks(allBytes);
    this.truncated = decoded.truncated;
    this.truncatedAtOffset = decoded.truncatedAtOffset;
    if (decoded.truncated) store.truncated = true;
    for (const ch of decoded.chunks) {
      store.ingestDecodedChunk(ch, null);
    }
    this.minTimeNs = store.minTimeNs;
    this.maxTimeNs = store.maxTimeNs;
    return this.summary();
  }

  async ensureRangeLoaded(
    store: ProfilerStoreCore,
    rangeStartNs: number,
    rangeEndNs: number
  ): Promise<number> {
    if (!this.index) return 0;
    const needed = selectIndexEntriesForRange(this.index, rangeStartNs, rangeEndNs);
    let newlyLoaded = 0;
    for (const entry of needed) {
      if (this.loadedOffsets.has(entry.offset)) continue;
      await this.loadEntry(entry, store);
      newlyLoaded += 1;
    }
    return newlyLoaded;
  }

  private async loadEntry(entry: FileIndexEntry, store: ProfilerStoreCore): Promise<void> {
    if (this.loadedOffsets.has(entry.offset)) return;
    const bytes = await this.readRange(entry.offset, entry.offset + entry.length);
    const { chunk } = decodeChunk(bytes);
    store.ingestDecodedChunk(chunk, null);
    this.loadedOffsets.add(entry.offset);
  }

  summary(): OpenedPlaybackFile {
    return {
      fileName: this.file.name || "recording.fprof",
      fileSize: this.file.size,
      indexed: this.index !== null,
      truncated: this.truncated,
      truncatedAtOffset: this.truncatedAtOffset,
      totalEntries: this.index ? this.index.entries.length : 0,
      loadedEntries: this.loadedOffsets.size,
      bytesReadTotal: this.bytesReadTotal,
      minTimeNs: Number.isFinite(this.minTimeNs) ? this.minTimeNs : 0,
      maxTimeNs: this.maxTimeNs,
    };
  }
}

/** Creates a local sink backed by a `FileSystemFileHandle` (from `showSaveFilePicker`). */
export async function createFileHandleSink(
  handle: FileSystemFileHandle,
  label = "本机磁盘 (.fprof)"
): Promise<RecordingWriteSink> {
  const writable = await handle.createWritable();
  return {
    label,
    async write(bytes: Uint8Array) {
      await writable.write(bytes as unknown as BufferSource);
    },
    async close() {
      await writable.close();
    },
  };
}

/** Creates a Worker OPFS sink (zero popup, browser-local disk storage, exportable as `.fprof`). */
export async function createOpfsSink(filename: string): Promise<RecordingWriteSink | null> {
  try {
    const storage = (globalThis as unknown as { navigator?: { storage?: StorageManager } }).navigator
      ?.storage;
    if (!storage || typeof storage.getDirectory !== "function") return null;
    const root = await storage.getDirectory();
    const fh = await root.getFileHandle(filename, { create: true });
    // Prefer Worker synchronous access handle when available.
    const maybeSync = (fh as unknown as {
      createSyncAccessHandle?: () => Promise<{
        truncate(size: number): void;
        write(data: Uint8Array, opts?: { at?: number }): number;
        flush(): void;
        close(): void;
        getSize(): number;
      }>;
    }).createSyncAccessHandle;
    if (typeof maybeSync === "function") {
      const syncHandle = await maybeSync.call(fh);
      syncHandle.truncate(0);
      let cursor = 0;
      return {
        label: `本机 OPFS (${filename})`,
        async write(bytes: Uint8Array) {
          syncHandle.write(bytes, { at: cursor });
          cursor += bytes.byteLength;
        },
        async close() {
          syncHandle.flush();
          syncHandle.close();
        },
        async readAllForDownload() {
          const f = await fh.getFile();
          return new Uint8Array(await f.arrayBuffer());
        },
      };
    }
    if (typeof fh.createWritable === "function") {
      const writable = await fh.createWritable();
      return {
        label: `本机 OPFS (${filename})`,
        async write(bytes: Uint8Array) {
          await writable.write(bytes as unknown as BufferSource);
        },
        async close() {
          await writable.close();
        },
        async readAllForDownload() {
          const f = await fh.getFile();
          return new Uint8Array(await f.arrayBuffer());
        },
      };
    }
    return null;
  } catch {
    return null;
  }
}

/** Bounded memory sink fallback (also used in Node unit tests). */
export function createMemorySink(maxBytes = 128 * 1024 * 1024): RecordingWriteSink {
  const parts: Uint8Array[] = [];
  let total = 0;
  return {
    label: "内存录制缓冲",
    async write(bytes: Uint8Array) {
      if (total + bytes.byteLength > maxBytes) {
        throw new Error("录制超出内存缓冲上限");
      }
      parts.push(bytes.slice());
      total += bytes.byteLength;
    },
    async close() {},
    async readAllForDownload() {
      const out = new Uint8Array(total);
      let pos = 0;
      for (const p of parts) {
        out.set(p, pos);
        pos += p.byteLength;
      }
      return out;
    },
  };
}
