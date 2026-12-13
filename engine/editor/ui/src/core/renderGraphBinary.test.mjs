import test from "node:test";
import assert from "node:assert/strict";
import {
  SNAPSHOT_HEADER_BYTES,
  SNAPSHOT_MAGIC,
  SNAPSHOT_VERSION,
  createMockRenderGraphBinary,
  decodeRenderGraphBinary,
  encodeRenderGraphBinary,
  formatBytes,
  formatLoadOp,
  formatStateFlags,
  formatStoreOp,
  formatUsageFlags,
} from "./renderGraphBinary.ts";

test("FLXRG001 binary round-trips mock snapshot with exact header & table fidelity", () => {
  const bytes = createMockRenderGraphBinary(42);
  assert.ok(bytes.byteLength >= SNAPSHOT_HEADER_BYTES);

  // Verify exact 56-byte little-endian header fields independently
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const magic = new TextDecoder().decode(bytes.subarray(0, 8));
  assert.equal(magic, SNAPSHOT_MAGIC);
  assert.equal(dv.getUint16(8, true), SNAPSHOT_VERSION);
  // flags: transientAttachments=1 (bit1), others 0
  assert.equal(dv.getUint16(10, true), 0b0010);
  assert.equal(Number(dv.getBigUint64(12, true)), 42);

  const decoded = decodeRenderGraphBinary(bytes);
  assert.equal(decoded.frameIndex, 42);
  assert.equal(decoded.transientAttachments, true);
  assert.equal(decoded.nativeSubpasses, false);
  assert.equal(decoded.framebufferFetch, false);
  assert.equal(decoded.immediateMode, false);
  assert.equal(decoded.scopes.length, 4);
  assert.equal(decoded.passes.length, 9);
  assert.equal(decoded.rpGroups.length, 5);
  assert.equal(decoded.subpasses.length, 5);
  assert.equal(decoded.resources.length, 9);
  assert.equal(decoded.accesses.length, 19);
  assert.equal(decoded.barriers.length, 7);
  assert.equal(decoded.edges.length, 9);
  assert.equal(decoded.poolSlots.length, 4);

  // Verify culled pass null sentinels (0xFFFF & NaN -> null)
  const culled = decoded.passes.find((p) => p.name === "UnusedDebugOverlay");
  assert.ok(culled);
  assert.equal(culled.isCulled, true);
  assert.equal(culled.execOrder, null);
  assert.equal(culled.rpGroupId, null);
  assert.equal(culled.gpuTimeMs, null);

  // Verify Memoryless & pool aliasing metadata
  const depth = decoded.resources.find((r) => r.name === "SceneDepth");
  assert.ok(depth);
  assert.equal(depth.isMemoryless, true);
  assert.equal(depth.memorylessEligible, true);

  const scene = decoded.resources.find((r) => r.name === "SceneColor");
  const preview = decoded.resources.find((r) => r.name === "PreviewColor");
  assert.ok(scene && preview);
  assert.equal(scene.poolSlotId, preview.poolSlotId);

  // Re-encode must match byte-for-byte
  const reencoded = encodeRenderGraphBinary(decoded);
  assert.deepEqual(reencoded, bytes);
});

test("FLXRG001 decoder rejects invalid magic, bad version, and truncated buffers", () => {
  const valid = createMockRenderGraphBinary(1);

  const badMagic = valid.slice();
  badMagic[0] = 0x58;
  assert.throws(() => decodeRenderGraphBinary(badMagic), /magic/i);

  const badVer = valid.slice();
  new DataView(badVer.buffer).setUint16(8, 99, true);
  assert.throws(() => decodeRenderGraphBinary(badVer), /version/i);

  assert.throws(
    () => decodeRenderGraphBinary(valid.subarray(0, SNAPSHOT_HEADER_BYTES - 1)),
    /truncated/i
  );
  assert.throws(
    () => decodeRenderGraphBinary(valid.subarray(0, valid.byteLength - 4)),
    /truncated/i
  );

  const trailing = new Uint8Array(valid.byteLength + 2);
  trailing.set(valid);
  assert.throws(() => decodeRenderGraphBinary(trailing), /trailing/i);
});

test("formatting helpers decode bitflags and byte quantities cleanly", () => {
  assert.equal(formatStateFlags(0), "UNDEFINED");
  assert.equal(formatStateFlags((1 << 5) | (1 << 8)), "SRV_PS | DEPTH_RO");
  assert.equal(formatUsageFlags(1 | 32, false), "RENDER_ATTACHMENT | TRANSIENT");
  assert.equal(formatUsageFlags(8 | 128, true), "STORAGE | INDIRECT");
  assert.equal(formatLoadOp(3), "DontCare");
  assert.equal(formatStoreOp(2), "Discard");
  assert.equal(formatBytes(7_372_800), "7.03 MiB");
});
