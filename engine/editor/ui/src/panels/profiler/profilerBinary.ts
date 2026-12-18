/**
 * Bit-exact zero-dependency binary codec for FalxEngine Profiler `FLXPF001` (v1),
 * EOF random-access index (`FLXPFIDX`), and 80-byte Viewport HUD binary summary.
 *
 * Byte layout MUST stay bit-exact with `engine/runtime/profiler/protocol.rs`.
 */

export const CHUNK_MAGIC = "FLXPF001";
export const FOOTER_MAGIC = "FLXPFIDX";
export const PROTOCOL_VERSION = 1;
export const CHUNK_HEADER_BYTES = 56;
export const FILE_FOOTER_BYTES = 24;
export const HUD_BINARY_BYTES = 80;
export const NO_FRAME = -1;

export const CHUNK_KIND = {
  SessionHeader: 1,
  MetadataDelta: 2,
  EventBatch: 3,
  SessionEnd: 4,
  FileIndex: 5,
  ExtensionBase: 0x8000,
} as const;

export const CHUNK_FLAG = {
  HasDroppedGap: 1 << 0,
  GpuApproxClock: 1 << 1,
  DictSnapshot: 1 << 2,
  PartialOrTruncated: 1 << 3,
} as const;

export const MODULE_ID = {
  CPU: 0,
  GPU: 1,
  Rendering: 2,
} as const;

export const TRACK_KIND = {
  CpuThread: 0,
  GpuQueue: 1,
  Counter: 2,
  MarkerLane: 3,
} as const;

export const GPU_WORK_KIND = {
  Graphics: 0,
  Compute: 1,
  Copy: 2,
} as const;

export const GPU_SCOPE_FLAG = {
  MergedGroup: 1 << 0,
  DerivedSpan: 1 << 1,
  ApproxClock: 1 << 2,
  TimingMissing: 1 << 3,
} as const;

export const COUNTER_SAMPLE_FLAG = {
  Missing: 1 << 0,
  AddDelta: 1 << 1,
} as const;

export const FRAME_FLAG = {
  HasGpu: 1 << 0,
  GpuApproxAligned: 1 << 1,
  GpuMissing: 1 << 2,
} as const;

export const HUD_FLAG = {
  Valid: 1 << 0,
  GpuSupported: 1 << 1,
  GpuReady: 1 << 2,
  GpuPending: 1 << 3,
  GpuCalibrated: 1 << 4,
  DetailedActive: 1 << 5,
} as const;

export const PLATFORM_NAMES: Record<number, string> = {
  0: "Unknown",
  1: "Web Editor",
  2: "Web Player",
  3: "Windows DX12",
  4: "Windows Vulkan",
  5: "Android Vulkan",
};

export interface HudFrameStats {
  valid: boolean;
  gpuSupported: boolean;
  gpuReady: boolean;
  gpuPending: boolean;
  gpuCalibrated: boolean;
  detailedActive: boolean;
  frameId: number;
  frameMs: number;
  cpuMs: number;
  gameMs: number;
  renderMs: number;
  rhiMs: number;
  gpuMs: number | null;
  drawCalls: number;
  dispatches: number;
  renderPasses: number;
  gpuCoveredPasses: number;
  gpuTotalPasses: number;
  triangles: number;
  gpuFrameId: number;
}

export interface ChunkHeader {
  version: number;
  chunkKind: number;
  flags: number;
  sessionId: number;
  seq: number;
  minTimeNs: number;
  maxTimeNs: number;
  payloadLen: number;
}

export interface StringDef {
  id: number;
  text: string;
}

export interface ModuleDef {
  id: number;
  flags: number;
  colorRgba: number;
  nameStr: number;
}

export interface TrackDef {
  id: number;
  moduleId: number;
  kind: number;
  counterFlags: number;
  colorRgba: number;
  nameStr: number;
  unitStr: number;
  groupStr: number;
  nativeId: number;
}

export interface MetadataDelta {
  strings: StringDef[];
  modules: ModuleDef[];
  tracks: TrackDef[];
}

export interface SessionHeaderPayload {
  platform: number;
  gpuClockCalibrated: boolean;
  capabilities: number;
  clockOriginNs: number;
  clockFreqHz: number;
  targetName: string;
  adapterName: string;
  sentinel: string;
  metadata: MetadataDelta;
}

export interface CpuScopeRecord {
  trackId: number;
  moduleId: number;
  depth: number;
  nameStr: number;
  flags: number;
  frameId: number;
  startNs: number;
  endNs: number;
}

export interface GpuScopeRecord {
  trackId: number;
  moduleId: number;
  workKind: number;
  flags: number;
  nameStr: number;
  groupStr: number;
  frameId: number;
  submissionId: number;
  startNs: number;
  endNs: number;
  memberPassStrs: number[];
}

export interface CounterSampleRecord {
  trackId: number;
  moduleId: number;
  sampleFlags: number;
  frameId: number;
  timeNs: number;
  value: number;
}

export interface MarkerRecord {
  trackId: number;
  moduleId: number;
  nameStr: number;
  frameId: number;
  timeNs: number;
}

export interface FrameRecord {
  frameId: number;
  startNs: number;
  endNs: number;
  cpuNs: number;
  gpuStartNs: number;
  gpuEndNs: number;
  submissionId: number;
  flags: number;
}

export interface EventBatchPayload {
  droppedBatches: number;
  droppedEvents: number;
  gapStartNs: number;
  gapEndNs: number;
  cpuScopes: CpuScopeRecord[];
  gpuScopes: GpuScopeRecord[];
  counters: CounterSampleRecord[];
  markers: MarkerRecord[];
  frames: FrameRecord[];
}

export interface SessionEndPayload {
  reason: number;
  totalFrames: number;
  totalDroppedBatches: number;
  totalDroppedEvents: number;
}

export interface FileIndexEntry {
  offset: number;
  length: number;
  chunkKind: number;
  flags: number;
  seq: number;
  minTimeNs: number;
  maxTimeNs: number;
  frameMin: number;
  frameMax: number;
}

