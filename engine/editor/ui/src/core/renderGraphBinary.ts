/**
 * Zero-dependency ArrayBuffer/DataView decoder & encoder for Falx RenderGraph v2
 * compact binary snapshots (`FLXRG001`, 56-byte 8-byte-aligned little-endian header).
 *
 * Byte layout MUST stay bit-exact with `engine/runtime/render/graph/snapshot.rs`.
 */

export const SNAPSHOT_MAGIC = "FLXRG001";
export const SNAPSHOT_VERSION = 1;
export const SNAPSHOT_HEADER_BYTES = 56;
export const NONE_U16 = 0xffff;

export const RgCaptureMode = {
  Off: 0,
  CaptureNextFrame: 1,
  Live: 2,
} as const;
export type RgCaptureMode = (typeof RgCaptureMode)[keyof typeof RgCaptureMode];

export interface RgDebugScope {
  name: string;
  parent: number | null;
}

export interface RgDebugRpGroup {
  firstPass: number;
  passCount: number;
  subpassStart: number;
  subpassCount: number;
  colorCount: number;
  hasDepth: boolean;
  loweredFromSubpass: boolean;
}

export interface RgDebugSubpass {
  rpGroupId: number;
  subpassIndex: number;
  firstPass: number;
  passCount: number;
  inputAttachmentCount: number;
}

export interface RgDebugPass {
  id: number;
  name: string;
  scopeId: number;
  execOrder: number | null;
  /** 0 = Raster, 1 = Compute, 2 = Copy */
  kind: number;
  /** 0 = Graphics, 1 = Compute, 2 = Copy */
  queue: number;
  isCulled: boolean;
  flags: number;
  rpGroupId: number | null;
  subpassIndex: number;
  gpuTimeMs: number | null;
  accessStart: number;
  accessCount: number;
  barrierStart: number;
  barrierCount: number;
}

export interface RgDebugResource {
  id: number;
  name: string;
  format: string;
  mipLevels: number;
  /** 0 = Texture, 1 = Buffer */
  kind: number;
  /** 0 = Transient, 1 = External, 2 = Extracted */
  backing: number;
  isCulled: boolean;
  memorylessEligible: boolean;
  isMemoryless: boolean;
  samples: number;
  width: number;
  height: number;
  depthOrLayers: number;
  sizeBytes: number;
  deducedUsage: number;
  firstUse: number | null;
  lastUse: number | null;
  poolSlotId: number | null;
  pingPongSource: number | null;
  poolOffset: number;
}

export interface RgDebugAccess {
  passId: number;
  resourceId: number;
  stateFlags: number;
  /** 0 = Read, 1 = Write, 2 = ReadWrite */
  mode: number;
  isAttachment: boolean;
  /** 0 = None, 1 = Load, 2 = Clear, 3 = DontCare */
  loadOp: number;
  /** 0 = None, 1 = Store, 2 = Discard */
  storeOp: number;
  loadOptDontCare: boolean;
  storeOptDiscard: boolean;
  /** 0 = All, 1 = Depth, 2 = Stencil */
  aspect: number;
  baseMip: number;
  mipCount: number;
  baseLayer: number;
}

export interface RgDebugBarrier {
  /** null = Epilogue barrier */
  passId: number | null;
  resourceId: number;
  /** 0 = Transition, 1 = Uav, 2 = Aliasing */
  kind: number;
  /** 0 = All, 1 = Depth, 2 = Stencil */
  aspect: number;
  aliasPrevResource: number | null;
  oldState: number;
  newState: number;
  baseMip: number;
  mipCount: number;
  baseLayer: number;
  layerCount: number;
}

export interface RgDebugEdge {
  fromPass: number;
  toPass: number;
  resourceId: number;
  /** 0 = RAW, 1 = WAR, 2 = WAW */
  depKind: number;
}

export interface RgDebugPoolSlot {
  slotId: number;
  isBuffer: boolean;
  isMemoryless: boolean;
  descSummary: string;
  capacityBytes: number;
}

export interface RgSnapshot {
  version: number;
  nativeSubpasses: boolean;
  transientAttachments: boolean;
  framebufferFetch: boolean;
  immediateMode: boolean;
  frameIndex: number;
  logicalMemoryBytes: number;
  physicalMemoryBytes: number;
  scopes: RgDebugScope[];
  rpGroups: RgDebugRpGroup[];
  subpasses: RgDebugSubpass[];
  passes: RgDebugPass[];
  resources: RgDebugResource[];
  accesses: RgDebugAccess[];
  barriers: RgDebugBarrier[];
  edges: RgDebugEdge[];
  poolSlots: RgDebugPoolSlot[];
}

const textDecoder = new TextDecoder();
const textEncoder = new TextEncoder();

class BinReader {
  private readonly view: DataView;
  private readonly bytes: Uint8Array;
  private offset = 0;

  constructor(input: Uint8Array | ArrayBuffer) {
    if (input instanceof ArrayBuffer) {
      this.bytes = new Uint8Array(input);
      this.view = new DataView(input);
    } else {
      this.bytes = input;
      this.view = new DataView(input.buffer, input.byteOffset, input.byteLength);
    }
  }

