import { download, DownloadError } from "../../../../launchers/web/host/download.js";
import type { RuntimeHandle } from "./projectStorage";

interface ShaderObject {
  uid: string;
  name: string;
  hash: string;
  url: string;
  variants: number;
}
interface Manifest {
  compiled: number;
  elapsed_ms: number;
  shaders: ShaderObject[];
}

function hex(bytes: ArrayBuffer) {
  return Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");
}

// Transfer a full ordered inventory and only the changed binaries. Wasm copies
// unchanged entries from its current library and atomically replaces the set.
function pack(shaders: ShaderObject[], parts: Map<string, Uint8Array>) {
  const size = shaders.reduce((n, item) => n + 20 + (parts.get(item.hash)?.length ?? 0), 4);
  const bytes = new Uint8Array(size);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, shaders.length, true);
  let at = 4;
  for (const item of shaders) {
    const uid = item.uid.replaceAll("-", "");
    for (let i = 0; i < 32; i += 2) bytes[at++] = parseInt(uid.slice(i, i + 2), 16);
    const part = parts.get(item.hash);
    view.setUint32(at, part?.length ?? 0, true);
    at += 4;
    if (part) {
      bytes.set(part, at);
      at += part.length;
    }
  }
  return bytes;
}

type Report = (message: string, retry?: boolean) => void;

export async function loadProjectShaders(
  engine: RuntimeHandle, signal: AbortSignal, report: Report,
  // Only uncommitted parts of the current load survive a manual retry.
  pending: Map<string, Uint8Array>,
  uid?: string,
  include: string[] = [],
  variantsJson?: string,
) {
  const retry = (name: string) => (count: number, error: Error) =>
    report(`${name} 下载重试 ${count}/3 · ${error.message}`, true);
  report("正在检查工程 Shader…");
  const query = new URLSearchParams(uid ? { uid } : { base: "1" });
  if (!uid && include.length) query.set("include", include.join(","));
  if (uid && variantsJson) query.set("variants", variantsJson);
  const path = "/api/shaders/manifest?" + query;
  const { shaders, compiled, elapsed_ms } = await download<Manifest>(path,
    r => r.json(), { signal, onRetry: retry("Shader 清单") });
  signal.throwIfAborted();
  if (!Array.isArray(shaders) || !shaders.length || shaders.some(s =>
    !/^[a-f0-9]{64}$/.test(s.hash) || s.url !== `/.falx/cache/shaders/web/${s.hash}.fshader` ||
    !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(s.uid)
  )) throw new Error("工程 Shader 清单无效");
  if (uid && (shaders.length !== 1 || shaders[0].uid !== uid)) throw new Error("Shader 标识不匹配");

  engine.call("editor_get_shader_hashes");
  const current: Record<string, string> = JSON.parse(engine.decoder.decode(engine.output()));
  const changes = shaders.filter(s => current[s.uid] !== s.hash);
  const wanted = new Set(changes.map(s => s.hash));
  for (const hash of pending.keys()) if (!wanted.has(hash)) pending.delete(hash);
  const queue = changes.filter(s => !pending.has(s.hash));
  let next = 0;
  const failures: string[] = [];
  const progress = () => report(`正在加载 Shader ${pending.size} / ${changes.length}…`);
  async function worker() {
    while (next < queue.length) {
      const item = queue[next++];
      try {
        const part = await download(item.url, async response => {
          const bytes = await response.arrayBuffer();
          if (hex(await crypto.subtle.digest("SHA-256", bytes)) !== item.hash) {
            throw new DownloadError("Shader 文件完整性校验未通过");
          }
          return new Uint8Array(bytes);
        }, { signal, onRetry: retry(item.name) });
        signal.throwIfAborted();
        pending.set(item.hash, part);
        progress();
      } catch (err) {
        signal.throwIfAborted();
        failures.push(`${item.name} · ${(err as Error).message}`);
      }
    }
  }
  if (changes.length) progress();
  await Promise.all(Array.from({ length: Math.min(4, queue.length) }, worker));
  signal.throwIfAborted();
  if (failures.length) throw new Error(`${failures.length} 个 Shader 下载失败 · ${failures[0]}`);
  if (uid && changes.length) {
    engine.input(pending.get(changes[0].hash)!);
    engine.call("editor_patch_shaders");
  } else if (!uid && (changes.length || Object.keys(current).length !== shaders.length)) {
    report("正在装入工程 Shader…");
    engine.input(pack(shaders, pending));
    engine.call("editor_load_shader_set");
  }
  pending.clear();
  return { compiled, installed: shaders.map(s => s.uid), downloaded: queue.length, total: shaders.length, compileMs: elapsed_ms, variants: shaders[0].variants };
}
