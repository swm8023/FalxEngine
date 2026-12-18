import {
  CHUNK_FLAG,
  CHUNK_KIND,
  COUNTER_SAMPLE_FLAG,
  FRAME_FLAG,
  GPU_SCOPE_FLAG,
  MODULE_ID,
  NO_FRAME,
  PLATFORM_NAMES,
  TRACK_KIND,
  buildStandaloneIndexedFile,
  decodeConcatenatedChunks,
  encodeChunk,
  rgbaToCss,
  type CounterSampleRecord,
  type CpuScopeRecord,
  type DecodedChunk,
  type EventBatchPayload,
  type FileIndexEntry,
  type FileIndexPayload,
  type FrameRecord,
  type GpuScopeRecord,
  type MarkerRecord,
  type MetadataDelta,
  type ModuleDef,
  type SessionHeaderPayload,
  type TrackDef,
} from "./profilerBinary.ts";

export interface ResolvedModule {
  id: number;
  name: string;
  color: string;
  flags: number;
}

export interface ResolvedTrack {
  id: number;
  moduleId: number;
  kind: number;
  counterFlags: number;
  name: string;
  unit: string;
  group: string;
  color: string;
  nativeId: number;
}

export interface StoredScope {
  uid: number;
  isGpu: boolean;
  trackId: number;
  moduleId: number;
  depth: number;
  name: string;
  group: string;
  frameId: number;
  submissionId: number;
  workKind: number;
  flags: number;
  startNs: number;
  endNs: number;
  memberPasses: string[];
}

export interface StoredCounter {
  trackId: number;
  moduleId: number;
  frameId: number;
  timeNs: number;
  value: number;
  missing: boolean;
  addDelta: boolean;
}

export interface StoredMarker {
  trackId: number;
  moduleId: number;
  name: string;
  frameId: number;
  timeNs: number;
}

export interface StoredFrame {
  frameId: number;
  startNs: number;
  endNs: number;
  cpuNs: number;
  gpuStartNs: number;
  gpuEndNs: number;
  hasGpu: boolean;
  gpuApproxAligned: boolean;
  gpuMissing: boolean;
  submissionId: number;
}

export interface DataGap {
  startNs: number;
  endNs: number;
  droppedBatches: number;
  droppedEvents: number;
  reason: string;
}

export interface ViewportScopeBar {
  uid: number;
  isGpu: boolean;
  trackId: number;
  moduleId: number;
  depth: number;
  name: string;
  group: string;
  frameId: number;
  workKind: number;
  flags: number;
  startNs: number;
  endNs: number;
  memberPasses: string[];
  matchedSearch: boolean;
}

export interface CounterBucket {
  timeNs: number;
  min: number;
  max: number;
  avg: number;
  missing: boolean;
}

export interface FrameOverviewBar {
  frameId: number;
  startNs: number;
  endNs: number;
  cpuMs: number;
  gpuMs: number | null;
  totalMs: number;
  isSpike: boolean;
}

export interface ViewportQueryResult {
  sessionId: number;
  platformName: string;
  targetName: string;
  adapterName: string;
  gpuClockCalibrated: boolean;
  gpuTimestampsSupported: boolean;
  minTimeNs: number;
  maxTimeNs: number;
  totalFrames: number;
  evictedFrames: number;
  totalDroppedBatches: number;
  totalDroppedEvents: number;
  truncated: boolean;
  modules: ResolvedModule[];
  tracks: ResolvedTrack[];
  trackMaxDepth: Record<number, number>;
  scopesByTrack: Record<number, ViewportScopeBar[]>;
  countersByTrack: Record<number, { minVal: number; maxVal: number; buckets: CounterBucket[] }>;
  markers: StoredMarker[];
  gaps: DataGap[];
  frameOverview: FrameOverviewBar[];
  searchMatches: Array<{ uid: number; trackId: number; startNs: number; endNs: number; name: string }>;
}

export interface ScopeStatRow {
  key: string;
  trackId: number;
  trackName: string;
  name: string;
  isGpu: boolean;
  count: number;
  totalNs: number;
  avgNs: number;
  maxNs: number;
  selfNs: number;
  incomplete: boolean;
}

export interface CallTreeNode {
  id: string;
  name: string;
  trackId: number;
  trackName: string;
  isGpu: boolean;
  count: number;
  totalNs: number;
  avgNs: number;
  maxNs: number;
  selfNs: number;
  incomplete: boolean;
  children: CallTreeNode[];
}

export interface RangeAnalysisResult {
  rangeStartNs: number;
  rangeEndNs: number;
  hasGapsInRange: boolean;
  gapCountInRange: number;
  statistics: ScopeStatRow[];
  hotspots: ScopeStatRow[];
  callTree: CallTreeNode[];
  bottomUp: CallTreeNode[];
}

export interface FrameCounterEntry {
  trackId: number;
  moduleId: number;
  moduleName: string;
  name: string;
  unit: string;
  color: string;
  value: number | null;
  windowMin: number | null;
  windowAvg: number | null;
  windowMax: number | null;
}

export interface FrameDetailsResult {
  frame: StoredFrame | null;
  timeNs: number;
  rendering: {
    drawCalls: number | null;
    triangles: number | null;
    dispatches: number | null;
    renderPasses: number | null;
  };
  counters: FrameCounterEntry[];
}

export interface ProfilerStoreOptions {
  maxFrames?: number;
  maxBytes?: number;
}

interface RetainedRawChunk {
  seq: number;
  bytes: Uint8Array;
  maxFrameId: number;
}

/** Computes exact length of the union of closed intervals `[start, end]`. */
export function intervalUnionLength(intervals: Array<[number, number]>): number {
  if (intervals.length === 0) return 0;
  if (intervals.length === 1) return Math.max(0, intervals[0][1] - intervals[0][0]);
  const sorted = intervals
    .filter(([s, e]) => e > s)
    .sort((a, b) => (a[0] !== b[0] ? a[0] - b[0] : a[1] - b[1]));
  if (sorted.length === 0) return 0;
  let total = 0;
  let curS = sorted[0][0];
  let curE = sorted[0][1];
  for (let i = 1; i < sorted.length; i++) {
    const [s, e] = sorted[i];
    if (s <= curE) {
      if (e > curE) curE = e;
    } else {
      total += curE - curS;
      curS = s;
      curE = e;
    }
  }
  total += curE - curS;
  return total;
}

