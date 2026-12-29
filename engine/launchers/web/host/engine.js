import { gameplayLoader } from "./gameplay.js";
import { fileImports, installFileImports, HttpFileSystem, readCooked } from "./file-system.js";
import { getSharedZstdPool } from "./zstd-pool.js";
import { download } from "./download.js";

// wgpu 30 exposes the browser device, but its RenderPipeline constructor is
// synchronous and has no from-webgpu-handle API. Let wgpu lower the exact
// descriptor (including explicit layouts and overrides), then wrap the real
// async result on a later tick. Only this device is adapted, for one synchronous
// call. Never leave an override installed across an await or alter a prototype.
const scratchPipelines = new WeakMap();
function scratchPipeline(device) {
  let pipeline = scratchPipelines.get(device);
  if (!pipeline) {
    const module = device.createShaderModule({
      code: "@vertex fn v() -> @builtin(position) vec4f { return vec4f(0., 0., 0., 1.); }",
    });
    pipeline = device.createRenderPipeline({
      label: "Falx descriptor capture", layout: "auto", vertex: { module, entryPoint: "v" },
      depthStencil: { format: "depth24plus", depthWriteEnabled: false, depthCompare: "always" },
    });
    scratchPipelines.set(device, pipeline);
  }
  return pipeline;
}

// Raster variants can race to compile the same fragment program before the
// browser fills its shader cache. Start one per specialization first. Every
// variant still gets its own PSO, including its exact depth and blend state.
const compilingFragments = new WeakMap();
function schedulePipeline(device, descriptor) {
  const stage = descriptor.fragment;
  const create = () => device.createRenderPipelineAsync(descriptor);
  if (!stage) return create();
  let programs = compilingFragments.get(stage.module);
  if (!programs) {
    programs = new Map();
    compilingFragments.set(stage.module, programs);
  }
  const key = JSON.stringify([stage.entryPoint, stage.constants]);
  const first = programs.get(key);
  if (first) return first.then(create, create);
  const job = create();
  programs.set(key, job);
  const release = () => programs.delete(key);
  job.then(release, release);
  return job;
}

export function prepareRenderPipeline(device, ticket, create) {
  if (ticket?.error) throw ticket.error;
  if (ticket && !ticket.pipeline) return ticket;
  if (typeof device.createRenderPipelineAsync !== "function") {
    create();
    return;
  }
  const original = Object.getOwnPropertyDescriptor(device, "createRenderPipeline");
  const raw = ticket?.pipeline ?? scratchPipeline(device);
  let descriptor;
  try {
    Object.defineProperty(device, "createRenderPipeline", {
      configurable: true,
      value(desc) { descriptor = desc; return raw; },
    });
    create();
  } finally {
    if (original) Object.defineProperty(device, "createRenderPipeline", original);
    else delete device.createRenderPipeline;
  }
  if (!descriptor) throw new Error("WebGPU pipeline descriptor unavailable");
  if (ticket) return; // wgpu wrapped the completed pipeline
  // Rust immediately drops the scratch wrapper. It never enters the cache or
  // a render pass. The browser owns compilation, scheduling and validation.
  const pending = {};
  schedulePipeline(device, descriptor).then(
    pipeline => { pending.pipeline = pipeline; },
    error => { pending.error = String(error); },
  );
  return pending;
}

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

