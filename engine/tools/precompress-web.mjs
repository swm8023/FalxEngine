// One build-time pass for the development backend, static editor and Web ZIPs.
// Never change the raw files: Wasm consumers, HTTP ranges and external hosts need them.
import { createHash, randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { mkdir, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip } from "node:zlib";

const brotli = promisify(brotliCompress);
const deflate = promisify(gzip);
const variants = [
  ["br", bytes => brotli(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 9 } })],
  ["gz", bytes => deflate(bytes, { level: 6 })],
];
const digest = bytes => createHash("sha256").update(bytes).digest();

async function publish(path, bytes) {
  const tmp = path + "." + randomUUID() + ".tmp";
  try {
    await writeFile(tmp, bytes, { flag: "wx" });
    await rename(tmp, path);
  } finally {
    await rm(tmp, { force: true });
  }
}

// One bounded cache entry per logical file and encoding. The two SHA-256
// digests cover the input and the encoded bytes, even after an interrupted build.
async function encoded(cacheFile, inputHash, bytes, compress) {
  const entry = await readFile(cacheFile).catch(err => {
    if (err.code !== "ENOENT") throw err;
  });
  if (entry && entry.length > 64 && entry.subarray(0, 32).equals(inputHash)
      && entry.subarray(32, 64).equals(digest(entry.subarray(64)))) {
    return { data: entry.subarray(64), hit: true };
  }
  const data = await compress(bytes);
  await publish(cacheFile, Buffer.concat([inputHash, digest(data), data]));
  return { data, hit: false };
}

export async function precompressWeb(output, cache) {
  await mkdir(cache, { recursive: true });
  let files = 0, hits = 0;
  async function visit(directory, group = "") {
    for (const entry of await readdir(directory, { withFileTypes: true })) {
      const path = join(directory, entry.name);
      if (entry.isDirectory() && (group || ["ui-assets", "snippets"].includes(entry.name))) {
        await visit(path, group || entry.name);
      }
      if (!entry.isFile() || !/\.(wasm|js|css|fshader)$/.test(entry.name)) continue;
      const bytes = await readFile(path);
      const hash = digest(bytes);
      // Vite appends an eight-character content hash. Avoid accumulating old bundles.
      const key = group === "ui-assets" ? "ui-" + entry.name.replace(/-[\w-]{8}\./, ".") : entry.name;
      await Promise.all(variants.map(async ([ext, compress]) => {
        const result = await encoded(join(cache, key + "." + ext), hash, bytes, compress);
        if (result.hit) hits++;
        // Also refresh the sidecar timestamp when the builder rewrites identical input.
        await publish(path + "." + ext, result.data);
      }));
      files++;
    }
  }
  await visit(output);
  return { files, hits };
}

// Immutable shader objects already have a content-addressed path. Reuse the same
// encoders and atomic publication as static builds without walking old objects.
export async function precompressShaders(paths) {
  for (const path of paths) {
    const bytes = await readFile(path);
    await Promise.all(variants.map(async ([ext, compress]) => {
      await publish(path + "." + ext, await compress(bytes));
    }));
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === "--shader-objects") {
    await precompressShaders(JSON.parse(readFileSync(0, "utf8")));
  } else {
    if (!process.argv[2]) throw new Error("missing Web output directory");
    const { files, hits } = await precompressWeb(process.argv[2], resolve("build/web-compression/v1"));
    console.log(`Web precompression: ${files} files, Brotli + gzip, ${hits}/${files * 2} cached`);
  }
}