/** Selects file index entries needed to cover time range `[t0, t1]` (including metadata). */
export function selectIndexEntriesForRange(
  index: FileIndexPayload,
  rangeStartNs: number,
  rangeEndNs: number
): FileIndexEntry[] {
  return index.entries.filter((e) => {
    if (
      e.chunkKind === CHUNK_KIND.SessionHeader ||
      e.chunkKind === CHUNK_KIND.MetadataDelta
    ) {
      return true;
    }
    if (e.chunkKind !== CHUNK_KIND.EventBatch) return false;
    if (!Number.isFinite(e.minTimeNs) || e.maxTimeNs === 0) return true;
    return e.maxTimeNs >= rangeStartNs && e.minTimeNs <= rangeEndNs;
  });
}

export class ProfilerStoreCore {
  private readonly maxFrames: number;
  private readonly maxBytes: number;

  sessionId = 0;
  sessionHeader: SessionHeaderPayload | null = null;
  strings = new Map<number, string>();
  modules = new Map<number, ModuleDef>();
  tracks = new Map<number, TrackDef>();

  private nextScopeUid = 1;
  private scopesByTrack = new Map<number, StoredScope[]>();
  private scopeByUid = new Map<number, StoredScope>();
  private countersByTrack = new Map<number, StoredCounter[]>();
  private markers: StoredMarker[] = [];
  private framesById = new Map<number, StoredFrame>();
  private frameOrder: number[] = [];
  private gaps: DataGap[] = [];

  private retainedChunks: RetainedRawChunk[] = [];
  private retainedBytes = 0;
  private lastSeq = -1;

  minTimeNs = Number.POSITIVE_INFINITY;
  maxTimeNs = 0;
  evictedFrames = 0;
  totalDroppedBatches = 0;
  totalDroppedEvents = 0;
  truncated = false;
  boundedMode = true;

  constructor(options: ProfilerStoreOptions = {}) {
    this.maxFrames = options.maxFrames ?? 600;
    this.maxBytes = options.maxBytes ?? 64 * 1024 * 1024;
  }

  reset(boundedMode = true): void {
    this.sessionId = 0;
    this.sessionHeader = null;
    this.strings.clear();
    this.modules.clear();
    this.tracks.clear();
    this.nextScopeUid = 1;
    this.scopesByTrack.clear();
    this.scopeByUid.clear();
    this.countersByTrack.clear();
    this.markers = [];
    this.framesById.clear();
    this.frameOrder = [];
    this.gaps = [];
    this.retainedChunks = [];
    this.retainedBytes = 0;
    this.lastSeq = -1;
    this.minTimeNs = Number.POSITIVE_INFINITY;
    this.maxTimeNs = 0;
    this.evictedFrames = 0;
    this.totalDroppedBatches = 0;
    this.totalDroppedEvents = 0;
    this.truncated = false;
    this.boundedMode = boundedMode;
  }

  private str(id: number): string {
    if (id === 0) return "";
    return this.strings.get(id) ?? `#${id}`;
  }

  private applyMetadata(delta: MetadataDelta): void {
    for (const s of delta.strings) {
      this.strings.set(s.id, s.text);
    }
    for (const m of delta.modules) {
      this.modules.set(m.id, m);
    }
    for (const t of delta.tracks) {
      this.tracks.set(t.id, t);
    }
  }

  ingestBytes(bytes: Uint8Array): { chunksIngested: number; truncated: boolean } {
    if (bytes.byteLength === 0) return { chunksIngested: 0, truncated: false };
    const decoded = decodeConcatenatedChunks(bytes);
    if (decoded.truncated) {
      this.truncated = true;
    }
    // Slice raw chunks if we want to retain them for circular-window saving
    let offset = 0;
    for (const ch of decoded.chunks) {
      const len = 56 + ch.header.payloadLen;
      const rawSlice =
        offset + len <= bytes.byteLength ? bytes.slice(offset, offset + len) : null;
      offset += len;
      this.ingestDecodedChunk(ch, rawSlice);
    }
    return { chunksIngested: decoded.chunks.length, truncated: decoded.truncated };
  }