export interface FileIndexPayload {
  dictChunkOffset: number;
  dictChunkLen: number;
  entries: FileIndexEntry[];
}

export type DecodedChunkPayload =
  | { kind: "sessionHeader"; data: SessionHeaderPayload }
  | { kind: "metadataDelta"; data: MetadataDelta }
  | { kind: "eventBatch"; data: EventBatchPayload }
  | { kind: "sessionEnd"; data: SessionEndPayload }
  | { kind: "fileIndex"; data: FileIndexPayload }
  | { kind: "extension"; extKind: number; bytes: Uint8Array };

export interface DecodedChunk {
  header: ChunkHeader;
  payload: DecodedChunkPayload;
}

export interface FileFooter {
  indexOffset: number;
  indexTotalLen: number;
}

export interface DecodedFileStream {
  chunks: DecodedChunk[];
  index: FileIndexPayload | null;
  truncated: boolean;
  truncatedAtOffset: number | null;
}

const textDecoder = new TextDecoder();
const textEncoder = new TextEncoder();
const U64_MAX = 0xffff_ffff_ffff_ffffn;
const MAX_STRING_BYTES = 64 * 1024;
const MAX_ARRAY_LEN = 1_000_000;

class BinReader {
  private readonly view: DataView;
  private readonly bytes: Uint8Array;
  private pos: number;

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.pos = 0;
  }

  private need(n: number): void {
    if (this.pos + n > this.bytes.byteLength) {
      throw new Error("truncated profiler binary data");
    }
  }

  u8(): number {
    this.need(1);
    const v = this.view.getUint8(this.pos);
    this.pos += 1;
    return v;
  }

  bool(): boolean {
    const v = this.u8();
    if (v !== 0 && v !== 1) throw new Error("invalid boolean byte");
    return v === 1;
  }

  u16(): number {
    this.need(2);
    const v = this.view.getUint16(this.pos, true);
    this.pos += 2;
    return v;
  }

  u32(): number {
    this.need(4);
    const v = this.view.getUint32(this.pos, true);
    this.pos += 4;
    return v;
  }

  u64Big(): bigint {
    this.need(8);
    const v = this.view.getBigUint64(this.pos, true);
    this.pos += 8;
    return v;
  }

  u64Num(): number {
    const b = this.u64Big();
    return b === U64_MAX ? NO_FRAME : Number(b);
  }

  u64Time(): number {
    const b = this.u64Big();
    return b === U64_MAX ? Number.POSITIVE_INFINITY : Number(b);
  }

  f32(): number {
    this.need(4);
    const v = this.view.getFloat32(this.pos, true);
    this.pos += 4;
    return v;
  }

  f64(): number {
    this.need(8);
    const v = this.view.getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }

  raw(n: number): Uint8Array {
    this.need(n);
    const slice = this.bytes.subarray(this.pos, this.pos + n);
    this.pos += n;
    return slice;
  }

  str(): string {
    const len = this.u32();
    if (len > MAX_STRING_BYTES) throw new Error("profiler string exceeds limit");
    return textDecoder.decode(this.raw(len));
  }

  done(): void {
    if (this.pos !== this.bytes.byteLength) {
      throw new Error("unexpected trailing bytes in profiler payload");
    }
  }
}

class BinWriter {
  private buf: Uint8Array;
  private view: DataView;
  private pos = 0;

  constructor(initialCap = 256) {
    this.buf = new Uint8Array(initialCap);
    this.view = new DataView(this.buf.buffer);
  }

  private grow(extra: number): void {
    const need = this.pos + extra;
    if (need <= this.buf.byteLength) return;
    let next = Math.max(this.buf.byteLength * 2, need);
    const resized = new Uint8Array(next);
    resized.set(this.buf.subarray(0, this.pos));
    this.buf = resized;
    this.view = new DataView(this.buf.buffer);
  }

  u8(v: number): void {
    this.grow(1);
    this.view.setUint8(this.pos, v);
    this.pos += 1;
  }

  bool(v: boolean): void {
    this.u8(v ? 1 : 0);
  }

  u16(v: number): void {
    this.grow(2);
    this.view.setUint16(this.pos, v, true);
    this.pos += 2;
  }

  u32(v: number): void {
    this.grow(4);
    this.view.setUint32(this.pos, v >>> 0, true);
    this.pos += 4;
  }

  u64Big(v: bigint): void {
    this.grow(8);
    this.view.setBigUint64(this.pos, v, true);
    this.pos += 8;
  }

  u64Num(v: number): void {
    this.u64Big(v < 0 || !Number.isFinite(v) ? U64_MAX : BigInt(Math.max(0, Math.floor(v))));
  }

  f32(v: number): void {
    this.grow(4);
    this.view.setFloat32(this.pos, v, true);
    this.pos += 4;
  }

  f64(v: number): void {
    this.grow(8);
    this.view.setFloat64(this.pos, v, true);
    this.pos += 8;
  }

  raw(bytes: Uint8Array): void {
    this.grow(bytes.byteLength);
    this.buf.set(bytes, this.pos);
    this.pos += bytes.byteLength;
  }

  str(s: string): void {
    const b = textEncoder.encode(s);
    this.u32(b.byteLength);
    this.raw(b);
  }

  finish(): Uint8Array {
    return this.buf.slice(0, this.pos);
  }
}