  private ensure(n: number): void {
    if (this.offset + n > this.bytes.byteLength) {
      throw new Error(
        `FLXRG001 binary truncated at offset ${this.offset} (need ${n}, len ${this.bytes.byteLength})`
      );
    }
  }

  u8(): number {
    this.ensure(1);
    const v = this.view.getUint8(this.offset);
    this.offset += 1;
    return v;
  }

  bool(): boolean {
    const v = this.u8();
    if (v !== 0 && v !== 1) {
      throw new Error(`FLXRG001 invalid boolean byte ${v} at offset ${this.offset - 1}`);
    }
    return v === 1;
  }

  u16(): number {
    this.ensure(2);
    const v = this.view.getUint16(this.offset, true);
    this.offset += 2;
    return v;
  }

  u32(): number {
    this.ensure(4);
    const v = this.view.getUint32(this.offset, true);
    this.offset += 4;
    return v;
  }

  f32(): number {
    this.ensure(4);
    const v = this.view.getFloat32(this.offset, true);
    this.offset += 4;
    return v;
  }

  u64Number(): number {
    this.ensure(8);
    const lo = this.view.getUint32(this.offset, true);
    const hi = this.view.getUint32(this.offset + 4, true);
    this.offset += 8;
    return hi * 4294967296 + lo;
  }

  slice(n: number): Uint8Array {
    this.ensure(n);
    const out = this.bytes.subarray(this.offset, this.offset + n);
    this.offset += n;
    return out;
  }

  done(): void {
    if (this.offset !== this.bytes.byteLength) {
      throw new Error(
        `FLXRG001 trailing bytes: consumed ${this.offset} of ${this.bytes.byteLength}`
      );
    }
  }
}

function optU16(v: number): number | null {
  return v === NONE_U16 ? null : v;
}

