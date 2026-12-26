import assert from "node:assert/strict";
import { readFile, mkdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { brotliDecompressSync, gunzipSync } from "node:zlib";

// Slow release builds can require extra time on shared workstations. Keep UI and GPU deadlines fixed.
export const buildExtraMs = Number(process.env.FALX_TEST_BUILD_EXTRA_MS || 0);

const webServerBinary = process.platform === "win32" ? "FalxWebServer.exe" : "falx-web-server";
const requiredFiles = {
  web: [
    "index.html",
    "runtime.js",
    "runtime_bg.wasm",
    "zstd-decoder.js",
    "zstd-decoder_bg.wasm",
    "zstd-worker.js",
    "zstd-pool.js",
    "engine.js",
    "gameplay.js",
    "file-system.js",
    "download.js",
    "cloud-cache.js",
    "texture-check.wgsl",
    "compute-check.wgsl",
    "boot.json",
    "shaders.fshader",
    "paks.json",
    webServerBinary,
  ],
  dx12: ["FalxGame.exe", "boot.json", "paks.json"],
  vulkan: ["FalxGame.exe", "boot.json", "paks.json"],
};
const crcTable = Array.from({ length: 256 }, (_, value) => {
  for (let bit = 0; bit < 8; bit++) value = (value & 1) ? (value >>> 1) ^ 0xedb88320 : value >>> 1;
  return value >>> 0;
});
export function crc32(bytes) {
  let value = 0xffffffff;
  for (const byte of bytes) value = (value >>> 8) ^ crcTable[(value ^ byte) & 255];
  return (value ^ 0xffffffff) >>> 0;
}
export function validateWebCompression(entries) {
  for (const [name, bytes] of entries) {
    if (!/\.(wasm|js|css|fshader)$/.test(name)) continue;
    for (const [suffix, decode] of [["br", brotliDecompressSync], ["gz", gunzipSync]]) {
      const key = name + "." + suffix;
      assert.ok(entries.has(key), "missing compressed file: " + key);
      assert.ok(decode(entries.get(key)).equals(bytes), "incorrect compressed file: " + key);
    }
  }
}

export function validateExport(bytes, target, cloud = false) {
  const expected = new Set(requiredFiles[target]);
  if (cloud) {
    expected.delete("paks.json");
    expected.delete("shaders.fshader");
  }
  assert.ok(expected.size, "unknown export target");
  if (target === "web") {
    for (const name of [...expected]) {
      if (/\.(wasm|js|css|fshader)$/.test(name)) {
        expected.add(name + ".br");
        expected.add(name + ".gz");
      }
    }
  }
  expected.add("THIRD-PARTY-NOTICES.txt");
  assert.ok(bytes.length >= 22, "ZIP footer missing");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const end = bytes.length - 22;
  assert.equal(view.getUint32(end, true), 0x06054b50, "ZIP footer signature");
  assert.equal(view.getUint16(end + 4, true), 0, "ZIP disk");
  assert.equal(view.getUint16(end + 6, true), 0, "ZIP directory disk");
  assert.equal(view.getUint16(end + 20, true), 0, "ZIP comment");
  const count = view.getUint16(end + 10, true);
  assert.equal(view.getUint16(end + 8, true), count);
  assert.ok(count >= expected.size + (cloud ? 0 : 1), "bundle is missing files");
  const directorySize = view.getUint32(end + 12, true);
  const directoryOffset = view.getUint32(end + 16, true);
  assert.equal(directoryOffset + directorySize, end, "ZIP directory bounds");
  let position = directoryOffset;
  const entries = new Map();
  for (let index = 0; index < count; index++) {
    assert.ok(position + 46 <= end, "ZIP central header truncated");
    assert.equal(view.getUint32(position, true), 0x02014b50, "ZIP central signature");
    assert.equal(view.getUint16(position + 8, true) & ~0x800, 0, "ZIP flags");
    assert.equal(view.getUint16(position + 10, true), 0, "ZIP stored method");
    const checksum = view.getUint32(position + 16, true);
    const size = view.getUint32(position + 24, true);
    assert.equal(view.getUint32(position + 20, true), size, "ZIP stored size");
    const nameLength = view.getUint16(position + 28, true);
    const next = position + 46 + nameLength + view.getUint16(position + 30, true) + view.getUint16(position + 32, true);
    assert.ok(next <= end, "ZIP central entry truncated");
    const name = new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(position + 46, position + 46 + nameLength));
    const snippet = target === "web" && /^snippets\/(?:[\w.-]+\/)*[\w.-]+\.js(?:\.br|\.gz)?$/.test(name)
      && !name.split("/").some(part => part === "." || part === "..");
    const pak = /^[\w.-]+\.fpak$/.test(name);
    assert.ok((expected.has(name) || snippet || pak) && !entries.has(name), "unexpected or duplicate ZIP path: " + name);
    const local = view.getUint32(position + 42, true);
    assert.ok(local + 30 <= directoryOffset, "ZIP local header bounds");
    assert.equal(view.getUint32(local, true), 0x04034b50, "ZIP local signature");
    assert.equal(view.getUint16(local + 6, true) & ~0x800, 0, "ZIP local flags");
    assert.equal(view.getUint16(local + 8, true), 0, "ZIP local method");
    assert.equal(view.getUint32(local + 14, true), checksum, "ZIP local CRC");
    assert.equal(view.getUint32(local + 18, true), size, "ZIP local stored size");
    assert.equal(view.getUint32(local + 22, true), size, "ZIP local size");
    assert.equal(view.getUint16(local + 26, true), nameLength, "ZIP local name size");
    const localName = new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(local + 30, local + 30 + nameLength));
    assert.equal(localName, name, "ZIP local name");
    const dataOffset = local + 30 + nameLength + view.getUint16(local + 28, true);
    assert.ok(dataOffset + size <= directoryOffset, "ZIP entry data bounds");
    const data = bytes.subarray(dataOffset, dataOffset + size);
    assert.equal(crc32(data), checksum, "ZIP payload CRC");
    entries.set(name, data);
    position = next;
  }
  assert.equal(position, end, "ZIP central directory size");
  for (const name of expected) assert.ok(entries.has(name), "missing ZIP path: " + name);
  if (target === "web") validateWebCompression(entries);
  assert.match(new TextDecoder().decode(entries.get("THIRD-PARTY-NOTICES.txt")), /Permission is hereby granted/);
  if (cloud) {
    assert.ok(![...entries.keys()].some(name => /\.fpak$/.test(name)));
    const ticket = JSON.parse(new TextDecoder().decode(entries.get("boot.json")));
    assert.equal(ticket.target, target);
    assert.equal(ticket.key.length, 32);
    assert.ok(!("entry_scene" in ticket));
    return entries;
  }
  const boot = JSON.parse(new TextDecoder().decode(entries.get("boot.json")));
  assert.equal(boot.version, 2, "expected component-based launch manifest");
  assert.equal(boot.platform, target);
  assert.ok(!("default_game_mode" in boot || "default_ui" in boot), "bindings belong to entities");
  const pakList = JSON.parse(new TextDecoder().decode(entries.get("paks.json")));
  assert.ok(Array.isArray(pakList) && pakList.length >= 1, "paks.json must list at least one .fpak");
  const expectedTargetId = { web: 1, dx12: 2, vulkan: 4 }[target];
  for (const pakName of pakList) {
    const pack = entries.get(pakName);
    assert.ok(pack, "missing pak listed in paks.json: " + pakName);
    assert.equal(new TextDecoder().decode(pack.subarray(0, 8)), "FLXPACK1");
    const header = new DataView(pack.buffer, pack.byteOffset, pack.byteLength);
    assert.equal(header.getUint32(8, true), 3, `${pakName} must be .fpak v3`);
    assert.equal(header.getUint32(12, true), expectedTargetId, `${pakName} target mismatch`);
  }
  if (target !== "web") {
    assert.equal(new TextDecoder().decode(entries.get("FalxGame.exe").subarray(0, 2)), "MZ");
  } else if (process.platform === "win32") {
    assert.equal(new TextDecoder().decode(entries.get("FalxWebServer.exe").subarray(0, 2)), "MZ");
  }
  return entries;
}
export async function extractExport(archive, directory, target, cloud = false) {
  const entries = validateExport(await readFile(archive), target, cloud);
  for (const [name, bytes] of entries) {
    const path = join(directory, name);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, bytes);
  }
  return entries;
}