export function decodeHudBinary(bytes: Uint8Array): HudFrameStats | null {
  if (bytes.byteLength !== HUD_BINARY_BYTES) return null;
  const r = new BinReader(bytes);
  const version = r.u32();
  if (version !== PROTOCOL_VERSION) return null;
  const flags = r.u32();
  const frameId = Number(r.u64Big());
  const frameMs = r.f32();
  const cpuMs = r.f32();
  const gameMs = r.f32();
  const renderMs = r.f32();
  const rhiMs = r.f32();
  const gpuRaw = r.f32();
  const drawCalls = r.u32();
  const dispatches = r.u32();
  const renderPasses = r.u32();
  const gpuCoveredPasses = r.u32();
  const gpuTotalPasses = r.u32();
  r.u32(); // reserved
  const triangles = Number(r.u64Big());
  const gpuFrameId = Number(r.u64Big());
  r.done();
  return {
    valid: (flags & HUD_FLAG.Valid) !== 0,
    gpuSupported: (flags & HUD_FLAG.GpuSupported) !== 0,
    gpuReady: (flags & HUD_FLAG.GpuReady) !== 0,
    gpuPending: (flags & HUD_FLAG.GpuPending) !== 0,
    gpuCalibrated: (flags & HUD_FLAG.GpuCalibrated) !== 0,
    detailedActive: (flags & HUD_FLAG.DetailedActive) !== 0,
    frameId,
    frameMs,
    cpuMs,
    gameMs,
    renderMs,
    rhiMs,
    gpuMs: Number.isFinite(gpuRaw) ? gpuRaw : null,
    drawCalls,
    dispatches,
    renderPasses,
    gpuCoveredPasses,
    gpuTotalPasses,
    triangles,
    gpuFrameId,
  };
}

function readMetadataDelta(r: BinReader): MetadataDelta {
  const stringCount = r.u32();
  if (stringCount > MAX_ARRAY_LEN) throw new Error("string count overflow");
  const strings: StringDef[] = [];
  for (let i = 0; i < stringCount; i++) {
    strings.push({ id: r.u32(), text: r.str() });
  }
  const moduleCount = r.u32();
  if (moduleCount > MAX_ARRAY_LEN) throw new Error("module count overflow");
  const modules: ModuleDef[] = [];
  for (let i = 0; i < moduleCount; i++) {
    modules.push({
      id: r.u16(),
      flags: r.u16(),
      colorRgba: r.u32(),
      nameStr: r.u32(),
    });
  }
  const trackCount = r.u32();
  if (trackCount > MAX_ARRAY_LEN) throw new Error("track count overflow");
  const tracks: TrackDef[] = [];
  for (let i = 0; i < trackCount; i++) {
    tracks.push({
      id: r.u32(),
      moduleId: r.u16(),
      kind: r.u8(),
      counterFlags: r.u8(),
      colorRgba: r.u32(),
      nameStr: r.u32(),
      unitStr: r.u32(),
      groupStr: r.u32(),
      nativeId: Number(r.u64Big()),
    });
  }
  return { strings, modules, tracks };
}

function writeMetadataDelta(w: BinWriter, d: MetadataDelta): void {
  w.u32(d.strings.length);
  for (const s of d.strings) {
    w.u32(s.id);
    w.str(s.text);
  }
  w.u32(d.modules.length);
  for (const m of d.modules) {
    w.u16(m.id);
    w.u16(m.flags);
    w.u32(m.colorRgba);
    w.u32(m.nameStr);
  }
  w.u32(d.tracks.length);
  for (const t of d.tracks) {
    w.u32(t.id);
    w.u16(t.moduleId);
    w.u8(t.kind);
    w.u8(t.counterFlags);
    w.u32(t.colorRgba);
    w.u32(t.nameStr);
    w.u32(t.unitStr);
    w.u32(t.groupStr);
    w.u64Num(t.nativeId);
  }
}

export function decodeChunkHeader(bytes: Uint8Array): ChunkHeader {
  if (bytes.byteLength < CHUNK_HEADER_BYTES) {
    throw new Error("truncated profiler chunk header");
  }
  const r = new BinReader(bytes.subarray(0, CHUNK_HEADER_BYTES));
  const magic = textDecoder.decode(r.raw(8));
  if (magic !== CHUNK_MAGIC) {
    throw new Error(`invalid profiler chunk magic: ${magic}`);
  }
  const version = r.u16();
  if (version !== PROTOCOL_VERSION) {
    throw new Error(`unsupported profiler protocol version: ${version}`);
  }
  const chunkKind = r.u16();
  const flags = r.u32();
  const sessionId = Number(r.u64Big());
  const seq = Number(r.u64Big());
  const minTimeNs = r.u64Time();
  const maxTimeNs = Number(r.u64Big());
  const payloadLen = r.u32();
  r.u32(); // reserved
  r.done();
  return { version, chunkKind, flags, sessionId, seq, minTimeNs, maxTimeNs, payloadLen };
}

export function decodeChunk(bytes: Uint8Array): { chunk: DecodedChunk; consumed: number } {
  const header = decodeChunkHeader(bytes);
  const total = CHUNK_HEADER_BYTES + header.payloadLen;
  if (bytes.byteLength < total) {
    throw new Error("truncated profiler chunk payload");
  }
  const body = bytes.subarray(CHUNK_HEADER_BYTES, total);
  const payload = decodePayload(header.chunkKind, body);
  return { chunk: { header, payload }, consumed: total };
}

