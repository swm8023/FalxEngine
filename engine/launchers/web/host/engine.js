import { fileImports, installFileImports, HttpFileSystem } from "./file-system.js";
import { getSharedZstdPool } from "./zstd-pool.js";

async function shader(name) {
  const response = await fetch(new URL(name, import.meta.url));
  if (!response.ok) throw new Error("Shader 加载失败 · " + name + " · HTTP " + response.status);
  return response.text();
}

// Match the maximum render target accepted by engine_tick. Apply a single
// scale to both axes so that a wide or portrait canvas keeps its projection.
export function viewportSize(cssWidth, cssHeight, dpr, scale, minimumDensity) {
  const density = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  const custom = scale === "1" || scale === "1.5" || scale === "2";
  const preferred = Number(minimumDensity);
  const automatic = preferred === 1.5 || preferred === 2
    ? Math.max(density, preferred) : Math.min(density, 2);
  const ratio = Math.min(custom ? density * Number(scale) : automatic,
                         8192 / Math.max(1, cssWidth, cssHeight));
  return [Math.max(1, Math.round(cssWidth * ratio)), Math.max(1, Math.round(cssHeight * ratio))];
}

export async function createEngine(canvas, bindingsUrl, report = console.log) {
  const exports = await import(new URL(bindingsUrl, import.meta.url));
  let wasm;
  const mounts = new Map();
  installFileImports(fileImports(() => wasm.memory, mounts));
  const wasmUrl = new URL(bindingsUrl.replace(/\.js$/, "_bg.wasm"), import.meta.url);
  wasm = await exports.default({ module_or_path: wasmUrl });
  const verify = new URL(location.href).searchParams.get("verifyGpu") === "1";
  const verification = verify ? await shader("texture-check.wgsl") : undefined;
  const computeVerification = verify ? await shader("compute-check.wgsl") : undefined;
  try {
    canvas.dataset.backend = await exports.engine_init(canvas, "", verification, computeVerification);
    if (verify) canvas.dataset.gpuVerification = "passed";
  } catch (error) {
    throw new Error(String(error));
  }
  const decoder = new TextDecoder(), encoder = new TextEncoder();
  const error = () => decoder.decode(new Uint8Array(wasm.memory.buffer, exports.engine_error_ptr(), exports.engine_error_len()));
  const call = (name, ...args) => {
    const result = exports[name](...args);
    if (result === -1) throw new Error(error());
    return result;
  };
  const input = value => {
    const bytes = typeof value === "string" ? encoder.encode(value) : value;
    const pointer = exports.engine_input(bytes.length);
    if (!pointer && bytes.length) throw new Error("输入超出引擎内存接口上限");
    new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  };
  const output = () => new Uint8Array(wasm.memory.buffer, exports.engine_output_ptr(), exports.engine_output_len()).slice();
  let running = true, lastError = "", raf, lastStreamFrameAt = 0;
  function frame(now = performance.now()) {
    if (!running) return;
    // While streaming initial assets after PSO warm-up, pace progressive viewport redraws to
    // ~25 FPS so main-thread texture uploads and network/worker completions stay uncontested.
    if (exports.editor_open_bootstrap && canvas.dataset.psoWarm === "true" && canvas.dataset.assetsSettled === "false") {
      if (now - lastStreamFrameAt < 40) {
        raf = requestAnimationFrame(frame);
        return;
      }
      lastStreamFrameAt = now;
    }
    const [width, height] = viewportSize(canvas.clientWidth, canvas.clientHeight, devicePixelRatio,
                                         canvas.dataset.renderScale, canvas.dataset.minimumDensity);
    if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
    try {
      call("engine_tick", width, height);
      const warmed = String(exports.engine_pso_warm());
      if (canvas.dataset.psoWarm !== warmed) canvas.dataset.psoWarm = warmed;
      if (!exports.editor_open_bootstrap && typeof exports.engine_assets_settled === "function") {
        const settled = String(exports.engine_assets_settled());
        if (canvas.dataset.assetsSettled !== settled) canvas.dataset.assetsSettled = settled;
        const pending = String(exports.engine_pending_assets());
        if (canvas.dataset.pendingAssets !== pending) canvas.dataset.pendingAssets = pending;
      }
    }
    catch (exception) { if (lastError !== exception.message) { lastError = exception.message; report(exception.message, true); } }
    raf = requestAnimationFrame(frame);
  }
  raf = requestAnimationFrame(frame);
  const engine = {
    exports, mounts, call, input, output, decoder,
    state() { exports.editor_state(); return JSON.parse(decoder.decode(output())); },
    async loadEditorShaders(urlOrBytes = "./shaders.fshader") {
      const fn = exports.editor_load_shaders ? "editor_load_shaders" : exports.engine_load_shaders ? "engine_load_shaders" : null;
      if (!fn) return;
      if (urlOrBytes instanceof Uint8Array) {
        input(urlOrBytes);
        call(fn);
        return;
      }
      const response = await fetch(new URL(urlOrBytes, import.meta.url), { cache: "no-store" });
      if (!response.ok) throw new Error("内置 Shader 库加载失败 · HTTP " + response.status);
      input(new Uint8Array(await response.arrayBuffer()));
      call(fn);
    },
    camera() {
      call("engine_camera");
      const bytes = output(), view = new DataView(bytes.buffer);
      const values = Array.from({ length: 6 }, (_, i) => view.getFloat32(i * 4, true));
      return { eye: values.slice(0, 3), lookAt: values.slice(3) };
    },
    async load(base, bootPath = "boot.json") {
      getSharedZstdPool().prewarm();
      const fs = new HttpFileSystem(base);
      const bootBytes = await fs.readAll(bootPath);
      const boot = JSON.parse(decoder.decode(bootBytes));
      const shaderPath = boot.shaders || "shaders.fshader";
      const shaderBytes = await fs.readAll(shaderPath);
      input(shaderBytes);
      call(exports.engine_load_shaders ? "engine_load_shaders" : "editor_load_shaders");
      mounts.set(1, fs);
      input(bootBytes);
      call("engine_request_load", 1, 0);
    },
    dispose() { if (running) { running = false; cancelAnimationFrame(raf); exports.engine_dispose(); } },
  };
  addEventListener("pagehide", () => engine.dispose(), { once: true });
  return engine;
}
export function orbitControls(canvas, engine, commit = () => {}) {
  let yaw = 0.64, pitch = 0.32, distance = 10.8, drag = null;
  function reset(eye, target) {
    const offset = eye.map((v, i) => v - target[i]);
    distance = Math.hypot(...offset);
    yaw = Math.atan2(offset[0], offset[2]);
    pitch = Math.asin(offset[1] / distance);
  }
  function syncCamera() {
    try { const pose = engine.camera(); reset(pose.eye, pose.lookAt); } catch {}
  }
  canvas.addEventListener("pointerdown", event => {
    if (event.button !== 0 && event.button !== 2) return;
    syncCamera();
    drag = [event.clientX, event.clientY];
    canvas.setPointerCapture(event.pointerId);
  });
  canvas.addEventListener("pointermove", event => {
    if (!drag) return;
    yaw -= (event.clientX - drag[0]) * 0.007;
    pitch = Math.max(-1.3, Math.min(1.3, pitch + (event.clientY - drag[1]) * 0.007));
    drag = [event.clientX, event.clientY];
    try { engine.call("engine_orbit", yaw, pitch, distance); } catch {}
  });
  canvas.addEventListener("pointerup", () => { if (drag) { drag = null; commit(); } });
  canvas.addEventListener("pointercancel", () => { drag = null; });
  canvas.addEventListener("contextmenu", event => event.preventDefault());
  let wheelTimer;
  canvas.addEventListener("wheel", event => {
    event.preventDefault();
    syncCamera();
    distance = Math.max(0.3, Math.min(300, distance * Math.exp(event.deltaY * 0.001)));
    try { engine.call("engine_orbit", yaw, pitch, distance); } catch {}
    clearTimeout(wheelTimer);
    wheelTimer = setTimeout(commit, 180);
  }, { passive: false });
  return { reset };
}