// Web transport for Rust's EditorStream. Each ticket owns an abortable fetch.
// Rust controls admission, ordering, deduplication, dependent reads and previews.
function editorTransport(core, input) {
  const fs = new HttpFileSystem(new URL("./", import.meta.url));
  const reads = new Map(), replies = new Map();
  let serial = 0, disposed = false;
  async function read(ticket, [uid, platform]) {
    const controller = new AbortController();
    reads.set(ticket, controller);
    let error;
    try {
      const bytes = await readCooked(fs, `.falx/cache/${platform}/${uid}.fcook`, controller.signal);
      if (!controller.signal.aborted) input(bytes);
    } catch (e) {
      error = String(e);
    }
    reads.delete(ticket);
    if (!controller.signal.aborted) dispatch(core.finish(ticket, error));
  }
  function dispatch(batch) {
    const { progress, reads: next, replies: done, cancelled } = JSON.parse(batch);
    for (const id of cancelled) reads.get(id)?.abort();
    for (const [id, error] of done) {
      const waiter = replies.get(id);
      replies.delete(id);
      if (error) waiter?.reject(new Error(error));
      else waiter?.resolve();
    }
    for (const [id, key] of next) void read(id, key);
    stream.report?.(progress);
  }
  const stream = {
    pumpPlayScene() {
      if (disposed) return;
      const batch = core.pump_play_scene();
      if (batch) dispatch(batch);
    },
    sync(reset, changed) {
      if (!disposed) dispatch(core.sync(reset, changed));
    },
    preview(uid, platform, retain) {
      return new Promise((resolve, reject) => {
        if (disposed) throw new Error("工程已关闭");
        const id = ++serial;
        const batch = core.preview(id, uid, platform, retain);
        replies.set(id, { resolve, reject });
        dispatch(batch);
      });
    },
    dispose() {
      disposed = true;
      for (const controller of reads.values()) controller.abort();
      for (const waiter of replies.values()) waiter.reject(new Error("工程已关闭"));
      replies.clear();
      core.free();
    },
  };
  return stream;
}