function decodePayload(chunkKind: number, bytes: Uint8Array): DecodedChunkPayload {
  if (chunkKind >= CHUNK_KIND.ExtensionBase) {
    return { kind: "extension", extKind: chunkKind, bytes: bytes.slice() };
  }
  const r = new BinReader(bytes);
  let payload: DecodedChunkPayload;
  switch (chunkKind) {
    case CHUNK_KIND.SessionHeader: {
      const platform = r.u8();
      const gpuClockCalibrated = r.bool();
      r.u16();
      const capabilities = r.u32();
      const clockOriginNs = Number(r.u64Big());
      const clockFreqHz = Number(r.u64Big());
      const targetName = r.str();
      const adapterName = r.str();
      const sentinel = r.str();
      const metadata = readMetadataDelta(r);
      payload = {
        kind: "sessionHeader",
        data: {
          platform,
          gpuClockCalibrated,
          capabilities,
          clockOriginNs,
          clockFreqHz,
          targetName,
          adapterName,
          sentinel,
          metadata,
        },
      };
      break;
    }
    case CHUNK_KIND.MetadataDelta: {
      payload = { kind: "metadataDelta", data: readMetadataDelta(r) };
      break;
    }
    case CHUNK_KIND.EventBatch: {
      const droppedBatches = Number(r.u64Big());
      const droppedEvents = Number(r.u64Big());
      const gapStartNs = Number(r.u64Big());
      const gapEndNs = Number(r.u64Big());

      const cpuCount = r.u32();
      if (cpuCount > MAX_ARRAY_LEN) throw new Error("cpu scope count overflow");
      const cpuScopes: CpuScopeRecord[] = [];
      for (let i = 0; i < cpuCount; i++) {
        cpuScopes.push({
          trackId: r.u32(),
          moduleId: r.u16(),
          depth: r.u16(),
          nameStr: r.u32(),
          flags: r.u32(),
          frameId: r.u64Num(),
          startNs: Number(r.u64Big()),
          endNs: Number(r.u64Big()),
        });
      }

      const gpuCount = r.u32();
      if (gpuCount > MAX_ARRAY_LEN) throw new Error("gpu scope count overflow");
      const gpuScopes: GpuScopeRecord[] = [];
      for (let i = 0; i < gpuCount; i++) {
        const trackId = r.u32();
        const moduleId = r.u16();
        const workKind = r.u8();
        const flags = r.u8();
        const nameStr = r.u32();
        const groupStr = r.u32();
        const frameId = r.u64Num();
        const submissionId = Number(r.u64Big());
        const startNs = Number(r.u64Big());
        const endNs = Number(r.u64Big());
        const memberCount = r.u16();
        const memberPassStrs: number[] = [];
        for (let m = 0; m < memberCount; m++) {
          memberPassStrs.push(r.u32());
        }
        gpuScopes.push({
          trackId,
          moduleId,
          workKind,
          flags,
          nameStr,
          groupStr,
          frameId,
          submissionId,
          startNs,
          endNs,
          memberPassStrs,
        });
      }

      const counterCount = r.u32();
      if (counterCount > MAX_ARRAY_LEN) throw new Error("counter count overflow");
      const counters: CounterSampleRecord[] = [];
      for (let i = 0; i < counterCount; i++) {
        counters.push({
          trackId: r.u32(),
          moduleId: r.u16(),
          sampleFlags: r.u16(),
          frameId: r.u64Num(),
          timeNs: Number(r.u64Big()),
          value: r.f64(),
        });
      }

      const markerCount = r.u32();
      if (markerCount > MAX_ARRAY_LEN) throw new Error("marker count overflow");
      const markers: MarkerRecord[] = [];
      for (let i = 0; i < markerCount; i++) {
        const trackId = r.u32();
        const moduleId = r.u16();
        r.u16();
        const nameStr = r.u32();
        const frameId = r.u64Num();
        const timeNs = Number(r.u64Big());
        markers.push({ trackId, moduleId, nameStr, frameId, timeNs });
      }

      const frameCount = r.u32();
      if (frameCount > MAX_ARRAY_LEN) throw new Error("frame count overflow");
      const frames: FrameRecord[] = [];
      for (let i = 0; i < frameCount; i++) {
        const frameId = r.u64Num();
        const startNs = Number(r.u64Big());
        const endNs = Number(r.u64Big());
        const cpuNs = Number(r.u64Big());
        const gpuStartNs = Number(r.u64Big());
        const gpuEndNs = Number(r.u64Big());
        const submissionId = Number(r.u64Big());
        const flags = r.u32();
        r.u32();
        frames.push({ frameId, startNs, endNs, cpuNs, gpuStartNs, gpuEndNs, submissionId, flags });
      }

      payload = {
        kind: "eventBatch",
        data: {
          droppedBatches,
          droppedEvents,
          gapStartNs,
          gapEndNs,
          cpuScopes,
          gpuScopes,
          counters,
          markers,
          frames,
        },
      };
      break;
    }
    case CHUNK_KIND.SessionEnd: {
      const reason = r.u8();
      r.raw(3);
      const totalFrames = Number(r.u64Big());
      const totalDroppedBatches = Number(r.u64Big());
      const totalDroppedEvents = Number(r.u64Big());
      payload = {
        kind: "sessionEnd",
        data: { reason, totalFrames, totalDroppedBatches, totalDroppedEvents },
      };
      break;
    }
    case CHUNK_KIND.FileIndex: {
      const dictChunkOffset = Number(r.u64Big());
      const dictChunkLen = r.u32();
      const count = r.u32();
      if (count > MAX_ARRAY_LEN) throw new Error("file index count overflow");
      const entries: FileIndexEntry[] = [];
      for (let i = 0; i < count; i++) {
        entries.push({
          offset: Number(r.u64Big()),
          length: r.u32(),
          chunkKind: r.u16(),
          flags: r.u16(),
          seq: Number(r.u64Big()),
          minTimeNs: r.u64Time(),
          maxTimeNs: Number(r.u64Big()),
          frameMin: r.u64Num(),
          frameMax: r.u64Num(),
        });
      }
      payload = { kind: "fileIndex", data: { dictChunkOffset, dictChunkLen, entries } };
      break;
    }
    default:
      throw new Error(`unknown required profiler chunk kind ${chunkKind}`);
  }
  r.done();
  return payload;
}