  ingestDecodedChunk(ch: DecodedChunk, rawBytes: Uint8Array | null = null): void {
    const { header, payload } = ch;

    if (payload.kind === "sessionHeader") {
      if (this.sessionId !== 0 && this.sessionId !== header.sessionId) {
        this.reset(this.boundedMode);
      }
      this.sessionId = header.sessionId;
      this.sessionHeader = payload.data;
      this.lastSeq = header.seq;
      this.applyMetadata(payload.data.metadata);
      return;
    }

    // Isolate chunks from stale sessions.
    if (this.sessionId !== 0 && header.sessionId !== this.sessionId) {
      return;
    }
    if (this.sessionId === 0) {
      this.sessionId = header.sessionId;
    }

    // Detect missing sequence numbers.
    if (this.lastSeq >= 0 && header.seq > this.lastSeq + 1) {
      const missed = header.seq - this.lastSeq - 1;
      const gStart = this.maxTimeNs > 0 ? this.maxTimeNs : header.minTimeNs;
      const gEnd = Number.isFinite(header.minTimeNs) ? header.minTimeNs : gStart;
      this.gaps.push({
        startNs: Math.min(gStart, gEnd),
        endNs: Math.max(gStart, gEnd),
        droppedBatches: missed,
        droppedEvents: 0,
        reason: `sequence gap (${this.lastSeq + 1}..${header.seq - 1})`,
      });
    }
    if (header.seq > this.lastSeq) {
      this.lastSeq = header.seq;
    }

    if (payload.kind === "metadataDelta") {
      this.applyMetadata(payload.data);
      return;
    }
    if (payload.kind === "extension" || payload.kind === "fileIndex") {
      return;
    }
    if (payload.kind === "sessionEnd") {
      this.totalDroppedBatches = Math.max(
        this.totalDroppedBatches,
        payload.data.totalDroppedBatches
      );
      this.totalDroppedEvents = Math.max(
        this.totalDroppedEvents,
        payload.data.totalDroppedEvents
      );
      return;
    }

    // EventBatch
    const batch = payload.data;
    if (batch.droppedBatches > 0 || batch.droppedEvents > 0 || (header.flags & CHUNK_FLAG.HasDroppedGap) !== 0) {
      this.totalDroppedBatches += batch.droppedBatches;
      this.totalDroppedEvents += batch.droppedEvents;
      const gs = batch.gapStartNs || (Number.isFinite(header.minTimeNs) ? header.minTimeNs : this.maxTimeNs);
      const ge = Math.max(gs, batch.gapEndNs || header.maxTimeNs);
      this.gaps.push({
        startNs: gs,
        endNs: ge,
        droppedBatches: batch.droppedBatches,
        droppedEvents: batch.droppedEvents,
        reason: "producer backpressure drop",
      });
    }

    let batchMaxFrame = -1;
    const obsTime = (a: number, b: number) => {
      if (Number.isFinite(a) && a >= 0) this.minTimeNs = Math.min(this.minTimeNs, a);
      if (Number.isFinite(b) && b >= 0) this.maxTimeNs = Math.max(this.maxTimeNs, b);
    };

    for (const s of batch.cpuScopes) {
      obsTime(s.startNs, s.endNs);
      if (s.frameId >= 0) batchMaxFrame = Math.max(batchMaxFrame, s.frameId);
      const stored: StoredScope = {
        uid: this.nextScopeUid++,
        isGpu: false,
        trackId: s.trackId,
        moduleId: s.moduleId,
        depth: s.depth,
        name: this.str(s.nameStr),
        group: "",
        frameId: s.frameId,
        submissionId: 0,
        workKind: 0,
        flags: s.flags,
        startNs: s.startNs,
        endNs: Math.max(s.startNs, s.endNs),
        memberPasses: [],
      };
      this.pushScope(stored);
    }

    if (batch.gpuScopes.length > 0) {
      const grouped = new Map<string, typeof batch.gpuScopes>();
      for (const g of batch.gpuScopes) {
        const key = `${g.trackId}:${g.frameId}:${g.submissionId}`;
        let arr = grouped.get(key);
        if (!arr) {
          arr = [];
          grouped.set(key, arr);
        }
        arr.push(g);
      }

      interface ActiveDerivedScope {
        name: string;
        depth: number;
        trackId: number;
        moduleId: number;
        frameId: number;
        submissionId: number;
        workKind: number;
        flags: number;
        group: string;
        startNs: number;
        endNs: number;
        hasTiming: boolean;
      }

      const flushDerived = (entry: ActiveDerivedScope) => {
        const flags = entry.hasTiming
          ? entry.flags | GPU_SCOPE_FLAG.DerivedSpan
          : entry.flags | GPU_SCOPE_FLAG.DerivedSpan | GPU_SCOPE_FLAG.TimingMissing;
        const startNs = entry.hasTiming ? entry.startNs : 0;
        const endNs = entry.hasTiming ? Math.max(entry.startNs, entry.endNs) : 0;
        this.pushScope({
          uid: this.nextScopeUid++,
          isGpu: true,
          trackId: entry.trackId,
          moduleId: entry.moduleId,
          depth: entry.depth,
          name: entry.name,
          group: entry.group,
          frameId: entry.frameId,
          submissionId: entry.submissionId,
          workKind: entry.workKind,
          flags,
          startNs,
          endNs,
          memberPasses: [],
        });
      };

      for (const list of grouped.values()) {
        const activeStack: ActiveDerivedScope[] = [];
        for (const g of list) {
          const timingValid = (g.flags & GPU_SCOPE_FLAG.TimingMissing) === 0;
          const startNs = g.startNs;
          const endNs = Math.max(g.startNs, g.endNs);
          if (timingValid) {
            obsTime(startNs, endNs);
          }
          if (g.frameId >= 0) batchMaxFrame = Math.max(batchMaxFrame, g.frameId);

          const rawGroup = this.str(g.groupStr);
          const segments = rawGroup
            ? rawGroup
                .split("/")
                .map((seg) => seg.trim())
                .filter((seg) => seg.length > 0 && seg !== "Frame")
            : [];

          let lcp = 0;
          while (
            lcp < activeStack.length &&
            lcp < segments.length &&
            activeStack[lcp].name === segments[lcp]
          ) {
            lcp++;
          }
          while (activeStack.length > lcp) {
            const popped = activeStack.pop()!;
            flushDerived(popped);
          }
          for (let d = lcp; d < segments.length; d++) {
            activeStack.push({
              name: segments[d],
              depth: d,
              trackId: g.trackId,
              moduleId: g.moduleId,
              frameId: g.frameId,
              submissionId: g.submissionId,
              workKind: g.workKind,
              flags: (g.flags & GPU_SCOPE_FLAG.ApproxClock) | GPU_SCOPE_FLAG.DerivedSpan,
              group: segments.slice(0, d).join("/"),
              startNs: Number.POSITIVE_INFINITY,
              endNs: 0,
              hasTiming: false,
            });
          }

          if (timingValid) {
            for (const ancestor of activeStack) {
              ancestor.startNs = Math.min(ancestor.startNs, startNs);
              ancestor.endNs = Math.max(ancestor.endNs, endNs);
              ancestor.hasTiming = true;
              ancestor.flags |= g.flags & GPU_SCOPE_FLAG.ApproxClock;
            }
          }

          const stored: StoredScope = {
            uid: this.nextScopeUid++,
            isGpu: true,
            trackId: g.trackId,
            moduleId: g.moduleId,
            depth: segments.length,
            name: this.str(g.nameStr),
            group: segments.join("/"),
            frameId: g.frameId,
            submissionId: g.submissionId,
            workKind: g.workKind,
            flags: g.flags,
            startNs,
            endNs,
            memberPasses: g.memberPassStrs.map((id) => this.str(id)),
          };
          this.pushScope(stored);
        }
        while (activeStack.length > 0) {
          flushDerived(activeStack.pop()!);
        }
      }
    }

    for (const c of batch.counters) {
      obsTime(c.timeNs, c.timeNs);
      if (c.frameId >= 0) batchMaxFrame = Math.max(batchMaxFrame, c.frameId);
      let arr = this.countersByTrack.get(c.trackId);
      if (!arr) {
        arr = [];
        this.countersByTrack.set(c.trackId, arr);
      }
      arr.push({
        trackId: c.trackId,
        moduleId: c.moduleId,
        frameId: c.frameId,
        timeNs: c.timeNs,
        value: c.value,
        missing: (c.sampleFlags & COUNTER_SAMPLE_FLAG.Missing) !== 0 || !Number.isFinite(c.value),
        addDelta: (c.sampleFlags & COUNTER_SAMPLE_FLAG.AddDelta) !== 0,
      });
    }

    for (const m of batch.markers) {
      obsTime(m.timeNs, m.timeNs);
      if (m.frameId >= 0) batchMaxFrame = Math.max(batchMaxFrame, m.frameId);
      this.markers.push({
        trackId: m.trackId,
        moduleId: m.moduleId,
        name: this.str(m.nameStr),
        frameId: m.frameId,
        timeNs: m.timeNs,
      });
    }

    for (const f of batch.frames) {
      if (f.frameId < 0) continue;
      batchMaxFrame = Math.max(batchMaxFrame, f.frameId);
      obsTime(f.startNs, f.endNs);
      const existing = this.framesById.get(f.frameId);
      const hasGpu = (f.flags & FRAME_FLAG.HasGpu) !== 0;
      const approx = (f.flags & FRAME_FLAG.GpuApproxAligned) !== 0;
      const gpuMissing = (f.flags & FRAME_FLAG.GpuMissing) !== 0;
      if (existing) {
        if (f.cpuNs > 0) {
          existing.startNs = Math.min(existing.startNs, f.startNs);
          existing.endNs = Math.max(existing.endNs, f.endNs);
          existing.cpuNs = f.cpuNs;
        }
        if (hasGpu) {
          existing.hasGpu = true;
          existing.gpuStartNs = f.gpuStartNs;
          existing.gpuEndNs = f.gpuEndNs;
          existing.gpuApproxAligned = approx;
          existing.gpuMissing = gpuMissing;
          existing.submissionId = f.submissionId || existing.submissionId;
        }
      } else {
        this.framesById.set(f.frameId, {
          frameId: f.frameId,
          startNs: f.startNs,
          endNs: Math.max(f.startNs, f.endNs),
          cpuNs: f.cpuNs,
          gpuStartNs: hasGpu ? f.gpuStartNs : 0,
          gpuEndNs: hasGpu ? f.gpuEndNs : 0,
          hasGpu,
          gpuApproxAligned: approx,
          gpuMissing,
          submissionId: f.submissionId,
        });
        this.frameOrder.push(f.frameId);
      }
    }

    if (rawBytes) {
      this.retainedChunks.push({
        seq: header.seq,
        bytes: rawBytes,
        maxFrameId: batchMaxFrame,
      });
      this.retainedBytes += rawBytes.byteLength;
    }

    if (this.boundedMode) {
      this.enforceCircularBounds();
    }
  }