export function decodeRenderGraphBinary(input: Uint8Array | ArrayBuffer): RgSnapshot {
  const byteLen = input instanceof ArrayBuffer ? input.byteLength : input.byteLength;
  if (byteLen < SNAPSHOT_HEADER_BYTES) {
    throw new Error(
      `FLXRG001 snapshot truncated before header (${byteLen} < ${SNAPSHOT_HEADER_BYTES})`
    );
  }
  const r = new BinReader(input);
  const magic = textDecoder.decode(r.slice(8));
  if (magic !== SNAPSHOT_MAGIC) {
    throw new Error(`Invalid FLXRG001 snapshot magic: "${magic}"`);
  }
  const version = r.u16();
  if (version !== SNAPSHOT_VERSION) {
    throw new Error(`Unsupported FLXRG001 snapshot version: ${version}`);
  }
  const flags = r.u16();
  const frameIndex = r.u64Number();
  const logicalMemoryBytes = r.u64Number();
  const physicalMemoryBytes = r.u64Number();

  const stringCount = r.u16();
  const scopeCount = r.u16();
  const passCount = r.u16();
  const rpGroupCount = r.u16();
  const subpassCount = r.u16();
  const resourceCount = r.u16();
  const accessCount = r.u16();
  const barrierCount = r.u16();
  const edgeCount = r.u16();
  const poolSlotCount = r.u16();

  const strings: string[] = new Array(stringCount);
  for (let i = 0; i < stringCount; i++) {
    const len = r.u16();
    strings[i] = textDecoder.decode(r.slice(len));
  }
  const strAt = (id: number): string => {
    if (id >= strings.length) {
      throw new Error(`FLXRG001 string id ${id} out of range (${strings.length})`);
    }
    return strings[id];
  };

  const scopes: RgDebugScope[] = new Array(scopeCount);
  for (let i = 0; i < scopeCount; i++) {
    const name = strAt(r.u16());
    const parent = optU16(r.u16());
    scopes[i] = { name, parent };
  }

  const rpGroups: RgDebugRpGroup[] = new Array(rpGroupCount);
  for (let i = 0; i < rpGroupCount; i++) {
    const firstPass = r.u16();
    const gPassCount = r.u16();
    const subpassStart = r.u16();
    const gSubpassCount = r.u16();
    const colorCount = r.u8();
    const hasDepth = r.bool();
    const loweredFromSubpass = r.bool();
    r.u8(); // pad
    rpGroups[i] = {
      firstPass,
      passCount: gPassCount,
      subpassStart,
      subpassCount: gSubpassCount,
      colorCount,
      hasDepth,
      loweredFromSubpass,
    };
  }

  const subpasses: RgDebugSubpass[] = new Array(subpassCount);
  for (let i = 0; i < subpassCount; i++) {
    subpasses[i] = {
      rpGroupId: r.u16(),
      subpassIndex: r.u16(),
      firstPass: r.u16(),
      passCount: r.u16(),
      inputAttachmentCount: r.u16(),
    };
  }

  const passes: RgDebugPass[] = new Array(passCount);
  for (let i = 0; i < passCount; i++) {
    const id = r.u16();
    const name = strAt(r.u16());
    const scopeId = r.u16();
    const execOrder = optU16(r.u16());
    const kind = r.u8();
    const queue = r.u8();
    const isCulled = r.bool();
    r.u8(); // pad
    const pflags = r.u32();
    const rpGroupId = optU16(r.u16());
    const subpassIndex = r.u16();
    const gpuTimeRaw = r.f32();
    const gpuTimeMs = Number.isFinite(gpuTimeRaw) ? gpuTimeRaw : null;
    const accessStart = r.u16();
    const pAccessCount = r.u16();
    const barrierStart = r.u16();
    const pBarrierCount = r.u16();
    passes[i] = {
      id,
      name,
      scopeId,
      execOrder,
      kind,
      queue,
      isCulled,
      flags: pflags,
      rpGroupId,
      subpassIndex,
      gpuTimeMs,
      accessStart,
      accessCount: pAccessCount,
      barrierStart,
      barrierCount: pBarrierCount,
    };
  }

  const resources: RgDebugResource[] = new Array(resourceCount);
  for (let i = 0; i < resourceCount; i++) {
    const id = r.u16();
    const name = strAt(r.u16());
    const format = strAt(r.u16());
    const mipLevels = r.u16();
    const kind = r.u8();
    const backing = r.u8();
    const rflags = r.u8();
    const samples = r.u8();
    const width = r.u32();
    const height = r.u32();
    const depthOrLayers = r.u32();
    const sizeBytes = r.u64Number();
    const deducedUsage = r.u32();
    const firstUse = optU16(r.u16());
    const lastUse = optU16(r.u16());
    const poolSlotId = optU16(r.u16());
    const pingPongSource = optU16(r.u16());
    const poolOffset = r.u32();
    resources[i] = {
      id,
      name,
      format,
      mipLevels,
      kind,
      backing,
      isCulled: (rflags & 1) !== 0,
      memorylessEligible: (rflags & 2) !== 0,
      isMemoryless: (rflags & 4) !== 0,
      samples,
      width,
      height,
      depthOrLayers,
      sizeBytes,
      deducedUsage,
      firstUse,
      lastUse,
      poolSlotId,
      pingPongSource,
      poolOffset,
    };
  }

  const accesses: RgDebugAccess[] = new Array(accessCount);
  for (let i = 0; i < accessCount; i++) {
    const passId = r.u16();
    const resourceId = r.u16();
    const stateFlags = r.u32();
    const mode = r.u8();
    const isAttachment = r.bool();
    const loadOp = r.u8();
    const storeOp = r.u8();
    const optFlags = r.u8();
    const aspect = r.u8();
    const baseMip = r.u16();
    const mipCount = r.u16();
    const baseLayer = r.u16();
    accesses[i] = {
      passId,
      resourceId,
      stateFlags,
      mode,
      isAttachment,
      loadOp,
      storeOp,
      loadOptDontCare: (optFlags & 1) !== 0,
      storeOptDiscard: (optFlags & 2) !== 0,
      aspect,
      baseMip,
      mipCount,
      baseLayer,
    };
  }

  const barriers: RgDebugBarrier[] = new Array(barrierCount);
  for (let i = 0; i < barrierCount; i++) {
    const passId = optU16(r.u16());
    const resourceId = r.u16();
    const kind = r.u8();
    const aspect = r.u8();
    const aliasPrevResource = optU16(r.u16());
    const oldState = r.u32();
    const newState = r.u32();
    const baseMip = r.u16();
    const mipCount = r.u16();
    const baseLayer = r.u16();
    const layerCount = r.u16();
    barriers[i] = {
      passId,
      resourceId,
      kind,
      aspect,
      aliasPrevResource,
      oldState,
      newState,
      baseMip,
      mipCount,
      baseLayer,
      layerCount,
    };
  }

  const edges: RgDebugEdge[] = new Array(edgeCount);
  for (let i = 0; i < edgeCount; i++) {
    const fromPass = r.u16();
    const toPass = r.u16();
    const resourceId = r.u16();
    const depKind = r.u8();
    r.u8(); // pad
    edges[i] = { fromPass, toPass, resourceId, depKind };
  }

  const poolSlots: RgDebugPoolSlot[] = new Array(poolSlotCount);
  for (let i = 0; i < poolSlotCount; i++) {
    const slotId = r.u16();
    const isBuffer = r.bool();
    const isMemoryless = r.bool();
    const descSummary = strAt(r.u16());
    r.u16(); // pad
    const capacityBytes = r.u64Number();
    poolSlots[i] = {
      slotId,
      isBuffer,
      isMemoryless,
      descSummary,
      capacityBytes,
    };
  }

  r.done();

  return {
    version,
    nativeSubpasses: (flags & (1 << 0)) !== 0,
    transientAttachments: (flags & (1 << 1)) !== 0,
    framebufferFetch: (flags & (1 << 2)) !== 0,
    immediateMode: (flags & (1 << 3)) !== 0,
    frameIndex,
    logicalMemoryBytes,
    physicalMemoryBytes,
    scopes,
    rpGroups,
    subpasses,
    passes,
    resources,
    accesses,
    barriers,
    edges,
    poolSlots,
  };
}

class BinWriter {
  private buf: Uint8Array;
  private view: DataView;
  private len = 0;

  constructor(initialCapacity = 4096) {
    this.buf = new Uint8Array(initialCapacity);
    this.view = new DataView(this.buf.buffer);
  }