export function encodeChunk(
  sessionId: number,
  seq: number,
  flags: number,
  minTimeNs: number,
  maxTimeNs: number,
  payload: DecodedChunkPayload
): Uint8Array {
  const body = new BinWriter(512);
  let chunkKind: number;
  switch (payload.kind) {
    case "sessionHeader": {
      const h = payload.data;
      chunkKind = CHUNK_KIND.SessionHeader;
      body.u8(h.platform);
      body.bool(h.gpuClockCalibrated);
      body.u16(0);
      body.u32(h.capabilities);
      body.u64Num(h.clockOriginNs);
      body.u64Num(h.clockFreqHz);
      body.str(h.targetName);
      body.str(h.adapterName);
      body.str(h.sentinel);
      writeMetadataDelta(body, h.metadata);
      break;
    }
    case "metadataDelta": {
      chunkKind = CHUNK_KIND.MetadataDelta;
      writeMetadataDelta(body, payload.data);
      break;
    }
    case "eventBatch": {
      const b = payload.data;
      chunkKind = CHUNK_KIND.EventBatch;
      body.u64Num(b.droppedBatches);
      body.u64Num(b.droppedEvents);
      body.u64Num(b.gapStartNs);
      body.u64Num(b.gapEndNs);
      body.u32(b.cpuScopes.length);
      for (const s of b.cpuScopes) {
        body.u32(s.trackId);
        body.u16(s.moduleId);
        body.u16(s.depth);
        body.u32(s.nameStr);
        body.u32(s.flags);
        body.u64Num(s.frameId);
        body.u64Num(s.startNs);
        body.u64Num(s.endNs);
      }
      body.u32(b.gpuScopes.length);
      for (const s of b.gpuScopes) {
        body.u32(s.trackId);
        body.u16(s.moduleId);
        body.u8(s.workKind);
        body.u8(s.flags);
        body.u32(s.nameStr);
        body.u32(s.groupStr);
        body.u64Num(s.frameId);
        body.u64Num(s.submissionId);
        body.u64Num(s.startNs);
        body.u64Num(s.endNs);
        body.u16(s.memberPassStrs.length);
        for (const m of s.memberPassStrs) body.u32(m);
      }
      body.u32(b.counters.length);
      for (const c of b.counters) {
        body.u32(c.trackId);
        body.u16(c.moduleId);
        body.u16(c.sampleFlags);
        body.u64Num(c.frameId);
        body.u64Num(c.timeNs);
        body.f64(c.value);
      }
      body.u32(b.markers.length);
      for (const m of b.markers) {
        body.u32(m.trackId);
        body.u16(m.moduleId);
        body.u16(0);
        body.u32(m.nameStr);
        body.u64Num(m.frameId);
        body.u64Num(m.timeNs);
      }
      body.u32(b.frames.length);
      for (const f of b.frames) {
        body.u64Num(f.frameId);
        body.u64Num(f.startNs);
        body.u64Num(f.endNs);
        body.u64Num(f.cpuNs);
        body.u64Num(f.gpuStartNs);
        body.u64Num(f.gpuEndNs);
        body.u64Num(f.submissionId);
        body.u32(f.flags);
        body.u32(0);
      }
      break;
    }
    case "sessionEnd": {
      const e = payload.data;
      chunkKind = CHUNK_KIND.SessionEnd;
      body.u8(e.reason);
      body.raw(new Uint8Array(3));
      body.u64Num(e.totalFrames);
      body.u64Num(e.totalDroppedBatches);
      body.u64Num(e.totalDroppedEvents);
      break;
    }
    case "fileIndex": {
      const idx = payload.data;
      chunkKind = CHUNK_KIND.FileIndex;
      body.u64Num(idx.dictChunkOffset);
      body.u32(idx.dictChunkLen);
      body.u32(idx.entries.length);
      for (const e of idx.entries) {
        body.u64Num(e.offset);
        body.u32(e.length);
        body.u16(e.chunkKind);
        body.u16(e.flags);
        body.u64Num(e.seq);
        body.u64Num(e.minTimeNs);
        body.u64Num(e.maxTimeNs);
        body.u64Num(e.frameMin);
        body.u64Num(e.frameMax);
      }
      break;
    }
    case "extension": {
      chunkKind = payload.extKind;
      body.raw(payload.bytes);
      break;
    }
  }
  const payloadBytes = body.finish();
  const hdr = new BinWriter(CHUNK_HEADER_BYTES);
  hdr.raw(textEncoder.encode(CHUNK_MAGIC));
  hdr.u16(PROTOCOL_VERSION);
  hdr.u16(chunkKind);
  hdr.u32(flags);
  hdr.u64Num(sessionId);
  hdr.u64Num(seq);
  hdr.u64Big(
    Number.isFinite(minTimeNs) && minTimeNs >= 0 ? BigInt(Math.floor(minTimeNs)) : U64_MAX
  );
  hdr.u64Num(maxTimeNs);
  hdr.u32(payloadBytes.byteLength);
  hdr.u32(0);
  const out = new Uint8Array(CHUNK_HEADER_BYTES + payloadBytes.byteLength);
  out.set(hdr.finish(), 0);
  out.set(payloadBytes, CHUNK_HEADER_BYTES);
  return out;
}

export function decodeFileFooter(tail24: Uint8Array, totalFileBytes: number): FileFooter | null {
  if (tail24.byteLength !== FILE_FOOTER_BYTES) return null;
  const magic = textDecoder.decode(tail24.subarray(16, 24));
  if (magic !== FOOTER_MAGIC) return null;
  const r = new BinReader(tail24);
  const indexOffset = Number(r.u64Big());
  const indexTotalLen = Number(r.u64Big());
  if (indexOffset < 0 || indexTotalLen < CHUNK_HEADER_BYTES) return null;
  if (indexOffset + indexTotalLen !== totalFileBytes - FILE_FOOTER_BYTES) return null;
  return { indexOffset, indexTotalLen };
}

export function encodeFileIndexAndFooter(
  sessionId: number,
  seq: number,
  indexOffset: number,
  index: FileIndexPayload
): Uint8Array {
  let minT = Number.POSITIVE_INFINITY;
  let maxT = 0;
  for (const e of index.entries) {
    if (Number.isFinite(e.minTimeNs)) minT = Math.min(minT, e.minTimeNs);
    maxT = Math.max(maxT, e.maxTimeNs);
  }
  const idxChunk = encodeChunk(sessionId, seq, 0, minT, maxT, {
    kind: "fileIndex",
    data: index,
  });
  const footer = new BinWriter(FILE_FOOTER_BYTES);
  footer.u64Num(indexOffset);
  footer.u64Num(idxChunk.byteLength);
  footer.raw(textEncoder.encode(FOOTER_MAGIC));
  const out = new Uint8Array(idxChunk.byteLength + FILE_FOOTER_BYTES);
  out.set(idxChunk, 0);
  out.set(footer.finish(), idxChunk.byteLength);
  return out;
}