export async function createEngine(canvas, bindingsUrl, report = console.log, phase, signal) {
  if (bindingsUrl.includes("editor-runtime")) getSharedZstdPool().prewarm();
  const exports = await import(new URL(bindingsUrl, import.meta.url));
  let wasm;
  const mounts = new Map();
  installFileImports(fileImports(() => wasm.memory, mounts));
  const wasmUrl = new URL(bindingsUrl.replace(/\.js$/, "_bg.wasm"), import.meta.url);
  wasm = await download(wasmUrl, response => exports.default({ module_or_path: response }), {
    signal, onRetry: count => phase?.(`引擎下载重试 ${count}/3`),
  });
  phase?.("正在初始化 WebGPU");
  const installGameplay = gameplayLoader(exports,wasm);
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
  const isEditor = typeof exports.editor_map_open === "function";
  let running = true, lastError = "", raf, lastStreamFrameAt = 0, pendingRelease;
  function frame(now = performance.now()) {
    if (!running) return;
    // While streaming assets, including partially ready PSOs, pace viewport redraws to
    // ~25 FPS so main-thread texture uploads and network/worker completions stay uncontested.
    if (isEditor && canvas.dataset.assetsSettled === "false") {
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
      const logicalW = Math.max(1, canvas.clientWidth || width);
      exports.engine_set_dpi_scale?.(width / logicalW);
      try {
        call("engine_tick", width, height);
      } finally {
        // Rendering can fail after ECS has issued reads. The host must still
        // forward them, including the resources needed to recover next frame.
        assetStream?.pumpPlayScene();
      }
      if (!isEditor && typeof exports.engine_take_window_commands === "function") {
        engine.applyWindowCommands?.(engine.takeWindowCommands());
      }
      const warmed = String(exports.engine_pso_warm());
      if (canvas.dataset.psoWarm !== warmed) canvas.dataset.psoWarm = warmed;
      if (!isEditor && typeof exports.engine_assets_settled === "function") {
        const settled = String(exports.engine_assets_settled());
        if (canvas.dataset.assetsSettled !== settled) canvas.dataset.assetsSettled = settled;
        if (pendingRelease && settled === "true" && !lastError) {
          const url = pendingRelease;
          pendingRelease = null;
          fetch(url, { cache: "no-store", redirect: "error", credentials: "omit" }).then(res => {
            if (!res.ok) throw new Error("无法保存云版本");
          }).catch(e => report(e.message, true));
        }
        const pending = String(exports.engine_pending_assets());
        if (canvas.dataset.pendingAssets !== pending) canvas.dataset.pendingAssets = pending;
      }
    }
    catch (exception) { if (lastError !== exception.message) { lastError = exception.message; report(exception.message, true); } }
    raf = requestAnimationFrame(frame);
  }
  raf = requestAnimationFrame(frame);
  const assetStream = exports.WebEditorStream ? editorTransport(new exports.WebEditorStream(), input) : undefined;
  const engine = {
    exports, mounts, call, input, output, decoder, assetStream,
    windowConfig: null,
    setWindowState(patch) {
      if (typeof exports.engine_set_window_state !== "function") return;
      input(JSON.stringify(patch));
      call("engine_set_window_state");
    },
    takeWindowCommands() {
      if (typeof exports.engine_take_window_commands !== "function") return [];
      call("engine_take_window_commands");
      return JSON.parse(decoder.decode(output()));
    },
    applyWindowCommands(commands) {
      for (const cmd of commands || []) {
        switch (cmd?.type) {
          case "set_title":
            if (typeof cmd.title === "string") document.title = cmd.title;
            break;
          case "set_mode":
            if (cmd.mode === "borderless_fullscreen") {
              if (!document.fullscreenElement) {
                (canvas.requestFullscreen?.() ?? document.documentElement.requestFullscreen?.())?.catch?.(() => {});
              }
            } else if (document.fullscreenElement) {
              document.exitFullscreen?.().catch?.(() => {});
            }
            break;
          case "toggle_fullscreen":
            if (document.fullscreenElement) {
              document.exitFullscreen?.().catch?.(() => {});
            } else {
              (canvas.requestFullscreen?.() ?? document.documentElement.requestFullscreen?.())?.catch?.(() => {});
            }
            break;
          case "set_cursor_visible":
            canvas.style.cursor = cmd.visible ? "" : "none";
            break;
          case "set_cursor_locked":
            if (cmd.locked) {
              try {
                const maybePromise = canvas.requestPointerLock?.();
                maybePromise?.catch?.(() => {
                  engine.pushInput({ type: "cursor_lock_changed", locked: false });
                  engine.setWindowState({ cursor_locked: false });
                });
              } catch {
                engine.pushInput({ type: "cursor_lock_changed", locked: false });
                engine.setWindowState({ cursor_locked: false });
              }
            } else if (document.pointerLockElement === canvas) {
              document.exitPointerLock?.();
            }
            break;
          case "request_exit":
            canvas.style.cursor = "";
            if (document.pointerLockElement === canvas) document.exitPointerLock?.();
            if (document.fullscreenElement) document.exitFullscreen?.().catch?.(() => {});
            break;
        }
      }
    },
    async loadGameplay(revision, signal) {
      const version = revision ? "&revision=" + encodeURIComponent(revision) : "";
      const response = await fetch("/api/gameplay/build?target=web" + version, {method:"POST", credentials:"same-origin", cache:"no-store", signal});
      if (!response.ok) throw new Error(await response.text());
      await installGameplay(new Uint8Array(await response.arrayBuffer()), undefined, response.headers.get("X-Falx-Gameplay"), signal);
    },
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
      engine.windowConfig = boot.window ?? null;
      const resolvedTitle = (boot.window?.title && boot.window.title.trim()) || boot.name || "";
      if (resolvedTitle) document.title = resolvedTitle;
      let source = fs;
      if (boot.cloud) {
        const { CloudFileSystem } = await import("./cloud-cache.js");
        source = new CloudFileSystem(base, boot.cloud.namespace, boot.release);
      }
      let shaderBytes;
      if (boot.release) {
        const [shaders, module] = await Promise.all([
          source.readObject("", "shaders"), source.readObject("", "gameplay"),
        ]);
        await installGameplay(module, boot.release.abi);
        shaderBytes = shaders;
      } else {
        shaderBytes = await fs.readAll(boot.shaders || "shaders.fshader");
      }
      input(shaderBytes);
      call(exports.engine_load_shaders ? "engine_load_shaders" : "editor_load_shaders");
      mounts.set(1, source);
      input(bootBytes);
      call("engine_request_load", 1, 0);
      if (boot.release) pendingRelease = source.url("cloud/" + boot.release.id + "/ready");
    },
    pushInput(events) {
      if (!exports.engine_push_input) return;
      input(JSON.stringify(events));
      call("engine_push_input");
    },
    playState() {
      if (!exports.engine_play_state) return null;
      call("engine_play_state");
      return JSON.parse(decoder.decode(output()));
    },
    dispose() { if (running) { running = false; cancelAnimationFrame(raf); assetStream?.dispose(); exports.engine_dispose(); } },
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
    if (engine.exports.engine_has_behaviors?.() || engine.exports.engine_ui_captured_pointer?.()) return;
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
    if (engine.exports.engine_has_behaviors?.() || engine.exports.engine_ui_captured_pointer?.()) return;
    event.preventDefault();
    syncCamera();
    distance = Math.max(0.3, Math.min(300, distance * Math.exp(event.deltaY * 0.001)));
    try { engine.call("engine_orbit", yaw, pitch, distance); } catch {}
    clearTimeout(wheelTimer);
    wheelTimer = setTimeout(commit, 180);
  }, { passive: false });
  return { reset };
}