  private grow(extra: number): void {
    const needed = this.len + extra;
    if (needed <= this.buf.byteLength) return;
    let next = this.buf.byteLength * 2;
    while (next < needed) next *= 2;
    const copy = new Uint8Array(next);
    copy.set(this.buf.subarray(0, this.len));
    this.buf = copy;
    this.view = new DataView(this.buf.buffer);
  }

  u8(v: number): void {
    this.grow(1);
    this.view.setUint8(this.len, v);
    this.len += 1;
  }

  u16(v: number): void {
    this.grow(2);
    this.view.setUint16(this.len, v, true);
    this.len += 2;
  }

  u32(v: number): void {
    this.grow(4);
    this.view.setUint32(this.len, v, true);
    this.len += 4;
  }

  f32(v: number): void {
    this.grow(4);
    this.view.setFloat32(this.len, v, true);
    this.len += 4;
  }

  u64Number(v: number): void {
    this.grow(8);
    const lo = v >>> 0;
    const hi = Math.floor(v / 4294967296) >>> 0;
    this.view.setUint32(this.len, lo, true);
    this.view.setUint32(this.len + 4, hi, true);
    this.len += 8;
  }

  bytes(data: Uint8Array): void {
    this.grow(data.byteLength);
    this.buf.set(data, this.len);
    this.len += data.byteLength;
  }

  finish(): Uint8Array {
    return this.buf.slice(0, this.len);
  }
}

export function encodeRenderGraphBinary(snap: RgSnapshot): Uint8Array {
  const strings: string[] = [];
  const lookup = new Map<string, number>();
  const intern = (s: string): number => {
    const existing = lookup.get(s);
    if (existing !== undefined) return existing;
    const id = strings.length;
    strings.push(s);
    lookup.set(s, id);
    return id;
  };

  const scopeNames = snap.scopes.map((s) => intern(s.name));
  const passNames = snap.passes.map((p) => intern(p.name));
  const resNames = snap.resources.map((r) => [intern(r.name), intern(r.format)] as const);
  const slotDescs = snap.poolSlots.map((s) => intern(s.descSummary));

  let flags = 0;
  if (snap.nativeSubpasses) flags |= 1 << 0;
  if (snap.transientAttachments) flags |= 1 << 1;
  if (snap.framebufferFetch) flags |= 1 << 2;
  if (snap.immediateMode) flags |= 1 << 3;

  const w = new BinWriter();
  w.bytes(textEncoder.encode(SNAPSHOT_MAGIC));
  w.u16(snap.version);
  w.u16(flags);
  w.u64Number(snap.frameIndex);
  w.u64Number(snap.logicalMemoryBytes);
  w.u64Number(snap.physicalMemoryBytes);
  w.u16(strings.length);
  w.u16(snap.scopes.length);
  w.u16(snap.passes.length);
  w.u16(snap.rpGroups.length);
  w.u16(snap.subpasses.length);
  w.u16(snap.resources.length);
  w.u16(snap.accesses.length);
  w.u16(snap.barriers.length);
  w.u16(snap.edges.length);
  w.u16(snap.poolSlots.length);

  for (const s of strings) {
    const encoded = textEncoder.encode(s);
    w.u16(encoded.byteLength);
    w.bytes(encoded);
  }
  for (let i = 0; i < snap.scopes.length; i++) {
    w.u16(scopeNames[i]);
    w.u16(snap.scopes[i].parent ?? NONE_U16);
  }
  for (const g of snap.rpGroups) {
    w.u16(g.firstPass);
    w.u16(g.passCount);
    w.u16(g.subpassStart);
    w.u16(g.subpassCount);
    w.u8(g.colorCount);
    w.u8(g.hasDepth ? 1 : 0);
    w.u8(g.loweredFromSubpass ? 1 : 0);
    w.u8(0);
  }
  for (const sp of snap.subpasses) {
    w.u16(sp.rpGroupId);
    w.u16(sp.subpassIndex);
    w.u16(sp.firstPass);
    w.u16(sp.passCount);
    w.u16(sp.inputAttachmentCount);
  }
  for (let i = 0; i < snap.passes.length; i++) {
    const p = snap.passes[i];
    w.u16(p.id);
    w.u16(passNames[i]);
    w.u16(p.scopeId);
    w.u16(p.execOrder ?? NONE_U16);
    w.u8(p.kind);
    w.u8(p.queue);
    w.u8(p.isCulled ? 1 : 0);
    w.u8(0);
    w.u32(p.flags);
    w.u16(p.rpGroupId ?? NONE_U16);
    w.u16(p.subpassIndex);
    w.f32(p.gpuTimeMs ?? Number.NaN);
    w.u16(p.accessStart);
    w.u16(p.accessCount);
    w.u16(p.barrierStart);
    w.u16(p.barrierCount);
  }
  for (let i = 0; i < snap.resources.length; i++) {
    const res = snap.resources[i];
    let rflags = 0;
    if (res.isCulled) rflags |= 1 << 0;
    if (res.memorylessEligible) rflags |= 1 << 1;
    if (res.isMemoryless) rflags |= 1 << 2;
    w.u16(res.id);
    w.u16(resNames[i][0]);
    w.u16(resNames[i][1]);
    w.u16(res.mipLevels);
    w.u8(res.kind);
    w.u8(res.backing);
    w.u8(rflags);
    w.u8(res.samples);
    w.u32(res.width);
    w.u32(res.height);
    w.u32(res.depthOrLayers);
    w.u64Number(res.sizeBytes);
    w.u32(res.deducedUsage);
    w.u16(res.firstUse ?? NONE_U16);
    w.u16(res.lastUse ?? NONE_U16);
    w.u16(res.poolSlotId ?? NONE_U16);
    w.u16(res.pingPongSource ?? NONE_U16);
    w.u32(res.poolOffset);
  }
  for (const a of snap.accesses) {
    let opt = 0;
    if (a.loadOptDontCare) opt |= 1 << 0;
    if (a.storeOptDiscard) opt |= 1 << 1;
    w.u16(a.passId);
    w.u16(a.resourceId);
    w.u32(a.stateFlags);
    w.u8(a.mode);
    w.u8(a.isAttachment ? 1 : 0);
    w.u8(a.loadOp);
    w.u8(a.storeOp);
    w.u8(opt);
    w.u8(a.aspect);
    w.u16(a.baseMip);
    w.u16(a.mipCount);
    w.u16(a.baseLayer);
  }
  for (const b of snap.barriers) {
    w.u16(b.passId ?? NONE_U16);
    w.u16(b.resourceId);
    w.u8(b.kind);
    w.u8(b.aspect);
    w.u16(b.aliasPrevResource ?? NONE_U16);
    w.u32(b.oldState);
    w.u32(b.newState);
    w.u16(b.baseMip);
    w.u16(b.mipCount);
    w.u16(b.baseLayer);
    w.u16(b.layerCount);
  }
  for (const e of snap.edges) {
    w.u16(e.fromPass);
    w.u16(e.toPass);
    w.u16(e.resourceId);
    w.u8(e.depKind);
    w.u8(0);
  }
  for (let i = 0; i < snap.poolSlots.length; i++) {
    const s = snap.poolSlots[i];
    w.u16(s.slotId);
    w.u8(s.isBuffer ? 1 : 0);
    w.u8(s.isMemoryless ? 1 : 0);
    w.u16(slotDescs[i]);
    w.u16(0);
    w.u64Number(s.capacityBytes);
  }
  return w.finish();
}

