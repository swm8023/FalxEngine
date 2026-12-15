/**
 * Dedicated Web Worker for FalxEngine Profiler.
 * Performs all binary decoding, dictionary management, bounded circular buffering,
 * local streaming recording (FileSystemFileHandle / OPFS), `File.slice()` playback,
 * viewport culling, curve downsampling, search, and Call Tree / Bottom-up / Hotspots aggregation
 * completely off the main UI & rendering thread.
 */
import {
  CHUNK_HEADER_BYTES,
  decodeChunkHeader,
  type SessionHeaderPayload,
} from "./profilerBinary.ts";
import {
  ProfilerStoreCore,
  type FrameDetailsResult,
  type RangeAnalysisResult,
  type StoredScope,
  type ViewportQueryResult,
} from "./profilerStoreCore.ts";
import {
  IndexedPlaybackReader,
  StreamingFileRecorder,
  createFileHandleSink,
  createMemorySink,
  createOpfsSink,
  type OpenedPlaybackFile,
  type RecorderStats,
} from "./profilerStorage.ts";

export interface RemoteTargetInfo {
  host: string;
  port: number;
  targetKind: string;
  platform: string;
  targetName: string;
  adapterName: string;
  gpuTimestamps: boolean;
  gpuCalibrated: boolean;
}

export interface RemoteWebInstance {
  id: string;
  label: string;
  userAgent: string;
  connectedAtMs: number;
  capturing: boolean;
}

export type WorkerRequest =
  | { id: number; type: "reset"; boundedMode?: boolean }
  | { id: number; type: "ingestLocalBuffer"; buffer: ArrayBuffer }
  | {
      id: number;
      type: "queryViewport";
      viewStartNs: number;
      viewEndNs: number;
      canvasWidthPx: number;
      searchQuery: string;
    }
  | { id: number; type: "analyzeRange"; rangeStartNs: number; rangeEndNs: number }
  | { id: number; type: "getScopeDetails"; uid: number }
  | {
      id: number;
      type: "getFrameDetails";
      frameId?: number;
      timeNs?: number;
      rangeStartNs?: number;
      rangeEndNs?: number;
    }
  | { id: number; type: "getFrameByIndex"; index: number }
  | { id: number; type: "exportWindow" }
  | {
      id: number;
      type: "startRecording";
      fileHandle?: FileSystemFileHandle;
      fileName?: string;
    }
  | { id: number; type: "stopRecording" }
  | { id: number; type: "openPlaybackFile"; file: File }
  | { id: number; type: "remoteConnect"; wsUrl: string; host: string; port: number }
  | { id: number; type: "remoteDisconnect" }
  | { id: number; type: "remoteListInstances" }
  | { id: number; type: "remoteSelectInstance"; instanceId: string }
  | { id: number; type: "remoteStart"; categoryMaskLo: number; categoryMaskHi: number }
  | { id: number; type: "remoteStop" }
  | { id: number; type: "remoteSetCategories"; categoryMaskLo: number; categoryMaskHi: number };

export type WorkerPushEvent =
  | { type: "remoteConnected"; info: RemoteTargetInfo; instances: RemoteWebInstance[] }
  | { type: "remoteDisconnected"; unexpected: boolean; reason?: string }
  | { type: "remoteInstances"; instances: RemoteWebInstance[] }
  | { type: "remoteStatus"; state: string; sessionId: number; instanceId?: string | null }
  | { type: "remoteError"; message: string }
  | { type: "recordingError"; message: string }
  | { type: "dataUpdated"; totalFrames: number; minTimeNs: number; maxTimeNs: number; recorder: RecorderStats | null };

const store = new ProfilerStoreCore({ maxFrames: 600, maxBytes: 64 * 1024 * 1024 });
let recorder: StreamingFileRecorder | null = null;
let playbackReader: IndexedPlaybackReader | null = null;
let remoteWs: WebSocket | null = null;

function postEvent(ev: WorkerPushEvent): void {
  self.postMessage({ kind: "event", event: ev });
}

function postReply(id: number, ok: boolean, data?: unknown, error?: string, transfer?: Transferable[]): void {
  if (transfer && transfer.length > 0) {
    (self as unknown as Worker).postMessage({ kind: "reply", id, ok, data, error }, transfer);
  } else {
    self.postMessage({ kind: "reply", id, ok, data, error });
  }
}

async function feedRawStreamBytes(bytes: Uint8Array): Promise<void> {
  if (bytes.byteLength === 0) return;
  store.ingestBytes(bytes);

  // If streaming recording is active, write each raw chunk asynchronously to local sink.
  if (recorder && recorder.stats.active) {
    let offset = 0;
    while (offset + CHUNK_HEADER_BYTES <= bytes.byteLength) {
      let len = 0;
      try {
        const hdr = decodeChunkHeader(bytes.subarray(offset));
        len = CHUNK_HEADER_BYTES + hdr.payloadLen;
      } catch {
        break;
      }
      if (offset + len > bytes.byteLength) break;
      const slice = bytes.subarray(offset, offset + len);
      offset += len;
      try {
        await recorder.writeRawChunk(slice);
      } catch (err) {
        postEvent({ type: "recordingError", message: (err as Error).message || String(err) });
        break;
      }
    }
  }
}

