import type { RuntimeHandle } from "./projectStorage";
import { useConsoleStore } from "./consoleStore";
import { confirmDialog } from "./dialogStore";
import { toast } from "./toastStore";
import { useEditorStore } from "./editorStore";
import { hasDrafts, useGraphDocuments } from "./animationDocuments";

type WebView = EventTarget & { postMessage(message: unknown): void };
const host = (window as Window & { chrome?: { webview?: WebView } }).chrome?.webview;
export const isNative = !!host;
interface Hello {
  token: string;
  target: "dx12" | "vulkan";
  adapter: string;
  project: string;
  protocol: number;
  nativeStream: boolean;
  renderdoc: boolean;
  installed: boolean;
  preference: boolean;
}
let connection: Hello | undefined;
export function nativeStatus() { return connection; }
let capturing = false;
let stopRecording: (() => Promise<boolean>) | undefined;
export function registerRecorder(stop: () => Promise<boolean>) {
  stopRecording = stop;
  return () => { if (stopRecording === stop) stopRecording = undefined; };
}
export async function renderDocCommand(op: "capture" | "recent" | "folder") {
  if (!connection || capturing) return;
  capturing = true;
  try {
    const response = await fetch("/__falx/" + connection.token, { method: "POST", body: packet(op, []) });
    if (!response.ok) throw new Error(await response.text());
    return unpack(new Uint8Array(await response.arrayBuffer())).value;
  } finally { capturing = false; }
}

export function sendHost(op: string, data: Record<string, unknown> = {}) {
  host?.postMessage({ ...data, op, token: connection?.token });
}
export function onHost(fn: (msg: MessageEvent["data"]) => void) {
  const handler = (event: Event) => fn((event as MessageEvent).data);
  host?.addEventListener("message", handler);
  return () => host?.removeEventListener("message", handler);
}

async function connect() {
  return new Promise<Hello>((resolve, reject) => {
    const timer = window.setTimeout(() => { off(); reject(new Error("原生宿主没有响应")); }, 8000);
    const off = onHost((msg) => {
      if (msg.op !== "hello") return;
      clearTimeout(timer);
      off();
      if (msg.protocol !== 1 || !msg.token) return reject(new Error("编辑器版本不兼容"));
      if (!msg.nativeStream) return reject(new Error("请更新 FalxEditor.exe 以启用原生资源流式加载"));
      connection = msg;
      resolve(msg);
    });
    sendHost("hello");
  });
}

const decoder = new TextDecoder();
const encoder = new TextEncoder();
function packet(name: string, args: unknown[], data?: Uint8Array) {
  const header = encoder.encode(JSON.stringify([name, args]) + "\n");
  if (!data?.length) return header;
  const out = new Uint8Array(header.length + data.length);
  out.set(header);
  out.set(data, header.length);
  return out;
}

function unpack(data: Uint8Array) {
  const index = data.indexOf(10);
  if (index < 0) throw new Error("原生响应不完整");
  const value = JSON.parse(decoder.decode(data.subarray(0, index)));
  return { value, bytes: data.subarray(index + 1) };
}