// ============================================================================
// Formatting Helpers (matching Rust ResourceStateFlags & TextureUsage/BufferUsage)
// ============================================================================

const STATE_NAMES: ReadonlyArray<readonly [number, string]> = [
  [1 << 0, "VERTEX"],
  [1 << 1, "INDEX"],
  [1 << 2, "INDIRECT"],
  [1 << 3, "UNIFORM"],
  [1 << 4, "SRV_VS"],
  [1 << 5, "SRV_PS"],
  [1 << 6, "SRV_CS"],
  [1 << 7, "INPUT_ATT"],
  [1 << 8, "DEPTH_RO"],
  [1 << 9, "COPY_SRC"],
  [1 << 10, "PRESENT"],
  [1 << 16, "COLOR_W"],
  [1 << 17, "FETCH_RW"],
  [1 << 18, "DEPTH_W"],
  [1 << 19, "UAV_W_CS"],
  [1 << 20, "UAV_W_PS"],
  [1 << 21, "UAV_RW_CS"],
  [1 << 22, "UAV_RW_PS"],
  [1 << 23, "COPY_DST"],
];

export function formatStateFlags(bits: number): string {
  if (bits === 0) return "UNDEFINED";
  const parts: string[] = [];
  for (const [mask, label] of STATE_NAMES) {
    if ((bits & mask) !== 0) parts.push(label);
  }
  return parts.length > 0 ? parts.join(" | ") : `0x${bits.toString(16)}`;
}

const TEX_USAGE_NAMES: ReadonlyArray<readonly [number, string]> = [
  [1, "RENDER_ATTACHMENT"],
  [2, "SAMPLED"],
  [4, "COPY_SRC"],
  [8, "COPY_DST"],
  [16, "STORAGE"],
  [32, "TRANSIENT"],
];

const BUF_USAGE_NAMES: ReadonlyArray<readonly [number, string]> = [
  [1, "VERTEX"],
  [2, "INDEX"],
  [4, "UNIFORM"],
  [8, "STORAGE"],
  [16, "COPY_SRC"],
  [32, "COPY_DST"],
  [64, "MAP_READ"],
  [128, "INDIRECT"],
];

export function formatUsageFlags(bits: number, isBuffer: boolean): string {
  const table = isBuffer ? BUF_USAGE_NAMES : TEX_USAGE_NAMES;
  const parts: string[] = [];
  for (const [mask, label] of table) {
    if ((bits & mask) !== 0) parts.push(label);
  }
  return parts.length > 0 ? parts.join(" | ") : "NONE";
}

export function formatBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

export function formatPassKind(kind: number): "Raster" | "Compute" | "Copy" {
  if (kind === 1) return "Compute";
  if (kind === 2) return "Copy";
  return "Raster";
}