export function decodeConcatenatedChunks(bytes: Uint8Array): DecodedFileStream {
  if (bytes.byteLength === 0) {
    return { chunks: [], index: null, truncated: false, truncatedAtOffset: null };
  }
  let limit = bytes.byteLength;
  let index: FileIndexPayload | null = null;
  if (bytes.byteLength >= FILE_FOOTER_BYTES) {
    const footer = decodeFileFooter(
      bytes.subarray(bytes.byteLength - FILE_FOOTER_BYTES),
      bytes.byteLength
    );
    if (footer) {
      const { chunk } = decodeChunk(
        bytes.subarray(footer.indexOffset, footer.indexOffset + footer.indexTotalLen)
      );
      if (chunk.payload.kind !== "fileIndex") {
        throw new Error("profiler footer does not point to FileIndex");
      }
      index = chunk.payload.data;
      limit = footer.indexOffset;
    }
  }
  const chunks: DecodedChunk[] = [];
  let offset = 0;
  let truncated = false;
  let truncatedAtOffset: number | null = null;
  while (offset < limit) {
    const remaining = bytes.subarray(offset, limit);
    if (remaining.byteLength < CHUNK_HEADER_BYTES) {
      if (chunks.length === 0) throw new Error("truncated profiler chunk header");
      truncated = true;
      truncatedAtOffset = offset;
      break;
    }
    const hdr = decodeChunkHeader(remaining);
    const total = CHUNK_HEADER_BYTES + hdr.payloadLen;
    if (remaining.byteLength < total) {
      if (chunks.length === 0) throw new Error("truncated profiler chunk payload");
      truncated = true;
      truncatedAtOffset = offset;
      break;
    }
    const { chunk, consumed } = decodeChunk(remaining.subarray(0, total));
    chunks.push(chunk);
    offset += consumed;
  }
  return { chunks, index, truncated, truncatedAtOffset };
}

export function buildStandaloneIndexedFile(sessionId: number, rawChunks: Uint8Array[]): Uint8Array {
  let totalLen = 0;
  const entries: FileIndexEntry[] = [];
  let dictChunkOffset = 0;
  let dictChunkLen = 0;
  let lastSeq = 0;

  for (const raw of rawChunks) {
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
    if (chunk.header.chunkKind === CHUNK_KIND.SessionHeader && dictChunkLen === 0) {
      dictChunkOffset = totalLen;
      dictChunkLen = raw.byteLength;
    }
    entries.push({
      offset: totalLen,
      length: raw.byteLength,
      chunkKind: chunk.header.chunkKind,
      flags: chunk.header.flags & 0xffff,
      seq: chunk.header.seq,
      minTimeNs: chunk.header.minTimeNs,
      maxTimeNs: chunk.header.maxTimeNs,
      frameMin,
      frameMax,
    });
    lastSeq = chunk.header.seq;
    totalLen += raw.byteLength;
  }

  const tail = encodeFileIndexAndFooter(sessionId, lastSeq + 1, totalLen, {
    dictChunkOffset,
    dictChunkLen,
    entries,
  });
  const out = new Uint8Array(totalLen + tail.byteLength);
  let pos = 0;
  for (const raw of rawChunks) {
    out.set(raw, pos);
    pos += raw.byteLength;
  }
  out.set(tail, pos);
  return out;
}

/** Formats a RGBA u32 (0xRRGGBBAA) as CSS hex color. */
export function rgbaToCss(rgba: number): string {
  const r = (rgba >>> 24) & 0xff;
  const g = (rgba >>> 16) & 0xff;
  const b = (rgba >>> 8) & 0xff;
  return `rgb(${r}, ${g}, ${b})`;
}

/** Formats nanoseconds neatly into ms / us / s. */
export function formatDurationNs(ns: number): string {
  if (!Number.isFinite(ns)) return "N/A";
  const abs = Math.abs(ns);
  if (abs >= 1_000_000_000) return `${(ns / 1_000_000_000).toFixed(2)} s`;
  if (abs >= 1_000_000) return `${(ns / 1_000_000).toFixed(2)} ms`;
  if (abs >= 1_000) return `${(ns / 1_000).toFixed(1)} µs`;
  return `${Math.round(ns)} ns`;
}

/** Synthesizes realistic FLXPF001 mock chunks for `?mock=1` UI development & testing. */
export class MockProfilerGenerator {
  private sessionId = 0;
  private seq = 0;
  private frame = 0;
  private clockNs = 0;
  private categoryMask = 0xffffffff;