const KEY_CODES = new Set([
  "A","B","C","D","E","F","G","H","I","J","K","L","M","N","O","P","Q","R","S","T","U","V","W","X","Y","Z",
  "Digit0","Digit1","Digit2","Digit3","Digit4","Digit5","Digit6","Digit7","Digit8","Digit9",
  "Space","Enter","Escape","Backspace","Delete","Tab",
  "ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown",
  "ShiftLeft","ShiftRight","ControlLeft","ControlRight","AltLeft","AltRight",
  "F1","F2","F3","F4","F5","F6","F7","F8","F9","F10","F11","F12",
]);

export function mapDomKeyCode(code) {
  if (!code) return null;
  const candidate = code.startsWith("Key") ? code.slice(3) : code;
  return KEY_CODES.has(candidate) ? candidate : null;
}

export function mapDomMouseButton(button) {
  if (button === 0) return "left";
  if (button === 2) return "right";
  if (button === 1) return "middle";
  return null;
}

export function normalizeDomWheelLines(event) {
  const scale = event.deltaMode === 1 ? 1 : event.deltaMode === 2 ? 10 : 1 / 36;
  return [-event.deltaX * scale, -event.deltaY * scale];
}

function readSafeAreaInsets() {
  if (typeof document === "undefined" || !document.body || typeof getComputedStyle !== "function") {
    return null;
  }
  const probe = document.createElement("div");
  probe.style.cssText =
    "position:fixed;inset:0;pointer-events:none;visibility:hidden;" +
    "padding:env(safe-area-inset-top,0px) env(safe-area-inset-right,0px) env(safe-area-inset-bottom,0px) env(safe-area-inset-left,0px);";
  document.body.appendChild(probe);
  const cs = getComputedStyle(probe);
  const parse = v => { const n = Number.parseFloat(v); return Number.isFinite(n) && n > 0 ? n : 0; };
  const insets = {
    top: parse(cs.paddingTop),
    right: parse(cs.paddingRight),
    bottom: parse(cs.paddingBottom),
    left: parse(cs.paddingLeft),
  };
  probe.remove();
  return insets;
}