  private pushScope(s: StoredScope): void {
    let arr = this.scopesByTrack.get(s.trackId);
    if (!arr) {
      arr = [];
      this.scopesByTrack.set(s.trackId, arr);
    }
    arr.push(s);
    this.scopeByUid.set(s.uid, s);
  }

  private enforceCircularBounds(): void {
    let cutoffTimeNs = -1;
    while (this.frameOrder.length > this.maxFrames) {
      const oldestId = this.frameOrder.shift()!;
      const oldFrame = this.framesById.get(oldestId);
      this.framesById.delete(oldestId);
      this.evictedFrames += 1;
      if (oldFrame) {
        cutoffTimeNs = Math.max(cutoffTimeNs, oldFrame.endNs);
      }
    }
    while (this.retainedBytes > this.maxBytes && this.retainedChunks.length > 1) {
      const removed = this.retainedChunks.shift()!;
      this.retainedBytes -= removed.bytes.byteLength;
      if (removed.maxFrameId >= 0) {
        while (this.frameOrder.length > 0 && this.frameOrder[0] <= removed.maxFrameId) {
          const fid = this.frameOrder.shift()!;
          const oldF = this.framesById.get(fid);
          this.framesById.delete(fid);
          this.evictedFrames += 1;
          if (oldF) cutoffTimeNs = Math.max(cutoffTimeNs, oldF.endNs);
        }
      }
    }
    if (cutoffTimeNs >= 0) {
      for (const [tid, list] of this.scopesByTrack.entries()) {
        const kept: StoredScope[] = [];
        for (const s of list) {
          if (s.endNs >= cutoffTimeNs) {
            kept.push(s);
          } else {
            this.scopeByUid.delete(s.uid);
          }
        }
        this.scopesByTrack.set(tid, kept);
      }
      for (const [tid, list] of this.countersByTrack.entries()) {
        this.countersByTrack.set(
          tid,
          list.filter((c) => c.timeNs >= cutoffTimeNs)
        );
      }
      this.markers = this.markers.filter((m) => m.timeNs >= cutoffTimeNs);
      this.gaps = this.gaps.filter((g) => g.endNs >= cutoffTimeNs);
      this.retainedChunks = this.retainedChunks.filter((c) => {
        if (c.maxFrameId >= 0 && this.frameOrder.length > 0 && c.maxFrameId < this.frameOrder[0]) {
          this.retainedBytes -= c.bytes.byteLength;
          return false;
        }
        return true;
      });
      this.recomputeTimeBounds();
    }
  }