function closeRemoteWs(): void {
  if (remoteWs) {
    try {
      if (remoteWs.readyState === WebSocket.OPEN) {
        remoteWs.send(JSON.stringify({ type: "disconnect" }));
      }
      remoteWs.close();
    } catch {}
    remoteWs = null;
  }
}

self.onmessage = async (ev: MessageEvent<WorkerRequest>) => {
  const msg = ev.data;
  try {
    switch (msg.type) {
      case "reset": {
        playbackReader = null;
        store.reset(msg.boundedMode ?? true);
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "ingestLocalBuffer": {
        const bytes = new Uint8Array(msg.buffer);
        await feedRawStreamBytes(bytes);
        postReply(msg.id, true, {
          totalFrames: store.getFrameCount(),
          minTimeNs: Number.isFinite(store.minTimeNs) ? store.minTimeNs : 0,
          maxTimeNs: store.maxTimeNs,
          recorder: recorder?.stats ?? null,
        });
        return;
      }

      case "queryViewport": {
        if (playbackReader) {
          await playbackReader.ensureRangeLoaded(store, msg.viewStartNs, msg.viewEndNs);
        }
        const res: ViewportQueryResult = store.queryViewport(
          msg.viewStartNs,
          msg.viewEndNs,
          msg.canvasWidthPx,
          msg.searchQuery
        );
        postReply(msg.id, true, {
          viewport: res,
          playback: playbackReader?.summary() ?? null,
          recorder: recorder?.stats ?? null,
        });
        return;
      }

      case "analyzeRange": {
        if (playbackReader) {
          await playbackReader.ensureRangeLoaded(store, msg.rangeStartNs, msg.rangeEndNs);
        }
        const res: RangeAnalysisResult = store.analyzeRange(msg.rangeStartNs, msg.rangeEndNs);
        postReply(msg.id, true, res);
        return;
      }

      case "getScopeDetails": {
        const scope: StoredScope | null = store.getScopeByUid(msg.uid);
        postReply(msg.id, true, scope);
        return;
      }

      case "getFrameDetails": {
        if (playbackReader && msg.timeNs !== undefined) {
          const pad = 25_000_000;
          await playbackReader.ensureRangeLoaded(store, Math.max(0, msg.timeNs - pad), msg.timeNs + pad);
        }
        const details: FrameDetailsResult = store.getFrameDetails({
          frameId: msg.frameId,
          timeNs: msg.timeNs,
          rangeStartNs: msg.rangeStartNs,
          rangeEndNs: msg.rangeEndNs,
        });
        postReply(msg.id, true, details);
        return;
      }

      case "getFrameByIndex": {
        const frame = store.getFrameByIndex(msg.index);
        postReply(msg.id, true, frame);
        return;
      }

      case "exportWindow": {
        const fileBytes = store.exportCircularWindowFile();
        const ab = fileBytes.buffer.slice(
          fileBytes.byteOffset,
          fileBytes.byteOffset + fileBytes.byteLength
        );
        postReply(msg.id, true, { buffer: ab }, undefined, [ab]);
        return;
      }

      case "startRecording": {
        if (recorder && recorder.stats.active) {
          await recorder.finish();
        }
        const fileName = msg.fileName || `falx-profile-${Date.now()}.fprof`;
        const sink = msg.fileHandle
          ? await createFileHandleSink(msg.fileHandle, `本机磁盘 (${fileName})`)
          : (await createOpfsSink(fileName)) ?? createMemorySink();
        const sid = store.sessionId || 1;
        recorder = new StreamingFileRecorder(sid, sink);
        const header: SessionHeaderPayload = store.sessionHeader
          ? { ...store.sessionHeader, metadata: store.getFullMetadata() }
          : {
              platform: 1,
              gpuClockCalibrated: false,
              capabilities: 0,
              clockOriginNs: Number.isFinite(store.minTimeNs) ? store.minTimeNs : 0,
              clockFreqHz: 1_000_000_000,
              targetName: "Falx Profiler",
              adapterName: "",
              sentinel: "FALX_PROFILER_RUNTIME_V1",
              metadata: store.getFullMetadata(),
            };
        await recorder.writeBootstrapHeader(header);
        postReply(msg.id, true, recorder.stats);
        return;
      }

      case "stopRecording": {
        if (!recorder) {
          postReply(msg.id, true, { bytesWritten: 0, chunksWritten: 0, buffer: null });
          return;
        }
        const activeRec = recorder;
        recorder = null;
        const done = await activeRec.finish();
        if (done.downloadBytes) {
          const ab = done.downloadBytes.buffer.slice(
            done.downloadBytes.byteOffset,
            done.downloadBytes.byteOffset + done.downloadBytes.byteLength
          );
          postReply(
            msg.id,
            true,
            { bytesWritten: done.bytesWritten, chunksWritten: done.chunksWritten, buffer: ab },
            undefined,
            [ab]
          );
        } else {
          postReply(msg.id, true, {
            bytesWritten: done.bytesWritten,
            chunksWritten: done.chunksWritten,
            buffer: null,
          });
        }
        return;
      }

      case "openPlaybackFile": {
        playbackReader = new IndexedPlaybackReader(msg.file);
        const opened: OpenedPlaybackFile = await playbackReader.open(store);
        postReply(msg.id, true, opened);
        return;
      }

      case "remoteConnect": {
        closeRemoteWs();
        const ws = new WebSocket(msg.wsUrl);
        ws.binaryType = "arraybuffer";
        remoteWs = ws;
        ws.onopen = () => {
          ws.send(JSON.stringify({ type: "connect", host: msg.host, port: msg.port }));
        };
        ws.onmessage = async (event) => {
          if (typeof event.data === "string") {
            let parsed: Record<string, unknown>;
            try {
              parsed = JSON.parse(event.data);
            } catch {
              return;
            }
            if (parsed.type === "connected") {
              const ack = (parsed.ack || {}) as Record<string, unknown>;
              postEvent({
                type: "remoteConnected",
                info: {
                  host: msg.host,
                  port: msg.port,
                  targetKind: String(ack.targetKind || "native"),
                  platform: String(ack.platform || "unknown"),
                  targetName: String(ack.targetName || ""),
                  adapterName: String(ack.adapterName || ""),
                  gpuTimestamps: Boolean(ack.gpuTimestamps),
                  gpuCalibrated: Boolean(ack.gpuCalibrated),
                },
                instances: (ack.instances as RemoteWebInstance[]) || [],
              });
            } else if (parsed.type === "instances") {
              postEvent({
                type: "remoteInstances",
                instances: (parsed.instances as RemoteWebInstance[]) || [],
              });
            } else if (parsed.type === "status") {
              const st = (parsed.status || {}) as Record<string, unknown>;
              postEvent({
                type: "remoteStatus",
                state: String(st.state || "standby"),
                sessionId: Number(st.sessionId || 0),
                instanceId: (st.instanceId as string | null | undefined) ?? null,
              });
            } else if (parsed.type === "disconnected") {
              postEvent({
                type: "remoteDisconnected",
                unexpected: Boolean(parsed.unexpected),
                reason: parsed.reason ? String(parsed.reason) : undefined,
              });
            } else if (parsed.type === "error") {
              postEvent({
                type: "remoteError",
                message: String(parsed.message || "远端错误"),
              });
            }
          } else if (event.data instanceof ArrayBuffer) {
            await feedRawStreamBytes(new Uint8Array(event.data));
            postEvent({
              type: "dataUpdated",
              totalFrames: store.getFrameCount(),
              minTimeNs: Number.isFinite(store.minTimeNs) ? store.minTimeNs : 0,
              maxTimeNs: store.maxTimeNs,
              recorder: recorder?.stats ?? null,
            });
          }
        };
        ws.onerror = () => {
          postEvent({ type: "remoteError", message: "无法连接到编辑器后端 Profiler 桥接 WebSocket" });
        };
        ws.onclose = () => {
          if (remoteWs === ws) {
            remoteWs = null;
            postEvent({ type: "remoteDisconnected", unexpected: false });
          }
        };
        postReply(msg.id, true, { connecting: true });
        return;
      }

      case "remoteDisconnect": {
        closeRemoteWs();
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "remoteListInstances": {
        remoteWs?.send(JSON.stringify({ type: "listInstances" }));
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "remoteSelectInstance": {
        remoteWs?.send(JSON.stringify({ type: "selectInstance", instanceId: msg.instanceId }));
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "remoteStart": {
        playbackReader = null;
        store.reset(true);
        remoteWs?.send(
          JSON.stringify({
            type: "start",
            categoryMaskLo: msg.categoryMaskLo,
            categoryMaskHi: msg.categoryMaskHi,
          })
        );
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "remoteStop": {
        remoteWs?.send(JSON.stringify({ type: "stop" }));
        postReply(msg.id, true, { ok: true });
        return;
      }

      case "remoteSetCategories": {
        remoteWs?.send(
          JSON.stringify({
            type: "setCategories",
            categoryMaskLo: msg.categoryMaskLo,
            categoryMaskHi: msg.categoryMaskHi,
          })
        );
        postReply(msg.id, true, { ok: true });
        return;
      }
    }
  } catch (err) {
    postReply(msg.id, false, undefined, (err as Error).message || String(err));
  }
};