export function formatBacking(backing: number): "Transient" | "External" | "Extracted" {
  if (backing === 1) return "External";
  if (backing === 2) return "Extracted";
  return "Transient";
}

export function formatAccessMode(mode: number): "R" | "W" | "RW" {
  if (mode === 1) return "W";
  if (mode === 2) return "RW";
  return "R";
}

export function formatLoadOp(op: number): string {
  switch (op) {
    case 1:
      return "Load";
    case 2:
      return "Clear";
    case 3:
      return "DontCare";
    default:
      return "None";
  }
}

export function formatStoreOp(op: number): string {
  switch (op) {
    case 1:
      return "Store";
    case 2:
      return "Discard";
    default:
      return "None";
  }
}

export function formatDepKind(kind: number): "RAW" | "WAR" | "WAW" {
  if (kind === 1) return "WAR";
  if (kind === 2) return "WAW";
  return "RAW";
}

export function formatBarrierKind(kind: number): "Transition" | "UAV" | "Aliasing" {
  if (kind === 1) return "UAV";
  if (kind === 2) return "Aliasing";
  return "Transition";
}

export function formatAspect(aspect: number): "All" | "Depth" | "Stencil" {
  if (aspect === 1) return "Depth";
  if (aspect === 2) return "Stencil";
  return "All";
}

/**
 * Generates a realistic `FLXRG001`-encoded binary snapshot for `?mock=1` preview mode,
 * exercising multi-View scopes, merged RenderPass groups, Subpass lowering, Memoryless depth,
 * culled passes, texture & buffer pool aliasing, and barriers through the exact same binary decoder.
 */
