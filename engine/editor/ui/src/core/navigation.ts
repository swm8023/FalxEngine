import { create } from "zustand";
import { persist } from "zustand/middleware";
import { useEditorStore } from "./editorStore";
import { useConsoleStore } from "./consoleStore";
import { useViewportTools } from "./viewportTools";
import { isAnyOverlayOpen } from "./layerStack";
import type { RuntimeHandle } from "./projectStorage";

export const speeds = [0.25, 0.5, 1, 2, 4, 8, 16];
export const defaults = { speed: 2, sensitivity: 1, smoothing: 0, acceleration: 0, invert: false };
export const useNavigation = create(persist(() => defaults, { name: "falx.editor.navigation.v1" }));
type ViewState = { flying: false | "held" | "locked"; free: boolean };
export const useViewState = create<ViewState>(() => ({ flying: false, free: false }));

type Vec = [number, number, number];
type Pose = { eye: Vec; lookAt: Vec };
const add = (a: Vec, b: Vec, k = 1): Vec =>
  [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
const clamp = (n: number, min: number, max: number) => Math.min(max, Math.max(min, n));

function axes(pose: Pose) {
  const [x, y, z] = add(pose.eye, pose.lookAt, -1);
  const yaw = Math.atan2(x, z);
  const pitch = Math.atan2(y, Math.hypot(x, z));
  const right: Vec = [Math.cos(yaw), 0, -Math.sin(yaw)];
  const up: Vec = [-Math.sin(yaw) * Math.sin(pitch), Math.cos(pitch), -Math.cos(yaw) * Math.sin(pitch)];
  return { yaw, pitch, distance: Math.hypot(x, y, z), right, up };
}

function offset(yaw: number, pitch: number, distance: number): Vec {
  const horizontal = Math.cos(pitch) * distance;
  return [horizontal * Math.sin(yaw), distance * Math.sin(pitch), horizontal * Math.cos(yaw)];
}

function shift(pose: Pose, delta: Vec): Pose {
  return { eye: add(pose.eye, delta), lookAt: add(pose.lookAt, delta) };
}

// One canvas hosts several worlds. Asset previews retain orbit controls;
// only the scene accepts fly keys and writes the transient editor camera.
export function attachNavigation(canvas: HTMLCanvasElement, engine: RuntimeHandle) {
  const abort = new AbortController();
  const { signal } = abort;
  const keys = new Set<string>();
  // A locked camera has no captured pointer and outlives individual button presses.
  let drag: { mode: "fly" | "pan" | "orbit"; pointerId: number | null; start: Pose; x: number; y: number; free: boolean } | null = null;
  let pose: Pose;
  let frame = 0, last = 0, elapsed = 0, boosted = false;
  let velocity: Vec = [0, 0, 0];
  const editor = useEditorStore.getState;
  const scene = () => editor().activeTabId === "scene";
  const enabled = () => editor().ready && editor().playStatus === "editing";

  let pending = false;
  function finish() {
    pending = false;
    keys.clear();
    boosted = false;
    if (document.pointerLockElement === canvas) document.exitPointerLock();
    if (!drag) return;
    const { pointerId } = drag;
    drag = null;
    if (pointerId !== null && canvas.hasPointerCapture(pointerId)) canvas.releasePointerCapture(pointerId);
    cancelAnimationFrame(frame);
    frame = elapsed = 0;
    velocity = [0, 0, 0];
    useViewState.setState({ flying: false });
  }

  function apply(next: Pose, cut = false) {
    try {
      if (scene()) {
        engine.call("editor_navigate", ...next.eye, ...next.lookAt, cut);
        if (!useViewState.getState().free) useViewState.setState({ free: true });
      } else {
        const { yaw, pitch, distance } = axes(next);
        engine.call("engine_orbit", yaw, pitch, distance);
      }
      pose = next;
    } catch (e) {
      finish();
      useConsoleStore.getState().push(String(e), "error");
    }
  }

  function tick(now: number) {
    frame = 0;
    if (drag?.mode !== "fly") return;
    const dt = clamp((now - last) / 1000, 0, 0.1);
    last = now;
    const { speed, acceleration, smoothing } = useNavigation.getState();
    const { yaw, pitch, right } = axes(pose);
    const axis = (a: string, b: string) => Number(keys.has(a)) - Number(keys.has(b));
    const forward = offset(yaw, pitch, axis("KeyS", "KeyW"));
    const direction = add(add(forward, right, axis("KeyD", "KeyA")), [0, axis("KeyE", "KeyQ"), 0]);
    const length = Math.hypot(...direction);
    elapsed = length > 1e-6 ? elapsed + dt : 0;
    const ramp = acceleration ? Math.min(1, elapsed / acceleration) : 1;
    const desired = scaled(direction, elapsed ? speed * ramp * (boosted ? 3 : 1) / length : 0);
    const blend = smoothing ? 1 - Math.exp(-dt / smoothing) : 1;
    velocity = add(velocity, add(desired, velocity, -1), blend);
    if (Math.hypot(...velocity) > 1e-4) apply(shift(pose, scaled(velocity, dt)));
    if (drag && (keys.size || Math.hypot(...velocity) > 1e-4)) frame = requestAnimationFrame(tick);
  }

  function perspective() {
    if (useViewportTools.getState().projection) editor().bridge?.setProjection?.(0);
  }

  function lockFailed() {
    if (!pending) return;
    finish();
    useConsoleStore.getState().push("无法锁定鼠标，可在视口内按住右键漫游。", "warn");
  }
  function toggleFly() {
    if (drag?.pointerId === null || pending) return finish();
    if (drag || !scene() || !enabled() || useViewportTools.getState().preview) return;
    canvas.focus({ preventScroll: true });
    pending = true;
    try {
      canvas.requestPointerLock()?.catch(lockFailed);
    } catch { lockFailed(); }
  }
  canvas.addEventListener("falx-fly", toggleFly, { signal });
  document.addEventListener("pointerlockerror", lockFailed, { signal });
  function syncPointerLock() {
    if (document.pointerLockElement !== canvas) {
      if (drag?.pointerId === null) finish();
      return;
    }
    if (drag?.pointerId === null) return;
    if (!pending) return document.exitPointerLock();
    if (!enabled() || !scene()) return finish();
    pending = false;
    perspective();
    pose = engine.camera();
    drag = { mode: "fly", pointerId: null, x: 0, y: 0, start: pose, free: useViewState.getState().free };
    if (keys.size) {
      last = performance.now();
      frame = requestAnimationFrame(tick);
    }
    useViewState.setState({ flying: "locked", free: true });
  }
  document.addEventListener("pointerlockchange", syncPointerLock, { signal });

  canvas.addEventListener("contextmenu", e => e.preventDefault(), { signal });
  canvas.addEventListener("pointerdown", e => {
    if (!enabled() || drag || pending || !e.isPrimary || e.button > 2 || useViewportTools.getState().preview) return;
    canvas.focus({ preventScroll: true });
    if (scene() && e.button === 0 && !e.altKey && e.pointerType === "mouse") return;
    e.preventDefault();
    // Held flight ends with this pointer. Only the toolbar requests Pointer Lock.
    canvas.setPointerCapture(e.pointerId);
    const mode = !scene() ? "orbit" : e.button === 2 ? "fly" : e.button === 1 ? "pan" : "orbit";
    if (scene() && mode !== "pan") perspective();
    pose = engine.camera();
    drag = { mode, pointerId: e.pointerId, x: e.clientX, y: e.clientY, start: pose, free: useViewState.getState().free };
    if (mode === "fly") {
      boosted = e.shiftKey;
      useViewState.setState({ flying: "held" });
    }
  }, { signal });

  canvas.addEventListener("pointermove", e => {
    if (pending && document.pointerLockElement === canvas) syncPointerLock();
    if (!drag || (drag.pointerId !== null && drag.pointerId !== e.pointerId)) return;
    const locked = drag.pointerId === null;
    // Releasing one of several buttons sends pointermove instead of pointerup.
    if (drag.mode === "fly" && !locked && !(e.buttons & 2)) return finish();
    const dx = locked ? e.movementX : e.clientX - drag.x;
    const dy = locked ? e.movementY : e.clientY - drag.y;
    drag.x = e.clientX;
    drag.y = e.clientY;
    if (!dx && !dy) return;
    const { yaw, pitch, right: side, up, distance } = axes(pose);
    if (drag.mode === "pan") {
      const view = useViewportTools.getState().projection;
      const height = view ? Number(engine.exports.editor_ortho_height()) : distance;
      const scale = height / Math.max(canvas.clientHeight, 1);
      const horizontal: Vec = view === 1 || view === 2 ? [1, 0, 0] : side;
      const vertical: Vec = view === 1 || view === 2 ? [0, 0, view === 1 ? -1 : 1] : up;
      apply(shift(pose, add(scaled(horizontal, -dx * scale), vertical, dy * scale)));
      return;
    }
    const { sensitivity, invert } = useNavigation.getState();
    const factor = scene() ? sensitivity * 0.005 : 0.007;
    const limit = scene() ? 1.55 : 1.3;
    const angle = clamp(pitch + dy * factor * (scene() && invert ? -1 : 1), -limit, limit);
    const delta = offset(yaw - dx * factor, angle, distance);
    apply(drag.mode === "fly"
      ? { ...pose, lookAt: add(pose.eye, delta, -1) }
      : { ...pose, eye: add(pose.lookAt, delta) });
  }, { signal });

  canvas.addEventListener("wheel", e => {
    if (!enabled() || !e.deltaY || useViewportTools.getState().preview) return;
    if (pending && document.pointerLockElement === canvas) syncPointerLock();
    e.preventDefault();
    if (drag?.mode === "fly") {
      const i = speeds.indexOf(useNavigation.getState().speed);
      useNavigation.setState({ speed: speeds[clamp(i - Math.sign(e.deltaY), 0, speeds.length - 1)] });
    } else if (!drag) {
      const current = engine.camera();
      const { yaw, pitch, distance } = axes(current);
      const units = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? canvas.clientHeight : 1;
      const projection = useViewportTools.getState().projection;
      if (scene() && projection) {
        const height = Number(engine.exports.editor_ortho_height());
        editor().bridge?.setProjection?.(projection, clamp(height * Math.exp(e.deltaY * units * 0.001), 0.01, 50000));
        return;
      }
      const zoom = clamp(distance * Math.exp(e.deltaY * units * 0.001), scene() ? 0.02 : 0.3, scene() ? 50000 : 300);
      apply({ ...current, eye: add(current.lookAt, offset(yaw, pitch, zoom)) });
    }
  }, { signal, passive: false });

  window.addEventListener("keydown", e => {
    if (!scene() || !enabled() || e.isComposing || e.ctrlKey || e.metaKey ||
        (e.target instanceof HTMLElement && (e.target.isContentEditable || e.target.matches("input, textarea, select")))) return;
    if (useViewportTools.getState().preview) return;
    // Block all single-key viewport/transform shortcuts (Q/W/E/R/G/F) while any Modal/Popover/Menu is open.
    if (!drag && !pending && isAnyOverlayOpen(document)) return;
    // The browser can deliver W between granting the lock and firing pointerlockchange.
    if (pending && document.pointerLockElement === canvas) syncPointerLock();
    const flying = drag?.mode === "fly" || pending;
    const toolShortcut = !flying && !drag && /^Key[QWER]$/.test(e.code);
    const guideShortcut = e.code === "KeyG" && (!drag || flying);
    if ((guideShortcut || toolShortcut) && !e.altKey && !e.repeat && !e.shiftKey &&
        !canvas.parentElement?.classList.contains("vp-immersive") && !document.querySelector(":popover-open")) {
      e.preventDefault();
      if (guideShortcut) useViewportTools.setState(s => ({ clean: !s.clean }));
      else useViewportTools.setState({ tool: "QWER".indexOf(e.code[3]), clean: false });
    } else if (flying && e.key === "Escape") {
      e.preventDefault();
      e.stopImmediatePropagation();
      finish();
    } else if (drag && e.key === "Escape") {
      e.preventDefault();
      e.stopImmediatePropagation();
      const { start, free } = drag;
      finish();
      apply(start, true);
      useViewState.setState({ free });
    } else if (flying) {
      boosted = e.shiftKey;
      if (!/^Key[WASDQE]$/.test(e.code)) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      keys.add(e.code);
      if (!frame && !pending) {
        last = performance.now();
        frame = requestAnimationFrame(tick);
      }
    } else if (!drag && !e.altKey && !e.shiftKey && !e.repeat && e.code === "KeyF") {
      const { bridge, selectedEntityId } = editor();
      if (selectedEntityId === null || !canvas.clientHeight || !canvas.clientWidth) return;
      e.preventDefault();
      bridge?.focusEntity?.(selectedEntityId, canvas.clientWidth / canvas.clientHeight);
    }
  }, { capture: true, signal });
  window.addEventListener("keyup", e => {
    boosted = e.shiftKey;
    keys.delete(e.code);
  }, { capture: true, signal });
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"] as const) {
    canvas.addEventListener(event, e => { if (drag?.pointerId === e.pointerId) finish(); }, { signal });
  }
  window.addEventListener("blur", finish, { signal });
  canvas.addEventListener("blur", finish, { signal });
  document.addEventListener("visibilitychange", finish, { signal });
  const unsubscribe = useEditorStore.subscribe((state, prev) => {
    const changed = state.projectEpoch !== prev.projectEpoch || state.snapshot.activeScene !== prev.snapshot.activeScene;
    if (changed || state.activeTabId !== prev.activeTabId || state.playStatus !== prev.playStatus || !enabled()) finish();
    if (changed) {
      useViewState.setState({ free: false });
      useViewportTools.setState({ projection: 0, preview: null });
    }
  });
  return () => { finish(); abort.abort(); unsubscribe(); };
}

function scaled(v: Vec, scalar: number): Vec {
  return [v[0] * scalar, v[1] * scalar, v[2] * scalar];
}