  private recomputeTimeBounds(): void {
    let minT = Number.POSITIVE_INFINITY;
    let maxT = 0;
    for (const list of this.scopesByTrack.values()) {
      for (const s of list) {
        minT = Math.min(minT, s.startNs);
        maxT = Math.max(maxT, s.endNs);
      }
    }
    for (const f of this.framesById.values()) {
      minT = Math.min(minT, f.startNs);
      maxT = Math.max(maxT, f.endNs);
    }
    this.minTimeNs = minT;
    this.maxTimeNs = maxT;
  }

  getScopeByUid(uid: number): StoredScope | null {
    return this.scopeByUid.get(uid) ?? null;
  }

  getFrameByIndex(idx: number): StoredFrame | null {
    if (idx < 0 || idx >= this.frameOrder.length) return null;
    return this.framesById.get(this.frameOrder[idx]) ?? null;
  }

  getFrameCount(): number {
    return this.frameOrder.length;
  }

  getFullMetadata(): MetadataDelta {
    return {
      strings: Array.from(this.strings.entries()).map(([id, text]) => ({ id, text })),
      modules: Array.from(this.modules.values()),
      tracks: Array.from(this.tracks.values()),
    };
  }

  /** Synthesizes a self-contained `.fprof` file from the currently retained circular window. */
  exportCircularWindowFile(): Uint8Array {
    const sid = this.sessionId || 1;
    const baseHeader: SessionHeaderPayload = this.sessionHeader
      ? { ...this.sessionHeader, metadata: this.getFullMetadata() }
      : {
          platform: 1,
          gpuClockCalibrated: false,
          capabilities: 0,
          clockOriginNs: Number.isFinite(this.minTimeNs) ? this.minTimeNs : 0,
          clockFreqHz: 1_000_000_000,
          targetName: "Falx Profiler",
          adapterName: "",
          sentinel: "FALX_PROFILER_RUNTIME_V1",
          metadata: this.getFullMetadata(),
        };
    const headerChunk = encodeChunk(
      sid,
      0,
      CHUNK_FLAG.DictSnapshot,
      Number.isFinite(this.minTimeNs) ? this.minTimeNs : Number.POSITIVE_INFINITY,
      this.maxTimeNs,
      { kind: "sessionHeader", data: baseHeader }
    );
    const rawChunks: Uint8Array[] = [headerChunk];
    for (const rc of this.retainedChunks) {
      rawChunks.push(rc.bytes);
    }
    return buildStandaloneIndexedFile(sid, rawChunks);
  }