  start(categoryMask = 0xffffffff): Uint8Array {
    this.sessionId += 1;
    this.seq = 0;
    this.frame = 0;
    this.clockNs = 1_000_000_000;
    this.categoryMask = categoryMask;

    const strings: StringDef[] = [
      { id: 1, text: "CPU" },
      { id: 2, text: "GPU" },
      { id: 3, text: "Rendering" },
      { id: 4, text: "Main" },
      { id: 5, text: "Graphics Queue" },
      { id: 6, text: "Draw Calls" },
      { id: 7, text: "Triangles" },
      { id: 8, text: "Dispatch" },
      { id: 9, text: "Render Passes" },
      { id: 10, text: "tris" },
      { id: 11, text: "Engine Markers" },
      { id: 12, text: "Markers" },
      { id: 13, text: "Frame::Tick" },
      { id: 14, text: "Game::Tick" },
      { id: 15, text: "Game::WorldUpdate" },
      { id: 16, text: "Game::SceneSync" },
      { id: 17, text: "Render::Frame" },
      { id: 18, text: "Render::CullingAndCollect" },
      { id: 19, text: "RHI::PbrDraw" },
      { id: 20, text: "RenderGraph::Compile" },
      { id: 21, text: "RenderGraph::Execute" },
      { id: 22, text: "RHI::Submit" },
      { id: 23, text: "ShadowMap" },
      { id: 24, text: "ForwardOpaque+2passes" },
      { id: 25, text: "ForwardOpaque" },
      { id: 26, text: "Skybox" },
      { id: 27, text: "Transparent" },
      { id: 28, text: "BloomBright" },
      { id: 29, text: "PostFinal" },
      { id: 30, text: "MainView/Shadow" },
      { id: 31, text: "AssetBatchSettled" },
      { id: 32, text: "MainView/Forward" },
      { id: 33, text: "MainView/PostProcess/Bloom" },
      { id: 34, text: "MainView/PostProcess/Final" },
    ];
    const modules: ModuleDef[] = [
      { id: 0, flags: 0, colorRgba: 0x3b82f6ff, nameStr: 1 },
      { id: 1, flags: 0, colorRgba: 0x10b981ff, nameStr: 2 },
      { id: 2, flags: 0, colorRgba: 0xf59e0bff, nameStr: 3 },
    ];
    const tracks: TrackDef[] = [
      { id: 1, moduleId: 0, kind: TRACK_KIND.CpuThread, counterFlags: 0, colorRgba: 0x3b82f6ff, nameStr: 4, unitStr: 0, groupStr: 1, nativeId: 1 },
      { id: 2, moduleId: 1, kind: TRACK_KIND.GpuQueue, counterFlags: 0, colorRgba: 0x10b981ff, nameStr: 5, unitStr: 0, groupStr: 2, nativeId: 0 },
      { id: 3, moduleId: 2, kind: TRACK_KIND.Counter, counterFlags: 2, colorRgba: 0xf59e0bff, nameStr: 6, unitStr: 0, groupStr: 3, nativeId: 3 },
      { id: 4, moduleId: 2, kind: TRACK_KIND.Counter, counterFlags: 2, colorRgba: 0xec4899ff, nameStr: 7, unitStr: 10, groupStr: 3, nativeId: 4 },
      { id: 5, moduleId: 2, kind: TRACK_KIND.Counter, counterFlags: 2, colorRgba: 0x8b5cf6ff, nameStr: 8, unitStr: 0, groupStr: 3, nativeId: 5 },
      { id: 6, moduleId: 2, kind: TRACK_KIND.Counter, counterFlags: 2, colorRgba: 0x06b6d4ff, nameStr: 9, unitStr: 0, groupStr: 3, nativeId: 6 },
      { id: 7, moduleId: 0, kind: TRACK_KIND.MarkerLane, counterFlags: 0, colorRgba: 0xef4444ff, nameStr: 11, unitStr: 0, groupStr: 12, nativeId: 7 },
    ];
    const header = encodeChunk(
      this.sessionId,
      this.seq++,
      CHUNK_FLAG.DictSnapshot | CHUNK_FLAG.GpuApproxClock,
      Number.POSITIVE_INFINITY,
      0,
      {
        kind: "sessionHeader",
        data: {
          platform: 1,
          gpuClockCalibrated: false,
          capabilities: 1,
          clockOriginNs: this.clockNs,
          clockFreqHz: 1_000_000_000,
          targetName: "Falx Editor (Mock)",
          adapterName: "WebGPU: Mock Adapter",
          sentinel: "FALX_PROFILER_RUNTIME_V1",
          metadata: { strings, modules, tracks },
        },
      }
    );
    return header;
  }

  setCategoryMask(mask: number): void {
    this.categoryMask = mask;
  }

