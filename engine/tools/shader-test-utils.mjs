import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

export const VIEW_BYTES = 3472;

// Standalone WebGPU tests provide the dependency list in declaration order.
export async function loadWgslIncludes(...names) {
  const sources = await Promise.all(names.map(name =>
    readFile(new URL("../assets/shaders/include/" + name + ".wesl", import.meta.url), "utf8")));
  return sources.join("\n").replace(/\bpublic\s+/g, "").replace(/^import [^;]*;/gm, "");
}

export async function loadFlxShd02(filePath) {
  const buf = await readFile(filePath);
  assert.equal(buf.subarray(0, 8).toString("ascii"), "FLXSHD02", "expected FLXSHD02 binary shader library");
  let o = 8;
  const version = buf.readUInt32LE(o); o += 4;
  assert.equal(version, 6, "expected FLXSHD02 version 6");
  const blobCount = buf.readUInt32LE(o); o += 4;
  const blobs = [];
  for (let i = 0; i < blobCount; ++i) {
    o += 32; // blake3 hash
    const kind = buf.readUInt8(o); o += 1;
    const len = buf.readUInt32LE(o); o += 4;
    if (kind === 0) {
      blobs.push({ kind: "wgsl", text: buf.subarray(o, o + len).toString("utf8") });
      o += len;
    } else if (kind === 1) {
      blobs.push({ kind: "dxil", bytes: buf.subarray(o, o + len) });
      o += len;
    } else if (kind === 2) {
      blobs.push({ kind: "spirv", bytes: buf.subarray(o, o + len * 4) });
      o += len * 4;
    } else {
      throw new Error(`unknown FLXSHD02 blob kind ${kind}`);
    }
  }
  const metaLen = buf.readUInt32LE(o); o += 4;
  const shaders = JSON.parse(buf.subarray(o, o + metaLen).toString("utf8"));
  const variants = shaders.flatMap(s => s.variants.map(v => ({ ...v, shaderName: s.name, shaderPath: s.path })));
  const wgslOf = (variant, kind) => {
    const st = variant.stages.find(s => s.kind === kind);
    if (!st) return null;
    const blob = blobs[st.blob_index];
    assert.equal(blob?.kind, "wgsl", `expected WGSL blob for ${variant.role}/${kind}`);
    return blob.text;
  };
  return { blobs, shaders, variants, wgslOf };
}