  queryViewport(
    viewStartNs: number,
    viewEndNs: number,
    canvasWidthPx: number,
    searchQuery = ""
  ): ViewportQueryResult {
    const width = Math.max(64, Math.floor(canvasWidthPx));
    const spanNs = Math.max(1, viewEndNs - viewStartNs);
    const minPixelNs = spanNs / width;
    const queryLower = searchQuery.trim().toLowerCase();

    const modules: ResolvedModule[] = Array.from(this.modules.values())
      .sort((a, b) => a.id - b.id)
      .map((m) => ({
        id: m.id,
        name: this.str(m.nameStr) || `Module ${m.id}`,
        color: rgbaToCss(m.colorRgba),
        flags: m.flags,
      }));

    const tracks: ResolvedTrack[] = Array.from(this.tracks.values())
      .sort((a, b) => (a.moduleId !== b.moduleId ? a.moduleId - b.moduleId : a.id - b.id))
      .map((t) => ({
        id: t.id,
        moduleId: t.moduleId,
        kind: t.kind,
        counterFlags: t.counterFlags,
        name: this.str(t.nameStr) || `Track ${t.id}`,
        unit: this.str(t.unitStr),
        group: this.str(t.groupStr),
        color: rgbaToCss(t.colorRgba),
        nativeId: t.nativeId,
      }));

    const trackMaxDepth: Record<number, number> = {};
    const scopesByTrack: Record<number, ViewportScopeBar[]> = {};
    const searchMatches: Array<{ uid: number; trackId: number; startNs: number; endNs: number; name: string }> = [];

    for (const [tid, list] of this.scopesByTrack.entries()) {
      let maxD = 0;
      const visible: ViewportScopeBar[] = [];
      // Track last emitted pixel bucket per depth to avoid emitting thousands of sub-pixel duplicates.
      const lastEmittedBucket = new Map<number, number>();
      for (const s of list) {
        const matchedSearch = queryLower.length > 0 && s.name.toLowerCase().includes(queryLower);
        if (matchedSearch) {
          searchMatches.push({
            uid: s.uid,
            trackId: s.trackId,
            startNs: s.startNs,
            endNs: s.endNs,
            name: s.name,
          });
        }
        if (s.depth > maxD) maxD = s.depth;
        if (s.endNs < viewStartNs || s.startNs > viewEndNs) continue;
        const dur = s.endNs - s.startNs;
        const bucket = Math.floor((s.startNs - viewStartNs) / Math.max(1, minPixelNs * 0.75));
        if (!matchedSearch && dur < minPixelNs * 0.4 && lastEmittedBucket.get(s.depth) === bucket) {
          continue;
        }
        lastEmittedBucket.set(s.depth, bucket);
        visible.push({
          uid: s.uid,
          isGpu: s.isGpu,
          trackId: s.trackId,
          moduleId: s.moduleId,
          depth: s.depth,
          name: s.name,
          group: s.group,
          frameId: s.frameId,
          workKind: s.workKind,
          flags: s.flags,
          startNs: s.startNs,
          endNs: s.endNs,
          memberPasses: s.memberPasses,
          matchedSearch,
        });
      }
      trackMaxDepth[tid] = maxD;
      scopesByTrack[tid] = visible;
    }

    // Spike-preserving counter downsampling per pixel bucket.
    const countersByTrack: Record<
      number,
      { minVal: number; maxVal: number; buckets: CounterBucket[] }
    > = {};
    const maxBuckets = Math.min(width, 600);
    const bucketSpan = spanNs / maxBuckets;
    for (const [tid, list] of this.countersByTrack.entries()) {
      let minVal = Number.POSITIVE_INFINITY;
      let maxVal = Number.NEGATIVE_INFINITY;
      const bucketMap = new Map<number, { timeNs: number; min: number; max: number; sum: number; n: number; missing: boolean }>();
      for (const c of list) {
        if (!c.missing && Number.isFinite(c.value)) {
          minVal = Math.min(minVal, c.value);
          maxVal = Math.max(maxVal, c.value);
        }
        if (c.timeNs < viewStartNs - bucketSpan || c.timeNs > viewEndNs + bucketSpan) continue;
        const bi = Math.floor((c.timeNs - viewStartNs) / Math.max(1, bucketSpan));
        const cur = bucketMap.get(bi);
        if (!cur) {
          bucketMap.set(bi, {
            timeNs: c.timeNs,
            min: c.missing ? Number.NaN : c.value,
            max: c.missing ? Number.NaN : c.value,
            sum: c.missing ? 0 : c.value,
            n: c.missing ? 0 : 1,
            missing: c.missing,
          });
        } else if (!c.missing) {
          if (cur.n === 0) {
            cur.min = c.value;
            cur.max = c.value;
          } else {
            cur.min = Math.min(cur.min, c.value);
            cur.max = Math.max(cur.max, c.value);
          }
          cur.sum += c.value;
          cur.n += 1;
          cur.missing = false;
        }
      }
      const buckets: CounterBucket[] = Array.from(bucketMap.entries())
        .sort((a, b) => a[0] - b[0])
        .map(([, b]) => ({
          timeNs: b.timeNs,
          min: b.n > 0 ? b.min : Number.NaN,
          max: b.n > 0 ? b.max : Number.NaN,
          avg: b.n > 0 ? b.sum / b.n : Number.NaN,
          missing: b.missing || b.n === 0,
        }));
      countersByTrack[tid] = {
        minVal: Number.isFinite(minVal) ? minVal : 0,
        maxVal: Number.isFinite(maxVal) ? maxVal : 1,
        buckets,
      };
    }

    const visibleMarkers = this.markers.filter(
      (m) => m.timeNs >= viewStartNs && m.timeNs <= viewEndNs
    );
    const visibleGaps = this.gaps.filter(
      (g) => g.endNs >= viewStartNs && g.startNs <= viewEndNs
    );

    // Frame overview (all retained frames, highlighting spikes > 1.75x median or > 16.67ms).
    const frameOverview: FrameOverviewBar[] = [];
    const totals: number[] = [];
    for (const fid of this.frameOrder) {
      const f = this.framesById.get(fid);
      if (!f) continue;
      const cpuMs = f.cpuNs > 0 ? f.cpuNs / 1_000_000 : (f.endNs - f.startNs) / 1_000_000;
      const gpuMs = f.hasGpu ? (f.gpuEndNs - f.gpuStartNs) / 1_000_000 : null;
      const totalMs = Math.max(cpuMs, gpuMs ?? 0);
      totals.push(totalMs);
      frameOverview.push({
        frameId: f.frameId,
        startNs: f.startNs,
        endNs: Math.max(f.endNs, f.hasGpu ? f.gpuEndNs : f.endNs),
        cpuMs,
        gpuMs,
        totalMs,
        isSpike: false,
      });
    }
    if (totals.length > 0) {
      const sortedTotals = [...totals].sort((a, b) => a - b);
      const median = sortedTotals[Math.floor(sortedTotals.length / 2)];
      const spikeThreshold = Math.max(16.67, median * 1.75);
      for (const bar of frameOverview) {
        bar.isSpike = bar.totalMs > spikeThreshold;
      }
    }

    return {
      sessionId: this.sessionId,
      platformName: PLATFORM_NAMES[this.sessionHeader?.platform ?? 0] ?? "Unknown",
      targetName: this.sessionHeader?.targetName ?? "",
      adapterName: this.sessionHeader?.adapterName ?? "",
      gpuClockCalibrated: this.sessionHeader?.gpuClockCalibrated ?? false,
      gpuTimestampsSupported: ((this.sessionHeader?.capabilities ?? 0) & 1) !== 0,
      minTimeNs: Number.isFinite(this.minTimeNs) ? this.minTimeNs : 0,
      maxTimeNs: this.maxTimeNs,
      totalFrames: this.frameOrder.length,
      evictedFrames: this.evictedFrames,
      totalDroppedBatches: this.totalDroppedBatches,
      totalDroppedEvents: this.totalDroppedEvents,
      truncated: this.truncated,
      modules,
      tracks,
      trackMaxDepth,
      scopesByTrack,
      countersByTrack,
      markers: visibleMarkers,
      gaps: visibleGaps,
      frameOverview,
      searchMatches,
    };
  }