  nextFrames(count = 2): Uint8Array {
    if (this.sessionId === 0) return new Uint8Array(0);
    const cpuScopes: CpuScopeRecord[] = [];
    const gpuScopes: GpuScopeRecord[] = [];
    const counters: CounterSampleRecord[] = [];
    const markers: MarkerRecord[] = [];
    const frames: FrameRecord[] = [];

    let minT = Number.POSITIVE_INFINITY;
    let maxT = 0;
    const cpuOn = (this.categoryMask & (1 << 0)) !== 0;
    const gpuOn = (this.categoryMask & (1 << 1)) !== 0;
    const rndOn = (this.categoryMask & (1 << 2)) !== 0;

    for (let i = 0; i < count; i++) {
      const fid = this.frame++;
      const spike = fid % 23 === 11 ? 2.4 : 1.0;
      const t0 = this.clockNs;
      const gameNs = Math.round((1_150_000 + (fid % 5) * 90_000) * spike);
      const renderNs = Math.round((1_650_000 + (fid % 7) * 110_000) * spike);
      const rhiNs = Math.round((1_300_000 + (fid % 4) * 80_000) * spike);
      const cpuTotal = gameNs + renderNs + rhiNs + 200_000;
      const tEnd = t0 + cpuTotal;
      const gpuStart = t0 + gameNs + renderNs;
      const shadowNs = Math.round(900_000 * spike);
      const fwdNs = Math.round(3_600_000 * spike);
      const bloomNs = Math.round(850_000 * spike);
      const toneNs = Math.round(450_000 * spike);
      const gpuEnd = gpuStart + shadowNs + fwdNs + bloomNs + toneNs;

      minT = Math.min(minT, t0);
      maxT = Math.max(maxT, tEnd, gpuEnd);

      if (cpuOn) {
        cpuScopes.push(
          { trackId: 1, moduleId: 0, depth: 0, nameStr: 13, flags: 0, frameId: fid, startNs: t0, endNs: tEnd },
          { trackId: 1, moduleId: 0, depth: 1, nameStr: 14, flags: 0, frameId: fid, startNs: t0 + 50_000, endNs: t0 + gameNs },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 15, flags: 0, frameId: fid, startNs: t0 + 80_000, endNs: t0 + Math.round(gameNs * 0.65) },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 16, flags: 0, frameId: fid, startNs: t0 + Math.round(gameNs * 0.68), endNs: t0 + gameNs - 30_000 },
          { trackId: 1, moduleId: 0, depth: 1, nameStr: 17, flags: 0, frameId: fid, startNs: t0 + gameNs + 40_000, endNs: t0 + gameNs + renderNs },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 18, flags: 0, frameId: fid, startNs: t0 + gameNs + 120_000, endNs: t0 + gameNs + Math.round(renderNs * 0.85) },
          { trackId: 1, moduleId: 0, depth: 1, nameStr: 19, flags: 0, frameId: fid, startNs: t0 + gameNs + renderNs + 30_000, endNs: tEnd - 40_000 },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 20, flags: 0, frameId: fid, startNs: t0 + gameNs + renderNs + 80_000, endNs: t0 + gameNs + renderNs + Math.round(rhiNs * 0.35) },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 21, flags: 0, frameId: fid, startNs: t0 + gameNs + renderNs + Math.round(rhiNs * 0.38), endNs: t0 + gameNs + renderNs + Math.round(rhiNs * 0.82) },
          { trackId: 1, moduleId: 0, depth: 2, nameStr: 22, flags: 0, frameId: fid, startNs: t0 + gameNs + renderNs + Math.round(rhiNs * 0.84), endNs: tEnd - 60_000 }
        );
        if (fid === 4) {
          markers.push({ trackId: 7, moduleId: 0, nameStr: 31, frameId: fid, timeNs: t0 + 400_000 });
        }
      }
      if (gpuOn) {
        gpuScopes.push(
          { trackId: 2, moduleId: 1, workKind: GPU_WORK_KIND.Graphics, flags: GPU_SCOPE_FLAG.ApproxClock, nameStr: 23, groupStr: 30, frameId: fid, submissionId: fid + 1, startNs: gpuStart, endNs: gpuStart + shadowNs, memberPassStrs: [23] },
          { trackId: 2, moduleId: 1, workKind: GPU_WORK_KIND.Graphics, flags: GPU_SCOPE_FLAG.MergedGroup | GPU_SCOPE_FLAG.ApproxClock, nameStr: 24, groupStr: 32, frameId: fid, submissionId: fid + 1, startNs: gpuStart + shadowNs, endNs: gpuStart + shadowNs + fwdNs, memberPassStrs: [25, 26, 27] },
          { trackId: 2, moduleId: 1, workKind: GPU_WORK_KIND.Compute, flags: GPU_SCOPE_FLAG.ApproxClock, nameStr: 28, groupStr: 33, frameId: fid, submissionId: fid + 1, startNs: gpuStart + shadowNs + fwdNs, endNs: gpuStart + shadowNs + fwdNs + bloomNs, memberPassStrs: [28] },
          { trackId: 2, moduleId: 1, workKind: GPU_WORK_KIND.Graphics, flags: GPU_SCOPE_FLAG.ApproxClock, nameStr: 29, groupStr: 34, frameId: fid, submissionId: fid + 1, startNs: gpuStart + shadowNs + fwdNs + bloomNs, endNs: gpuEnd, memberPassStrs: [29] }
        );
      }
      if (rndOn) {
        const dc = Math.round(280 + Math.sin(fid * 0.25) * 45 + (spike > 1 ? 120 : 0));
        const tris = Math.round(1_050_000 + Math.cos(fid * 0.2) * 180_000 + (spike > 1 ? 420_000 : 0));
        counters.push(
          { trackId: 3, moduleId: 2, sampleFlags: 0, frameId: fid, timeNs: tEnd, value: dc },
          { trackId: 4, moduleId: 2, sampleFlags: 0, frameId: fid, timeNs: tEnd, value: tris },
          { trackId: 5, moduleId: 2, sampleFlags: 0, frameId: fid, timeNs: tEnd, value: 4 },
          { trackId: 6, moduleId: 2, sampleFlags: 0, frameId: fid, timeNs: tEnd, value: 5 }
        );
      }
      frames.push({
        frameId: fid,
        startNs: t0,
        endNs: tEnd,
        cpuNs: cpuTotal,
        gpuStartNs: gpuOn ? gpuStart : 0,
        gpuEndNs: gpuOn ? gpuEnd : 0,
        submissionId: fid + 1,
        flags: gpuOn ? FRAME_FLAG.HasGpu | FRAME_FLAG.GpuApproxAligned : 0,
      });

      this.clockNs += 16_666_667;
    }

    return encodeChunk(this.sessionId, this.seq++, CHUNK_FLAG.GpuApproxClock, minT, maxT, {
      kind: "eventBatch",
      data: {
        droppedBatches: 0,
        droppedEvents: 0,
        gapStartNs: 0,
        gapEndNs: 0,
        cpuScopes,
        gpuScopes,
        counters,
        markers,
        frames,
      },
    });
  }

  stop(): Uint8Array {
    if (this.sessionId === 0) return new Uint8Array(0);
    const out = encodeChunk(this.sessionId, this.seq++, 0, Number.POSITIVE_INFINITY, 0, {
      kind: "sessionEnd",
      data: {
        reason: 0,
        totalFrames: this.frame,
        totalDroppedBatches: 0,
        totalDroppedEvents: 0,
      },
    });
    return out;
  }

  currentHud(detailedActive: boolean): HudFrameStats {
    const f = Math.max(1, this.frame);
    const wave = Math.sin(Date.now() * 0.002);
    const gameMs = 1.18 + wave * 0.14;
    const renderMs = 1.72 + wave * 0.18;
    const rhiMs = 1.24 + wave * 0.12;
    const cpuMs = gameMs + renderMs + rhiMs + 0.18;
    const gpuMs = 6.15 + wave * 0.45;
    return {
      valid: true,
      gpuSupported: true,
      gpuReady: true,
      gpuPending: false,
      gpuCalibrated: false,
      detailedActive,
      frameId: f,
      frameMs: 16.67,
      cpuMs,
      gameMs,
      renderMs,
      rhiMs,
      gpuMs,
      drawCalls: Math.round(318 + wave * 24),
      dispatches: 4,
      renderPasses: 5,
      gpuCoveredPasses: 5,
      gpuTotalPasses: 5,
      triangles: Math.round(1_180_000 + wave * 90_000),
      gpuFrameId: f,
    };
  }
}