export async function createNativeEngine(canvas: HTMLCanvasElement): Promise<RuntimeHandle> {
  const hello = await connect();
  const url = "/__falx/" + hello.token;
  async function request(name: string, args: unknown[] = [], input?: Uint8Array, signal?: AbortSignal) {
    const response = await fetch(url, { method: "POST", body: packet(name, args, input), signal });
    if (!response.ok) throw new Error(await response.text());
    return unpack(new Uint8Array(await response.arrayBuffer()));
  }
  let output: Uint8Array = new Uint8Array();
  let input: Uint8Array | undefined;
  // Collect the overlay queries for the next frame. In the steady state,
  // geometry for the selection, guides and the HUD arrives with one frame reply.
  const requested = new Set<number>();
  const geometry = new Map<number, Float32Array>();
  let geometryAspect = 0;
  let hud: Uint8Array = new Uint8Array();
  let hudRead = 0;
  let snapshot: ReturnType<RuntimeHandle["state"]> | undefined;
  let pendingInputs: unknown[] = [];
  let inputFlushScheduled = false;
  let inputChain: Promise<void> = Promise.resolve();
  function flushInputs() {
    inputFlushScheduled = false;
    if (!pendingInputs.length || disposed) return;
    const batch = pendingInputs;
    pendingInputs = [];
    const payload = encoder.encode(JSON.stringify(batch));
    inputChain = inputChain.then(() =>
      request("editor_push_input", [], payload).then(() => {}, () => {})
    );
  }
  function pushInputAsync(events: unknown) {
    if (disposed) return;
    if (Array.isArray(events)) {
      for (const ev of events) pendingInputs.push(ev);
    } else if (events !== undefined && events !== null) {
      pendingInputs.push(events);
    }
    if (!inputFlushScheduled && pendingInputs.length) {
      inputFlushScheduled = true;
      queueMicrotask(flushInputs);
    }
  }
  // Compatibility for immediate edit results used by the existing synchronous
  // inspector. The host defers the request and runs it on the session thread.
  function invoke(name: string, ...args: unknown[]) {
    if (name === "editor_push_input") {
      if (input) {
        try {
          pushInputAsync(JSON.parse(decoder.decode(input)));
        } catch {}
        input = undefined;
      }
      return 0;
    }
    if (name === "editor_geometry") {
      const id = Number(args[0]);
      requested.add(id);
      if (geometryAspect === args[1] && geometry.has(id)) return geometry.get(id)!;
    }
    if (name === "engine_profiler_hud" && hud.byteLength) { output = hud; return 0; }
    if (name === "editor_cache_texture_variant") input = args.pop() as Uint8Array;
    const data = packet(name, args, input);
    input = undefined;
    const xhr = new XMLHttpRequest();
    xhr.open("POST", url, false);
    xhr.overrideMimeType("text/plain; charset=x-user-defined");
    xhr.send(data);
    const bytes = Uint8Array.from(xhr.responseText, (ch) => ch.charCodeAt(0) & 255);
    if (xhr.status !== 200) throw new Error(decoder.decode(bytes) || "本机编辑会话已断开");
    const result = unpack(bytes);
    output = result.bytes;
    if (name === "editor_geometry" || name === "editor_outline") return new Float32Array(result.value);
    if (name === "editor_texture_mip") return result.value ? new Uint8Array(result.value) : undefined;
    if (!/^(engine_|editor_(pick|post_warning|ortho_height|rg_|read_file|state|pending_scene_deps|play_state|push_input|get_shader_schemas|inspect_material|get_debug_view_mode|animation_graph))/.test(name)) snapshot = undefined;
    return result.value;
  }
  const state = () => {
    if (!snapshot) {
      invoke("editor_state");
      snapshot = JSON.parse(decoder.decode(output));
    }
    return snapshot!;
  };
  const exports = new Proxy<Record<string, (...args: unknown[]) => unknown>>({}, {
    get: (_, name: string) => (...args: unknown[]) => invoke(name, ...args),
  });
  const log = (message: string) => useConsoleStore.getState().push(message, "error");
  let disposed = false;
  let lastBounds = "";
  let raf = 0;
  let rendering = false;
  const assetStream: RuntimeHandle["assetStream"] = {
    preview: async (uid, platform, retain) => {
      await request("preview", [uid, platform, retain]);
      snapshot = undefined;
    },
  };
  let lastProgress = "";
  function frame() {
    if (disposed) return;
    const rect = canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio;
    const visible = canvas.checkVisibility({ visibilityProperty: true }) && !document.hidden;
    const bounds = (visible ? [rect.left, rect.top, rect.width, rect.height] : [0, 0, 0, 0])
      .map((x) => Math.round(x * dpr));
    if (lastBounds !== bounds.join()) {
      lastBounds = bounds.join();
      canvas.width = bounds[2];
      canvas.height = bounds[3];
      sendHost("viewport", { bounds });
      void request("engine_set_dpi_scale", [dpr]).catch(() => {});
    }
    if (!rendering && bounds[2] && bounds[3]) {
      rendering = true;
      flushInputs();
      const aspect = canvas.clientWidth / Math.max(1, canvas.clientHeight);
      const ids = Array.from(requested).slice(0, 256);
      requested.clear();
      const sample = performance.now() - hudRead >= 125;
      void request("frame", [bounds[2], bounds[3], aspect, ids, sample]).then(({ value, bytes }) => {
        if (disposed) return;
        canvas.dataset.frames = String(value.frames);
        const warmed = String(value.psoWarm);
        if (canvas.dataset.psoWarm !== warmed) canvas.dataset.psoWarm = warmed;
        const progress = value.progress;
        const key = [progress.loaded, progress.failed, progress.loading, progress.queued,
          progress.shader_base_ready, ...(progress.shader_uids ?? [])].join("/");
        if (key !== lastProgress || progress.warning) {
          lastProgress = key;
          snapshot = undefined;
          assetStream.report?.(progress);
        }
        geometry.clear();
        geometryAspect = aspect;
        for (const [id, coords] of value.geometry) geometry.set(id, new Float32Array(coords));
        if (sample) { hud = bytes; hudRead = performance.now(); }
      }).catch((err) => {
        if (disposed) return;
        const message = "原生渲染失败 · " + err.message;
        log(message);
        useEditorStore.getState().markReady(false, message);
        disposed = true;
      }).finally(() => { rendering = false; });
    }
    raf = requestAnimationFrame(frame);
  }
  const remove = onHost(async (msg) => {
    if (msg.op === "restartError") log(msg.error);
    if (msg.op === "closing" && await prepareToLeave("退出")) sendHost("close");
  });
  canvas.dataset.backend = hello.adapter;
  document.body.classList.add("native-editor");
  const attached = (await request("attached")).value;
  // Keep stop/start ordered across rapid tab changes without blocking the UI on a sync XHR.
  let monitorQueue = Promise.resolve();
  return {
    decoder, exports, state, platform: "pc", projectId: hello.project, attached,
    assetStream,
    pushInput: pushInputAsync,
    pick: async (x, y, aspect) => (await request("editor_pick", [x, y, aspect])).value,
    ecsMonitor: (enabled) => {
      const read = monitorQueue.then(() => request("editor_ecs_monitor", [enabled]));
      monitorQueue = read.then(() => {}, () => {});
      return read.then(({ bytes }) => bytes);
    },
    call: invoke,
    input: (data) => { input = typeof data === "string" ? encoder.encode(data) : data; },
    output: () => output,
    camera: () => {
      invoke("engine_camera");
      const [x,y,z,a,b,c] = new Float32Array(output.slice().buffer);
      return { eye: [x,y,z], lookAt: [a,b,c] };
    },
    async loadGameplay(revision, signal) { await request("gameplay", [revision], undefined, signal); },
    async loadEditorShaders() {
      await request("library");
    },
    async patchEditorShader(uid: string, variantsJson?: string) {
      await request("patch_shader", variantsJson ? [uid, variantsJson] : [uid]);
    },
    begin: () => { sendHost("ready"); frame(); },
    dispose: () => {
      disposed = true;
      cancelAnimationFrame(raf);
      remove();
      sendHost("viewport", { bounds: [0, 0, 0, 0] });
    },
  };
}