  /**
   * Computes exact range aggregation over `[rangeStartNs, rangeEndNs]`:
   * - Intersecting duration per invocation (`[max(s, t0), min(e, t1)]`), 1 call per intersecting invocation.
   * - Exact Self Time = intersecting inclusive duration minus union of intersecting direct child intervals on the same track.
   * - Call Tree (top-down per track), Bottom-up (inverted callers), Hotspots & Statistics.
   * - Marks statistics `incomplete` when clipped by range boundary or overlapping a dropped data gap.
   */
  analyzeRange(rangeStartNs: number, rangeEndNs: number): RangeAnalysisResult {
    const r0 = Math.min(rangeStartNs, rangeEndNs);
    const r1 = Math.max(rangeStartNs, rangeEndNs);
    const overlappingGaps = this.gaps.filter((g) => g.endNs >= r0 && g.startNs <= r1);
    const hasGapsInRange = overlappingGaps.length > 0;

    const statsMap = new Map<
      string,
      {
        trackId: number;
        trackName: string;
        name: string;
        isGpu: boolean;
        count: number;
        totalNs: number;
        maxNs: number;
        selfNs: number;
        incomplete: boolean;
      }
    >();

    interface TreeAcc {
      id: string;
      name: string;
      trackId: number;
      trackName: string;
      isGpu: boolean;
      count: number;
      totalNs: number;
      maxNs: number;
      selfNs: number;
      incomplete: boolean;
      children: Map<string, TreeAcc>;
    }

    const topDownRoots = new Map<string, TreeAcc>();
    const bottomUpRoots = new Map<string, TreeAcc>();

    const getOrCreateAcc = (
      map: Map<string, TreeAcc>,
      id: string,
      name: string,
      trackId: number,
      trackName: string,
      isGpu: boolean
    ): TreeAcc => {
      let node = map.get(id);
      if (!node) {
        node = {
          id,
          name,
          trackId,
          trackName,
          isGpu,
          count: 0,
          totalNs: 0,
          maxNs: 0,
          selfNs: 0,
          incomplete: false,
          children: new Map(),
        };
        map.set(id, node);
      }
      return node;
    };

    for (const [trackId, rawList] of this.scopesByTrack.entries()) {
      const track = this.tracks.get(trackId);
      const trackName = track ? this.str(track.nameStr) : `Track ${trackId}`;

      // Filter scopes intersecting `[r0, r1]` and sort by (startNs ASC, depth ASC).
      const active = rawList
        .filter((s) => s.endNs > r0 && s.startNs < r1 && (s.flags & GPU_SCOPE_FLAG.TimingMissing) === 0)
        .sort((a, b) => (a.startNs !== b.startNs ? a.startNs - b.startNs : a.depth - b.depth));
      if (active.length === 0) continue;

      // Reconstruct parent-child nesting stack on this track.
      const parentOf = new Array<number>(active.length).fill(-1);
      const directChildren: number[][] = Array.from({ length: active.length }, () => []);
      const stack: number[] = [];

      for (let i = 0; i < active.length; i++) {
        const cur = active[i];
        while (stack.length > 0) {
          const top = active[stack[stack.length - 1]];
          if (top.depth < cur.depth && top.startNs <= cur.startNs && top.endNs >= cur.endNs) {
            break;
          }
          stack.pop();
        }
        if (stack.length > 0) {
          const pIdx = stack[stack.length - 1];
          parentOf[i] = pIdx;
          directChildren[pIdx].push(i);
        }
        stack.push(i);
      }

      // Compute clipped inclusive & exact Self Time per invocation.
      const clippedInclusive = new Float64Array(active.length);
      const clippedSelf = new Float64Array(active.length);
      const isIncomplete = new Uint8Array(active.length);

      for (let i = 0; i < active.length; i++) {
        const s = active[i];
        const cs = Math.max(s.startNs, r0);
        const ce = Math.min(s.endNs, r1);
        const inc = Math.max(0, ce - cs);
        clippedInclusive[i] = inc;

        const childIntervals: Array<[number, number]> = [];
        for (const cIdx of directChildren[i]) {
          const c = active[cIdx];
          const cStart = Math.max(c.startNs, cs);
          const cEnd = Math.min(c.endNs, ce);
          if (cEnd > cStart) childIntervals.push([cStart, cEnd]);
        }
        const childUnion = intervalUnionLength(childIntervals);
        clippedSelf[i] = Math.max(0, inc - childUnion);

        const touchesGap = overlappingGaps.some((g) => g.endNs >= cs && g.startNs <= ce);
        if (s.startNs < r0 || s.endNs > r1 || touchesGap) {
          isIncomplete[i] = 1;
        }
      }

      // Aggregate flat statistics + top-down Call Tree + inverted Bottom-up Tree.
      for (let i = 0; i < active.length; i++) {
        const s = active[i];
        const inc = clippedInclusive[i];
        const self = clippedSelf[i];
        const incomplete = isIncomplete[i] === 1;

        const statKey = `${trackId}:${s.name}`;
        let st = statsMap.get(statKey);
        if (!st) {
          st = {
            trackId,
            trackName,
            name: s.name,
            isGpu: s.isGpu,
            count: 0,
            totalNs: 0,
            maxNs: 0,
            selfNs: 0,
            incomplete: false,
          };
          statsMap.set(statKey, st);
        }
        st.count += 1;
        st.totalNs += inc;
        st.maxNs = Math.max(st.maxNs, inc);
        st.selfNs += self;
        if (incomplete) st.incomplete = true;

        // Build ancestor chain from root -> current invocation.
        const chain: number[] = [];
        let cur = i;
        while (cur !== -1) {
          chain.push(cur);
          cur = parentOf[cur];
        }
        chain.reverse();

        // Top-down Call Tree: walk chain root -> leaf and accumulate on leaf (and ensure parents exist).
        let tdMap = topDownRoots;
        let pathKey = `T${trackId}`;
        for (let d = 0; d < chain.length; d++) {
          const idx = chain[d];
          const item = active[idx];
          pathKey += `/${item.name}`;
          const node = getOrCreateAcc(
            tdMap,
            pathKey,
            item.name,
            trackId,
            trackName,
            item.isGpu
          );
          if (d === chain.length - 1) {
            node.count += 1;
            node.totalNs += inc;
            node.maxNs = Math.max(node.maxNs, inc);
            node.selfNs += self;
            if (incomplete) node.incomplete = true;
          }
          tdMap = node.children;
        }

        // Bottom-up Tree: start at leaf `s` attributing its `self` time upward through callers!
        let buMap = bottomUpRoots;
        let buPath = `BU${trackId}`;
        for (let d = chain.length - 1; d >= 0; d--) {
          const item = active[chain[d]];
          buPath += `<-${item.name}`;
          const node = getOrCreateAcc(
            buMap,
            buPath,
            item.name,
            trackId,
            trackName,
            item.isGpu
          );
          node.count += 1;
          node.selfNs += self;
          node.totalNs += d === chain.length - 1 ? inc : self;
          node.maxNs = Math.max(node.maxNs, d === chain.length - 1 ? inc : self);
          if (incomplete) node.incomplete = true;
          buMap = node.children;
        }
      }
    }

    const statistics: ScopeStatRow[] = Array.from(statsMap.entries())
      .map(([key, v]) => ({
        key,
        trackId: v.trackId,
        trackName: v.trackName,
        name: v.name,
        isGpu: v.isGpu,
        count: v.count,
        totalNs: v.totalNs,
        avgNs: v.count > 0 ? v.totalNs / v.count : 0,
        maxNs: v.maxNs,
        selfNs: v.selfNs,
        incomplete: v.incomplete,
      }))
      .sort((a, b) => b.totalNs - a.totalNs);

    const hotspots = [...statistics].sort((a, b) =>
      b.selfNs !== a.selfNs ? b.selfNs - a.selfNs : b.totalNs - a.totalNs
    );

    const freezeTree = (map: Map<string, TreeAcc>, sortBySelf: boolean): CallTreeNode[] =>
      Array.from(map.values())
        .map((n) => ({
          id: n.id,
          name: n.name,
          trackId: n.trackId,
          trackName: n.trackName,
          isGpu: n.isGpu,
          count: n.count,
          totalNs: n.totalNs,
          avgNs: n.count > 0 ? n.totalNs / n.count : 0,
          maxNs: n.maxNs,
          selfNs: n.selfNs,
          incomplete: n.incomplete,
          children: freezeTree(n.children, sortBySelf),
        }))
        .sort((a, b) => (sortBySelf ? b.selfNs - a.selfNs : b.totalNs - a.totalNs));

    return {
      rangeStartNs: r0,
      rangeEndNs: r1,
      hasGapsInRange,
      gapCountInRange: overlappingGaps.length,
      statistics,
      hotspots,
      callTree: freezeTree(topDownRoots, false),
      bottomUp: freezeTree(bottomUpRoots, true),
    };
  }