export function createMockRenderGraphBinary(frameIndex: number): Uint8Array {
  const S_SRV_PS = 1 << 5;
  const S_SRV_CS = 1 << 6;
  const S_DEPTH_RO = 1 << 8;
  const S_COLOR_W = 1 << 16;
  const S_DEPTH_W = 1 << 18;
  const S_UAV_W_CS = 1 << 19;

  const snap: RgSnapshot = {
    version: SNAPSHOT_VERSION,
    nativeSubpasses: false,
    transientAttachments: true,
    framebufferFetch: false,
    immediateMode: false,
    frameIndex,
    logicalMemoryBytes: 51_380_224,
    physicalMemoryBytes: 23_068_672,
    scopes: [
      { name: "Frame", parent: null },
      { name: "View_0_Main", parent: 0 },
      { name: "PostProcess", parent: 1 },
      { name: "View_1_Preview", parent: 0 },
    ],
    rpGroups: [
      {
        firstPass: 0,
        passCount: 1,
        subpassStart: 0,
        subpassCount: 1,
        colorCount: 0,
        hasDepth: true,
        loweredFromSubpass: false,
      },
      {
        firstPass: 1,
        passCount: 3,
        subpassStart: 1,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: true,
        loweredFromSubpass: false,
      },
      {
        firstPass: 5,
        passCount: 1,
        subpassStart: 2,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: false,
        loweredFromSubpass: true,
      },
      {
        firstPass: 6,
        passCount: 1,
        subpassStart: 3,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: false,
        loweredFromSubpass: true,
      },
      {
        firstPass: 7,
        passCount: 1,
        subpassStart: 4,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: true,
        loweredFromSubpass: false,
      },
    ],
    subpasses: [
      { rpGroupId: 0, subpassIndex: 0, firstPass: 0, passCount: 1, inputAttachmentCount: 0 },
      { rpGroupId: 1, subpassIndex: 0, firstPass: 1, passCount: 3, inputAttachmentCount: 0 },
      { rpGroupId: 2, subpassIndex: 0, firstPass: 5, passCount: 1, inputAttachmentCount: 0 },
      { rpGroupId: 3, subpassIndex: 0, firstPass: 6, passCount: 1, inputAttachmentCount: 1 },
      { rpGroupId: 4, subpassIndex: 0, firstPass: 7, passCount: 1, inputAttachmentCount: 0 },
    ],
    passes: [
      {
        id: 0,
        name: "ShadowMap",
        scopeId: 1,
        execOrder: 0,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 0,
        subpassIndex: 0,
        gpuTimeMs: 0.42,
        accessStart: 0,
        accessCount: 1,
        barrierStart: 0,
        barrierCount: 1,
      },
      {
        id: 1,
        name: "ForwardOpaque",
        scopeId: 1,
        execOrder: 1,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 1,
        subpassIndex: 0,
        gpuTimeMs: 1.85,
        accessStart: 1,
        accessCount: 3,
        barrierStart: 1,
        barrierCount: 1,
      },
      {
        id: 2,
        name: "Skybox",
        scopeId: 1,
        execOrder: 2,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 1,
        subpassIndex: 0,
        gpuTimeMs: 0.12,
        accessStart: 4,
        accessCount: 2,
        barrierStart: 2,
        barrierCount: 0,
      },
      {
        id: 3,
        name: "Transparent",
        scopeId: 1,
        execOrder: 3,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 1,
        subpassIndex: 0,
        gpuTimeMs: 0.31,
        accessStart: 6,
        accessCount: 3,
        barrierStart: 2,
        barrierCount: 0,
      },
      {
        id: 4,
        name: "LightClusterBuild",
        scopeId: 1,
        execOrder: 4,
        kind: 1,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: null,
        subpassIndex: 0,
        gpuTimeMs: 0.19,
        accessStart: 9,
        accessCount: 2,
        barrierStart: 2,
        barrierCount: 1,
      },
      {
        id: 5,
        name: "PostBloomBright",
        scopeId: 2,
        execOrder: 5,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 2,
        subpassIndex: 0,
        gpuTimeMs: 0.24,
        accessStart: 11,
        accessCount: 2,
        barrierStart: 3,
        barrierCount: 2,
      },
      {
        id: 6,
        name: "ToneMapFinal",
        scopeId: 2,
        execOrder: 6,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 3,
        subpassIndex: 0,
        gpuTimeMs: 0.28,
        accessStart: 13,
        accessCount: 3,
        barrierStart: 5,
        barrierCount: 1,
      },
      {
        id: 7,
        name: "PreviewSphere",
        scopeId: 3,
        execOrder: 7,
        kind: 0,
        queue: 0,
        isCulled: false,
        flags: 0,
        rpGroupId: 4,
        subpassIndex: 0,
        gpuTimeMs: 0.15,
        accessStart: 16,
        accessCount: 2,
        barrierStart: 6,
        barrierCount: 1,
      },
      {
        id: 8,
        name: "UnusedDebugOverlay",
        scopeId: 1,
        execOrder: null,
        kind: 0,
        queue: 0,
        isCulled: true,
        flags: 0,
        rpGroupId: null,
        subpassIndex: 0,
        gpuTimeMs: null,
        accessStart: 18,
        accessCount: 1,
        barrierStart: 7,
        barrierCount: 0,
      },
    ],
    resources: [
      {
        id: 0,
        name: "ShadowAtlas",
        format: "Depth32Float",
        mipLevels: 1,
        kind: 0,
        backing: 1,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 2048,
        height: 2048,
        depthOrLayers: 1,
        sizeBytes: 16_777_216,
        deducedUsage: 1 | 2,
        firstUse: 0,
        lastUse: 3,
        poolSlotId: null,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 1,
        name: "SceneColor",
        format: "Rgba16Float",
        mipLevels: 1,
        kind: 0,
        backing: 0,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 7_372_800,
        deducedUsage: 1 | 2,
        firstUse: 1,
        lastUse: 6,
        poolSlotId: 0,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 2,
        name: "SceneDepth",
        format: "Depth32Float",
        mipLevels: 1,
        kind: 0,
        backing: 0,
        isCulled: false,
        memorylessEligible: true,
        isMemoryless: true,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 3_686_400,
        deducedUsage: 1 | 32,
        firstUse: 1,
        lastUse: 3,
        poolSlotId: 1,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 3,
        name: "BloomHalf",
        format: "Rgba16Float",
        mipLevels: 1,
        kind: 0,
        backing: 0,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 640,
        height: 360,
        depthOrLayers: 1,
        sizeBytes: 1_843_200,
        deducedUsage: 1 | 2,
        firstUse: 5,
        lastUse: 6,
        poolSlotId: 2,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 4,
        name: "SwapchainOutput",
        format: "Bgra8",
        mipLevels: 1,
        kind: 0,
        backing: 1,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 3_686_400,
        deducedUsage: 1,
        firstUse: 6,
        lastUse: 6,
        poolSlotId: null,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 5,
        name: "PreviewColor",
        format: "Rgba16Float",
        mipLevels: 1,
        kind: 0,
        backing: 2,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 7_372_800,
        deducedUsage: 1 | 2,
        firstUse: 7,
        lastUse: 7,
        poolSlotId: 0,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 6,
        name: "PreviewDepth",
        format: "Depth32Float",
        mipLevels: 1,
        kind: 0,
        backing: 0,
        isCulled: false,
        memorylessEligible: true,
        isMemoryless: true,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 3_686_400,
        deducedUsage: 1 | 32,
        firstUse: 7,
        lastUse: 7,
        poolSlotId: 1,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 7,
        name: "UnusedDebugRT",
        format: "Rgba8",
        mipLevels: 1,
        kind: 0,
        backing: 0,
        isCulled: true,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 1280,
        height: 720,
        depthOrLayers: 1,
        sizeBytes: 3_686_400,
        deducedUsage: 1,
        firstUse: null,
        lastUse: null,
        poolSlotId: null,
        pingPongSource: null,
        poolOffset: 0,
      },
      {
        id: 8,
        name: "LightClusterGrid",
        format: "Buffer",
        mipLevels: 1,
        kind: 1,
        backing: 0,
        isCulled: false,
        memorylessEligible: false,
        isMemoryless: false,
        samples: 1,
        width: 262_144,
        height: 1,
        depthOrLayers: 1,
        sizeBytes: 262_144,
        deducedUsage: 8,
        firstUse: 4,
        lastUse: 6,
        poolSlotId: 3,
        pingPongSource: null,
        poolOffset: 0,
      },
    ],
    accesses: [
      // 0: ShadowMap
      { passId: 0, resourceId: 0, stateFlags: S_DEPTH_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 1..3: ForwardOpaque
      { passId: 1, resourceId: 0, stateFlags: S_SRV_PS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 1, resourceId: 1, stateFlags: S_COLOR_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 1, resourceId: 2, stateFlags: S_DEPTH_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 2, loadOptDontCare: false, storeOptDiscard: true, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 4..5: Skybox
      { passId: 2, resourceId: 1, stateFlags: S_COLOR_W, mode: 2, isAttachment: true, loadOp: 1, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 2, resourceId: 2, stateFlags: S_DEPTH_RO, mode: 0, isAttachment: true, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 6..8: Transparent
      { passId: 3, resourceId: 0, stateFlags: S_SRV_PS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 3, resourceId: 1, stateFlags: S_COLOR_W, mode: 2, isAttachment: true, loadOp: 1, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 3, resourceId: 2, stateFlags: S_DEPTH_RO, mode: 0, isAttachment: true, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 9..10: LightClusterBuild
      { passId: 4, resourceId: 1, stateFlags: S_SRV_CS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 4, resourceId: 8, stateFlags: S_UAV_W_CS, mode: 1, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 11..12: PostBloomBright
      { passId: 5, resourceId: 1, stateFlags: S_SRV_PS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 5, resourceId: 3, stateFlags: S_COLOR_W, mode: 1, isAttachment: true, loadOp: 3, storeOp: 1, loadOptDontCare: true, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 13..15: ToneMapFinal
      { passId: 6, resourceId: 1, stateFlags: S_SRV_PS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 6, resourceId: 3, stateFlags: S_SRV_PS, mode: 0, isAttachment: false, loadOp: 0, storeOp: 0, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 6, resourceId: 4, stateFlags: S_COLOR_W, mode: 1, isAttachment: true, loadOp: 3, storeOp: 1, loadOptDontCare: true, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 16..17: PreviewSphere
      { passId: 7, resourceId: 5, stateFlags: S_COLOR_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      { passId: 7, resourceId: 6, stateFlags: S_DEPTH_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 2, loadOptDontCare: false, storeOptDiscard: true, aspect: 1, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
      // 18: UnusedDebugOverlay
      { passId: 8, resourceId: 7, stateFlags: S_COLOR_W, mode: 1, isAttachment: true, loadOp: 2, storeOp: 1, loadOptDontCare: false, storeOptDiscard: false, aspect: 0, baseMip: 0, mipCount: NONE_U16, baseLayer: 0 },
    ],
    barriers: [
      { passId: 0, resourceId: 0, kind: 0, aspect: 1, aliasPrevResource: null, oldState: S_SRV_PS, newState: S_DEPTH_W, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 1, resourceId: 0, kind: 0, aspect: 1, aliasPrevResource: null, oldState: S_DEPTH_W, newState: S_SRV_PS, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 4, resourceId: 1, kind: 0, aspect: 0, aliasPrevResource: null, oldState: S_COLOR_W, newState: S_SRV_CS | S_SRV_PS, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 5, resourceId: 3, kind: 0, aspect: 0, aliasPrevResource: null, oldState: 0, newState: S_COLOR_W, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 5, resourceId: 8, kind: 1, aspect: 0, aliasPrevResource: null, oldState: S_UAV_W_CS, newState: S_SRV_PS, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 6, resourceId: 3, kind: 0, aspect: 0, aliasPrevResource: null, oldState: S_COLOR_W, newState: S_SRV_PS, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
      { passId: 7, resourceId: 5, kind: 2, aspect: 0, aliasPrevResource: 1, oldState: S_SRV_PS, newState: S_COLOR_W, baseMip: 0, mipCount: NONE_U16, baseLayer: 0, layerCount: NONE_U16 },
    ],
    edges: [
      { fromPass: 0, toPass: 1, resourceId: 0, depKind: 0 },
      { fromPass: 0, toPass: 3, resourceId: 0, depKind: 0 },
      { fromPass: 1, toPass: 2, resourceId: 1, depKind: 0 },
      { fromPass: 1, toPass: 2, resourceId: 2, depKind: 0 },
      { fromPass: 2, toPass: 3, resourceId: 1, depKind: 0 },
      { fromPass: 3, toPass: 4, resourceId: 1, depKind: 0 },
      { fromPass: 3, toPass: 5, resourceId: 1, depKind: 0 },
      { fromPass: 3, toPass: 6, resourceId: 1, depKind: 0 },
      { fromPass: 5, toPass: 6, resourceId: 3, depKind: 0 },
    ],
    poolSlots: [
      { slotId: 0, isBuffer: false, isMemoryless: false, descSummary: "1280x720 Rgba16Float 1x", capacityBytes: 7_372_800 },
      { slotId: 1, isBuffer: false, isMemoryless: true, descSummary: "1280x720 Depth32Float 1x [TRANSIENT]", capacityBytes: 3_686_400 },
      { slotId: 2, isBuffer: false, isMemoryless: false, descSummary: "640x360 Rgba16Float 1x", capacityBytes: 1_843_200 },
      { slotId: 3, isBuffer: true, isMemoryless: false, descSummary: "BufferSlab 1024 KiB [STORAGE]", capacityBytes: 1_048_576 },
    ],
  };

  return encodeRenderGraphBinary(snap);
}