export async function prepareToLeave(action: string) {
  if (capturing) {
    useConsoleStore.getState().push("抓帧中，请稍后再试", "warn");
    toast.warn("抓帧中，请稍后再试");
    return false;
  }
  const finish = stopRecording;
  if (finish) {
    const ok = await confirmDialog({
      title: "停止 Profiler 录制",
      message: "正在录制 Profiler。停止采集并写入录制尾块后" + action + "？",
      confirmLabel: "停止并" + action,
      cancelLabel: "取消",
    });
    if (!ok) return false;
  }
  const editor = useEditorStore.getState();
  if (editor.snapshot.dirty || hasDrafts(useGraphDocuments.getState())) {
    const ok = await confirmDialog({
      title: "保存未保存更改",
      message: "有未保存的更改。保存并" + action + "？",
      confirmLabel: "保存并" + action,
      cancelLabel: "取消",
    });
    if (!ok) return false;
    try {
      await editor.bridge!.saveProject();
      editor.syncFromBridge();
      if (useEditorStore.getState().snapshot.dirty || hasDrafts(useGraphDocuments.getState())) return false;
    } catch (err) {
      const msg = "保存失败 · " + String(err);
      useConsoleStore.getState().push(msg, "error");
      toast.error(msg);
      return false;
    }
  }
  return !finish || await finish();
}