  getFrameDetails(opts: {
    frameId?: number;
    timeNs?: number;
    rangeStartNs?: number;
    rangeEndNs?: number;
  }): FrameDetailsResult {
    let frame: StoredFrame | null = null;
    if (opts.frameId !== undefined && opts.frameId >= 0) {
      frame = this.framesById.get(opts.frameId) ?? null;
    }
    if (!frame && opts.timeNs !== undefined && Number.isFinite(opts.timeNs)) {
      const target = opts.timeNs;
      let bestDist = Number.POSITIVE_INFINITY;
      for (const fid of this.frameOrder) {
        const f = this.framesById.get(fid);
        if (!f) continue;
        const end = Math.max(f.endNs, f.hasGpu ? f.gpuEndNs : f.endNs);
        if (target >= f.startNs && target <= end) {
          frame = f;
          break;
        }
        const dist = target < f.startNs ? f.startNs - target : target - end;
        if (dist < bestDist) {
          bestDist = dist;
          frame = f;
        }
      }
    }

    const resolvedTimeNs =
      opts.timeNs !== undefined && Number.isFinite(opts.timeNs)
        ? opts.timeNs
        : frame
        ? frame.startNs
        : 0;
    const winStart =
      opts.rangeStartNs !== undefined && Number.isFinite(opts.rangeStartNs)
        ? opts.rangeStartNs
        : Number.NEGATIVE_INFINITY;
    const winEnd =
      opts.rangeEndNs !== undefined && Number.isFinite(opts.rangeEndNs)
        ? opts.rangeEndNs
        : Number.POSITIVE_INFINITY;

    const rendering = {
      drawCalls: null as number | null,
      triangles: null as number | null,
      dispatches: null as number | null,
      renderPasses: null as number | null,
    };
    const counters: FrameCounterEntry[] = [];

    const sortedTracks = Array.from(this.tracks.values()).sort((a, b) =>
      a.moduleId !== b.moduleId ? a.moduleId - b.moduleId : a.id - b.id
    );
    for (const t of sortedTracks) {
      if (t.kind !== TRACK_KIND.Counter) continue;
      const samples = this.countersByTrack.get(t.id) || [];
      let chosen: StoredCounter | null = null;
      if (frame) {
        for (let i = samples.length - 1; i >= 0; i--) {
          if (samples[i].frameId === frame.frameId) {
            chosen = samples[i];
            break;
          }
        }
      }
      if (!chosen && samples.length > 0) {
        let bestD = Number.POSITIVE_INFINITY;
        for (const s of samples) {
          const d = Math.abs(s.timeNs - resolvedTimeNs);
          if (d < bestD) {
            bestD = d;
            chosen = s;
          }
        }
      }

      let wMin = Number.POSITIVE_INFINITY;
      let wMax = Number.NEGATIVE_INFINITY;
      let wSum = 0;
      let wCount = 0;
      for (const s of samples) {
        if (s.timeNs < winStart || s.timeNs > winEnd) continue;
        if (s.missing || !Number.isFinite(s.value)) continue;
        if (s.value < wMin) wMin = s.value;
        if (s.value > wMax) wMax = s.value;
        wSum += s.value;
        wCount += 1;
      }

      const name = this.str(t.nameStr) || `Counter ${t.id}`;
      const mod = this.modules.get(t.moduleId);
      const moduleName = mod ? this.str(mod.nameStr) || `Module ${mod.id}` : `Module ${t.moduleId}`;
      const val = chosen && !chosen.missing && Number.isFinite(chosen.value) ? chosen.value : null;

      if (t.moduleId === MODULE_ID.Rendering) {
        const lower = name.toLowerCase();
        if (lower === "draw calls" || lower === "drawcalls") rendering.drawCalls = val;
        else if (lower === "triangles") rendering.triangles = val;
        else if (lower === "dispatch" || lower === "dispatches") rendering.dispatches = val;
        else if (lower === "render passes" || lower === "renderpasses") rendering.renderPasses = val;
      }

      counters.push({
        trackId: t.id,
        moduleId: t.moduleId,
        moduleName,
        name,
        unit: this.str(t.unitStr),
        color: rgbaToCss(t.colorRgba),
        value: val,
        windowMin: wCount > 0 ? wMin : null,
        windowAvg: wCount > 0 ? wSum / wCount : null,
        windowMax: wCount > 0 ? wMax : null,
      });
    }

    return {
      frame,
      timeNs: resolvedTimeNs,
      rendering,
      counters,
    };
  }
}