export function bindGameplayInput(canvas, engine) {
  if (canvas.tabIndex < 0) canvas.tabIndex = 0;
  let composing = false;
  const isPointerLocked = () => typeof document !== "undefined" && document.pointerLockElement === canvas;
  const pos = event => {
    const rect = canvas.getBoundingClientRect();
    return [event.clientX - rect.left, event.clientY - rect.top];
  };
  const send = ev => { try { engine.pushInput(ev); } catch {} };
  const syncSafeArea = () => {
    const insets = readSafeAreaInsets();
    if (!insets) return;
    send({ type: "safe_area_changed", ...insets });
    try { engine.setWindowState?.({ safe_area_insets: insets }); } catch {}
  };
  syncSafeArea();

  canvas.addEventListener("pointermove", event => {
    // With another button held, Pointer Events reports presses/releases as pointermove.
    if (event.pointerType === "mouse" && event.buttons && event.button >= 0) {
      const button = mapDomMouseButton(event.button);
      if (button) {
        const [x, y] = pos(event);
        const bit = button === "left" ? 1 : button === "right" ? 2 : 4;
        send({ type: event.buttons & bit ? "pointer_down" : "pointer_up", button, x, y });
      }
    }
    if (isPointerLocked()) {
      if (event.movementX || event.movementY) {
        send({ type: "pointer_delta", dx: event.movementX, dy: event.movementY });
      }
      return;
    }
    const [x, y] = pos(event);
    if (event.pointerType === "touch") return send({ type: "touch_move", id: event.pointerId, x, y });
    send({ type: "pointer_move", x, y });
  });
  canvas.addEventListener("pointerdown", event => {
    canvas.focus({ preventScroll: true });
    const [x, y] = pos(event);
    if (!isPointerLocked()) {
      try { canvas.setPointerCapture(event.pointerId); } catch {}
    }
    if (event.pointerType === "touch") return send({ type: "touch_start", id: event.pointerId, x, y });
    const button = mapDomMouseButton(event.button);
    if (!button) return;
    send({ type: "pointer_down", button, x, y });
  });
  canvas.addEventListener("pointerup", event => {
    const [x, y] = pos(event);
    if (event.pointerType === "touch") return send({ type: "touch_end", id: event.pointerId, x, y });
    const button = mapDomMouseButton(event.button);
    if (!button) return;
    send({ type: "pointer_up", button, x, y });
  });
  canvas.addEventListener("pointercancel", event => {
    send(event.pointerType === "touch" ? { type: "touch_cancel", id: event.pointerId } : { type: "focus_lost" });
  });
  canvas.addEventListener("pointerleave", event => {
    if (event.pointerType !== "touch" && !isPointerLocked()) {
      send({ type: "pointer_leave" });
    }
  });
  canvas.addEventListener("wheel", event => {
    const [dx, dy] = normalizeDomWheelLines(event);
    send({ type: "wheel", dx, dy });
  }, { passive: true });

  const onCompositionStart = () => { composing = true; };
  const onCompositionEnd = event => {
    composing = false;
    if (event.data) send({ type: "text_input", text: event.data });
  };
  canvas.addEventListener("compositionstart", onCompositionStart);
  canvas.addEventListener("compositionend", onCompositionEnd);
  window.addEventListener("compositionstart", onCompositionStart);
  window.addEventListener("compositionend", onCompositionEnd);

  window.addEventListener("keydown", event => {
    if (composing || event.isComposing || event.key === "Process") return;
    const shortcuts = engine.windowConfig?.fullscreen_shortcuts ?? true;
    if (shortcuts && (event.code === "F11" || (event.altKey && event.code === "Enter"))) {
      event.preventDefault();
      if (!event.repeat) {
        engine.applyWindowCommands?.([{ type: "toggle_fullscreen" }]);
      }
      return;
    }
    const batch = [];
    const key = mapDomKeyCode(event.code);
    if (key) batch.push({ type: "key_down", key });
    if (event.key && event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      batch.push({ type: "text_input", text: event.key });
    }
    if (batch.length) send(batch);
  });
  window.addEventListener("keyup", event => {
    if (composing || event.isComposing || event.key === "Process") return;
    const key = mapDomKeyCode(event.code);
    if (key) send({ type: "key_up", key });
  });
  if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
    document.addEventListener("pointerlockchange", () => {
      const locked = document.pointerLockElement === canvas;
      send({ type: "cursor_lock_changed", locked });
      try { engine.setWindowState?.({ cursor_locked: locked }); } catch {}
    });
    document.addEventListener("pointerlockerror", () => {
      send({ type: "cursor_lock_changed", locked: false });
      try { engine.setWindowState?.({ cursor_locked: false }); } catch {}
    });
    document.addEventListener("fullscreenchange", () => {
      const mode = document.fullscreenElement ? "borderless_fullscreen" : "windowed";
      try { engine.setWindowState?.({ mode }); } catch {}
    });
    document.addEventListener("visibilitychange", () => {
      const hidden = document.hidden;
      const focused = !hidden && document.hasFocus();
      send({ type: "window_focus_changed", focused });
      try { engine.setWindowState?.({ focused, minimized: hidden }); } catch {}
    });
  }
  window.addEventListener("focus", () => {
    send({ type: "window_focus_changed", focused: true });
    try { engine.setWindowState?.({ focused: true, minimized: false }); } catch {}
  });
  window.addEventListener("blur", () => {
    send({ type: "window_focus_changed", focused: false });
    try { engine.setWindowState?.({ focused: false }); } catch {}
  });
  window.addEventListener("resize", syncSafeArea);
  window.addEventListener("orientationchange", syncSafeArea);
}
