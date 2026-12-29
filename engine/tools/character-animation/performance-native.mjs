// Use an unpacked Windows --profiler export from crowd.mjs. No other player is contacted.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createConnection } from "node:net";
import { join, resolve } from "node:path";
import { decodeChunk } from "../../editor/ui/src/panels/profiler/profilerBinary.ts";

const [directory, size, length = "180"] = process.argv.slice(2);
const actors = Number(size), frames = Number(length), warmup = 30;
if (!directory || !Number.isInteger(actors) || actors < 1 || actors > 100 ||
    !Number.isInteger(frames) || frames < 1 || frames > 3000) {
  throw Error("Usage: node engine/tools/character-animation/performance-native.mjs <directory> <actors> [frames]");
}

function stats(values) {
  if (!values.length) return null;
  values.sort((a, b) => a - b);
  const at = p => values[Math.ceil(p * values.length / 100) - 1];
  return { p50: at(50), p95: at(95), p99: at(99) };
}

function send(socket, type, body) {
  const bytes = Buffer.from(body ? JSON.stringify(body) : "");
  const header = Buffer.alloc(5);
  header[0] = type;
  header.writeUInt32LE(bytes.length, 1);
  socket.write(Buffer.concat([header, bytes]));
}

async function* messages(socket) {
  let pending = Buffer.alloc(0);
  for await (const data of socket) {
    pending = Buffer.concat([pending, data]);
    while (pending.length >= 5) {
      const end = pending.readUInt32LE(1) + 5;
      if (end > 32 * 1024 * 1024) throw Error("Oversized profiler message");
      if (pending.length < end) break;
      yield [pending[0], pending.subarray(5, end)];
      pending = pending.subarray(end);
    }
  }
  throw Error("Profiler closed before the end of capture");
}

async function capture(socket) {
  const strings = new Map(), tracks = new Map(), cpu = new Map(), gpu = new Map();
  const counters = new Map();
  let platform;
  send(socket, 1, { protocolVersion: 1, client: "Falx skinning benchmark" });
  for await (const [type, data] of messages(socket)) {
    if (type === 10) throw Error(data.toString());
    if (type === 2) {
      const hello = JSON.parse(data);
      if (!hello.gpuTimestamps) throw Error("GPU timestamp queries are unavailable");
      platform = hello.platform;
      send(socket, 6, {});
    }
    if (type !== 9) continue;
    const { kind, data: batch } = decodeChunk(data).chunk.payload;
    const meta = kind === "sessionHeader" ? batch.metadata : kind === "metadataDelta" ? batch : null;
    if (meta) {
      for (const s of meta.strings) strings.set(s.id, s.text);
      for (const t of meta.tracks) tracks.set(t.id, t);
    }
    if (kind !== "eventBatch") continue;
    if (batch.droppedBatches || batch.droppedEvents) throw Error("Profiler reported dropped data");
    for (const record of batch.counters) {
      const track = tracks.get(record.trackId);
      if (!track || strings.get(track.groupStr) !== "Skinning") continue;
      const name = strings.get(track.nameStr);
      if (!counters.has(name)) counters.set(name, []);
      counters.get(name).push(record.value);
    }
    for (const frame of batch.frames) {
      if (!(frame.flags & 1)) {
        cpu.set(frame.frameId, frame);
        continue;
      }
      const passes = batch.gpuScopes.filter(s => s.frameId === frame.frameId &&
        /^Skinning_\d+$/.test(strings.get(s.nameStr)));
      if (passes.some(s => s.flags & 8)) throw Error("A skinning pass has no timestamps");
      gpu.set(frame.frameId, {
        count: passes.length,
        ms: passes.reduce((sum, s) => sum + s.endNs - s.startNs, 0) / 1e6,
        gpuSpan: (frame.gpuEndNs - frame.gpuStartNs) / 1e6,
      });
    }
    if (gpu.size < warmup + frames || cpu.size < warmup + frames) continue;
    const ids = [...cpu.keys()].filter(id => gpu.has(id)).sort((a, b) => a - b);
    if (ids.length < warmup + frames) continue;
    const sample = ids.slice(warmup, warmup + frames);
    const counts = stats(sample.map(id => gpu.get(id).count));
    if (sample.some(id => gpu.get(id).count !== actors)) {
      throw Error("Incomplete capture. Expected " + actors + " skinning passes per frame, got " + JSON.stringify(counts));
    }
    send(socket, 7);
    return {
      platform, actors, warmup, frames, skinningPasses: counts,
      gpuSkinningPassSumMs: stats(sample.map(id => gpu.get(id).ms)),
      gpuPassSpanMs: stats(sample.map(id => gpu.get(id).gpuSpan)),
      renderThreadMs: stats(sample.map(id => cpu.get(id).cpuNs / 1e6)),
      renderStartIntervalMs: stats(sample.map((id, i) =>
        (cpu.get(id).startNs - cpu.get(ids[warmup + i - 1]).startNs) / 1e6)),
      skinningCounters: Object.fromEntries([...counters].map(([k, v]) => [k, stats(v.slice(warmup, warmup + frames))])),
    };
  }
}

const dir = resolve(directory);
const player = spawn(join(dir, "FalxGame.exe"), ["--package", dir, "--profiler-bind", "127.0.0.1:0"],
  { cwd: dir, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
let text = "", socket;
const deadline = setTimeout(() => {
  socket?.destroy(Error("Capture timed out"));
  player.kill();
}, 90000);
try {
  const port = await new Promise((res, reject) => {
    player.once("error", reject);
    player.once("exit", () => reject(Error("Player stopped before warmup. " + text.slice(-650))));
    const log = data => {
      text = (text + data).slice(-16384);
      const match = text.match(/Native profiler listening on 127\.0\.0\.1:(\d+)/);
      if (match && text.includes("PBR required PSOs warmed: true")) res(Number(match[1]));
    };
    player.stdout.on("data", log);
    player.stderr.on("data", log);
  });
  socket = createConnection({ host: "127.0.0.1", port });
  socket.setTimeout(10000, () => socket.destroy(Error("No profiler messages")));
  const record = await capture(socket);
  const resolution = text.match(/presented (\d+)x(\d+)/)?.slice(1).map(Number);
  console.log(JSON.stringify({ ...record, resolution }, null, 2));
} finally {
  clearTimeout(deadline);
  socket?.destroy();
  if (player.exitCode === null && !player.signalCode) {
    const exit = once(player, "exit");
    player.kill();
    await exit;
  }
}
