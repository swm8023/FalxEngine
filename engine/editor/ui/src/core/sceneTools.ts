import type { EngineBridge } from "./engineBridge";
import { useEditorStore } from "./editorStore";
import { useConsoleStore } from "./consoleStore";
import { useViewState } from "./navigation";
import { useViewportTools, type PoseEdit } from "./viewportTools";
import {
  Screen,
  type Vec,
  type Point,
  type Basis,
  unit,
  plus,
  mul,
  inverse,
  dot,
  parentBasis,
  rotation,
  apply,
  basisOf,
  tuple,
  rotated,
  preservePivot,
} from "./viewportMath";
import {
  drawAxes,
  drawBakedLightGuide,
  drawBounds,
  drawGrid,
  drawGuide,
  drawGizmo,
  type Gizmo,
  type Handle,
} from "./viewportDraw";
import type { SceneEntity } from "./types";
import { volumeGesture } from "./volumeScene";
import { resizeVolume, type VolumeHandle } from "./sceneTools/volumeGuide";
import { readVolumeOverlay, drawVolumeOverlay, type VolumeOverlay } from "./sceneTools/volumeOverlay";
import { COLLIDER, MOTOR, localBounds } from "./physicsScene";
import { drawPhysicsGuide, physicsGesture, physicsGuide, type PhysicsHandle } from "./sceneTools/physicsGuide";
import { wireReader } from "./sceneTools/physicsDebug";

const tools = useViewportTools.getState;
const editor = useEditorStore.getState;
const report = (e: unknown) => useConsoleStore.getState().push(String(e), "error");
const distance = (a: Point, b: Point) => Math.hypot(a[0] - b[0], a[1] - b[1]);
const same = (a: Float32Array | undefined, b: Float32Array) =>
  a?.length === b.length && b.every((v, i) => a[i] === v);

interface Drag {
  start: Point;
  pointer: number;
  item: SceneEntity;
  gizmo: Gizmo;
  screen: Screen;
  handle: Handle;
  parent: Basis;
  dirs: Vec[];
  edit: PoseEdit;
  tangent: Point;
}

function hit(g: Gizmo | null, p: Point, tool: number): Handle | null {
  if (!g) return null;
  if (tool !== 2 && distance(p, g.origin) < 8) return { index: 3, points: [g.origin], axis: [0, 0, 0], pixels: 1 };
  let best = 7,
    found: Handle | null = null;
  for (const h of g.handles)
    for (let i = 1; i < h.points.length; i++) {
      const [x, y] = h.points[i - 1],
        dx = h.points[i][0] - x,
        dy = h.points[i][1] - y;
      const t = Math.max(0, Math.min(1, ((p[0] - x) * dx + (p[1] - y) * dy) / (dx * dx + dy * dy || 1)));
      const d = distance(p, [x + dx * t, y + dy * t]);
      if (d < best) {
        best = d;
        found = h;
      }
    }
  return found;
}
function tangent(h: Handle, p: Point): Point {
  const ring = h.points;
  if (ring.length === 1) return [1, 0];
  let i = 0;
  for (let j = 1; j < ring.length - 1; j++) if (distance(p, ring[j]) < distance(p, ring[i])) i = j;
  const a = ring.length === 2 ? ring[0] : ring[i === 0 ? ring.length - 2 : i - 1],
    b = ring[i + 1];
  const len = distance(a, b) || 1;
  return [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
}

// All deltas refer to the original pose, so toggling snap or precision never accumulates rounding.
function transform(d: Drag, p: Point, fine: boolean): PoseEdit {
  const t = tools(),
    h = d.handle,
    g = d.gizmo,
    e = d.item;
  const x = (p[0] - d.start[0]) * (fine ? 0.1 : 1),
    y = (p[1] - d.start[1]) * (fine ? 0.1 : 1);
  const delta = x * d.tangent[0] + y * d.tangent[1];
  const snap = (v: number, k: number) => (t.snap && !fine ? Math.round(v / k) * k : v);
  const out: PoseEdit = { id: e.id, position: e.position, rotation: e.rotation, scale: e.scale };
  if (t.tool === 1) {
    const world =
      h.index === 3
        ? plus(mul(d.screen.right, snap(x * g.pixel, t.moveStep)), d.screen.up, snap(-y * g.pixel, t.moveStep))
        : mul(
            h.axis,
            snap(
              (delta * g.pixel) / Math.max(0.1, Math.hypot(dot(h.axis, d.screen.right), dot(h.axis, d.screen.up))),
              t.moveStep
            )
          );
    out.position = plus(e.position, inverse(d.parent, world));
  } else if (t.tool === 2) {
    const degrees = snap(((delta / h.pixels) * 180) / Math.PI, t.angleStep);
    if (degrees) out.rotation = rotated(e, d.parent, h.axis, (degrees * Math.PI) / 180);
  } else {
    const factor = Math.max(0.001, 1 + snap((h.index === 3 ? x - y : delta) / 90, t.scaleStep));
    // Scene TRS cannot encode shear. Project world scale onto the three authored axes.
    out.scale = e.scale.map((s, i) => {
      const k =
        h.index === 3
          ? factor
          : t.local
          ? i === h.index
            ? factor
            : 1
          : 1 + (factor - 1) * dot(d.dirs[i], h.axis) ** 2;
      return Math.sign(s) * Math.max(0.00011, Math.abs(s * k));
    }) as Vec;
  }
  if (t.tool !== 1 && t.center) out.position = preservePivot(e, out, g.center);
  return out;
}

function previewCamera(d: Drag): SceneEntity {
  const { item, edit, parent } = d,
    camera = item.camera!;
  const eye = plus(camera.eye, apply(parent, plus(edit.position, item.position, -1)));
  const direction = plus(camera.look_at, camera.eye, -1);
  const local = inverse(rotation(item.rotation), inverse(parent, direction));
  const next = unit(apply(parent, apply(rotation(edit.rotation), local)));
  return { ...item, camera: { ...camera, eye, look_at: plus(eye, next, Math.hypot(...direction)) } };
}

export function bindSceneTools(canvas: HTMLCanvasElement, layer: HTMLCanvasElement, bridge: EngineBridge) {
  if (!bridge.geometry || !bridge.pick) return;
  const getGeometry = bridge.geometry.bind(bridge);
  const ctx = layer.getContext("2d")!;
  const abort = new AbortController(),
    signal = abort.signal;
  let screen: Screen, selected: SceneEntity | undefined, matrix: Float32Array;
  let gizmo: Gizmo | null = null,
    drag: Drag | null = null;
  let hover = 0,
    handle: number | null = null,
    frame = 0,
    lastPick = 0,
    pointer: Point | null = null;
  let start: Point | null = null;
  let overlay: VolumeOverlay | undefined, volumeDue = 0;
  let sizes: VolumeHandle[] = [];
  let physics: PhysicsHandle[] = [];
  let resizing: ({ pointer: number; start: Point; id: number } & (
    | { kind: "volume"; handle: VolumeHandle; initial: VolumeOverlay; gesture: ReturnType<typeof volumeGesture> }
    | { kind: "physics"; gesture: ReturnType<typeof physicsGesture> }
  )) | null = null;
  let committing = false;
  const canResize = () => !committing && !tools().clean && !tools().tool &&
    !editor().isReadOnly && editor().playStatus === "editing";
  const sizeAt = (p: Point) => canResize() && sizes.find(h => distance(h.point, p) <= 8);
  const physicsAt = (p: Point) => canResize() && physics.find(h => distance(h.point, p) <= 8);
  const markers = new Map<number, Point>();
  const aspect = () => canvas.clientWidth / Math.max(1, canvas.clientHeight);
  const point = (e: PointerEvent): Point => {
    const box = canvas.getBoundingClientRect();
    return [e.clientX - box.left, e.clientY - box.top];
  };
  const immersive = () => canvas.parentElement?.classList.contains("vp-immersive");
  const active = () =>
    !useViewState.getState().flying &&
    !immersive() &&
    editor().activeTabId === "scene" &&
    editor().ready;
  const canDrop = (ev: DragEvent) => !!bridge.maps && active() && !editor().isReadOnly &&
    editor().playStatus === "editing" && ev.dataTransfer?.types.includes("application/x-falx-asset");
  canvas.addEventListener("dragover", ev => {
    if (canDrop(ev)) ev.preventDefault();
  }, {signal});
  canvas.addEventListener("drop", async ev => {
    const maps = bridge.maps;
    if (!maps || !canDrop(ev)) return;
    ev.preventDefault();
    const map = maps.map;
    const stale = () => signal.aborted || maps.map !== map || !active() ||
      editor().playStatus !== "editing" || editor().isReadOnly;
    try {
      const asset = JSON.parse(ev.dataTransfer!.getData("application/x-falx-asset"));
      const rect = canvas.getBoundingClientRect();
      const x = 2 * (ev.clientX - rect.left) / rect.width - 1;
      const y = 1 - 2 * (ev.clientY - rect.top) / rect.height;
      if (asset.kind === "Mesh") {
        const vp = getGeometry(0, aspect());
        if (vp.length < 16) return;
        const inverse = DOMMatrix.fromFloat32Array(vp.slice(0,16)).inverse();
        const unproject = (depth: number): Vec => {
          const p = inverse.transformPoint(new DOMPoint(x, y, depth, 1));
          return [p.x/p.w, p.y/p.w, p.z/p.w];
        };
        const start = unproject(0);
        const ray = unit(plus(unproject(0.5), start, -1));
        const t = -start[1]/ray[1];
        const position = plus(start, ray, t > 0 && Number.isFinite(t) ? t : 5);
        if (!position.every(Number.isFinite)) throw Error("无法计算模型落点");
        await bridge.readAssetDocument?.(asset.uid);
        if (stale()) return;
        const id = maps.command<number>("place_mesh", {uid:asset.uid, position});
        maps.refresh();
        editor().selectEntity(id);
      } else if (asset.kind === "Material") {
        const id = await bridge.pick!(x, y, aspect());
        if (!id || stale()) return;
        bridge.setEntityMaterial(id, 0, asset.uid);
      } else return;
      editor().syncFromBridge();
    } catch (error) { report(error); }
  }, {signal});
  let hoverVersion = 0;
  let clickVersion = 0;
  const query = (p: Point) => {
    if (!tools().clean) for (const [id, m] of markers) if (distance(p, m) <= 11) return id;
    return bridge.pick!((p[0] * 2) / canvas.clientWidth - 1, 1 - (p[1] * 2) / canvas.clientHeight, aspect());
  };

  // Keep at most the selected and hovered silhouettes. Moving views use cheap world bounds.
  const outlines = new Map<number, { matrix: Float32Array; due: number; lines?: Float32Array }>();
  let redraw = true,
    lastView: Float32Array | undefined,
    lastSelected: Float32Array | undefined;
  let lastWidth = 0,
    lastHeight = 0,
    lastHover: Float32Array | undefined;
  function highlight(id: number, m: Float32Array, color: string, now: number) {
    if (!m[41]) return;
    let cache = outlines.get(id);
    if (!cache || !same(cache.matrix, m)) {
      cache = { matrix: m, due: now + 85 };
      outlines.set(id, cache);
    }
    if (!cache.lines && now >= cache.due && !drag)
      cache.lines = bridge.outline?.(id, aspect(), screen.width, screen.height) ?? new Float32Array();
    const lines = cache.lines;
    ctx.beginPath();
    if (lines?.length) {
      for (let j = 0; j + 3 < lines.length; j += 4) {
        ctx.moveTo((1 + lines[j]) * screen.width * 0.5, (1 - lines[j + 1]) * screen.height * 0.5);
        ctx.lineTo((1 + lines[j + 2]) * screen.width * 0.5, (1 - lines[j + 3]) * screen.height * 0.5);
      }
    } else drawBounds(ctx, screen, m);
    ctx.strokeStyle = color;
    ctx.lineWidth = id === selected?.id ? 1.8 : 1.25;
    ctx.stroke();
  }
  function render(now: number) {
    const state = editor(),
      t = tools();
    const w = canvas.clientWidth,
      h = canvas.clientHeight,
      dpr = devicePixelRatio;
    if (!w || !h || immersive() || state.activeTabId !== "scene") return;
    let changed = redraw;
    if (lastWidth !== w || lastHeight !== h || layer.width !== Math.round(w * dpr)) {
      layer.width = Math.round(w * dpr);
      layer.height = Math.round(h * dpr);
      lastWidth = w;
      lastHeight = h;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      outlines.clear();
      changed = true;
    }
    const fly = useViewState.getState().flying;
    if (!fly && pointer && !drag && !resizing && now - lastPick >= 55) {
      const next = query(pointer);
      const version = ++hoverVersion;
      if (typeof next === "number") {
        if (hover !== next) { hover = next; changed = true; }
      } else {
        void next.then((id) => {
          if (signal.aborted || version !== hoverVersion || w !== canvas.clientWidth ||
              h !== canvas.clientHeight || !active() || drag || resizing) return;
          if (hover !== id) { hover = id; refresh(); }
        }).catch(report);
      }
      pointer = null;
      lastPick = now;
    }
    const id = state.selectedEntityId ?? 0;
    const view = getGeometry(0, w / h);
    const data = id ? getGeometry(id, w / h) : view;
    const hovered = hover && hover !== id ? getGeometry(hover, w / h) : undefined;
    if (hovered && !same(lastHover, hovered)) changed = true;
    lastHover = hovered;
    for (const [key, value] of outlines) {
      if (key !== id && key !== hover) outlines.delete(key);
      else if (!value.lines && value.due <= now && !drag) changed = true;
    }
    const resample = !t.clean && !!overlay && now >= volumeDue;
    if (!changed && !resample && same(lastView, view) && same(lastSelected, data)) return;
    lastView = view;
    lastSelected = data;
    redraw = false;
    ctx.clearRect(0, 0, w, h);
    markers.clear();
    sizes = [];
    physics = [];
    gizmo = null;
    if (!view.length) return;
    // Keep the configured guides visible while the camera owns input.
    if (t.clean) outlines.clear();
    else {
      screen = new Screen(view, w, h);
      const entities = state.snapshot.scene?.entities ?? [];
      selected = drag?.item.camera ? previewCamera(drag) : entities.find((e) => e.id === id);
      if (bridge.maps && !drag) {
        const current = bridge.maps.selectedEntity;
        selected = current?.id === id ? current : undefined;
      }
      matrix = data;
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      if (t.grid) drawGrid(ctx, screen, t.projection);
      if (t.outline) {
        if (selected?.mesh_renderer) highlight(id, data, "#58abff", now);
        if (hovered && (bridge.maps || entities.find((e) => e.id === hover)?.mesh_renderer))
          highlight(hover, hovered, "#b9dfff", now);
      } else outlines.clear();
      const occluder = selected?.components?.["falx.baked_light_occluder"];
      if (state.playStatus === "editing" && t.lights && data[41] && occluder)
        drawBakedLightGuide(ctx, screen, data, occluder);
      if (bridge.volume && state.playStatus === "editing") {
        const row = bridge.maps?.selected;
        const path = row ? row.row.path : selected && [selected.id];
        const components = row ? row.components : selected?.components;
        if (!components || !path) overlay = undefined;
        else if (!overlay || resample || resizing || drag || !volumeDue) {
          volumeDue = now + 250;
          try {
            overlay = readVolumeOverlay(bridge.volume, path, components);
          } catch (e) {
            overlay = undefined;
            report(e);
          }
        }
        if (overlay) sizes = drawVolumeOverlay(ctx, screen, overlay,
          !!selected && !t.tool && !state.isReadOnly && selected.id === overlay.geometry?.path[0] && path?.length === 1);
      }
      if (selected?.visible && data.length >= 32 && state.playStatus === "editing") {
        const key = selected.components?.[MOTOR] ? MOTOR : COLLIDER;
        const component = selected.components?.[key];
        if (component) {
          const row = bridge.maps?.selected;
          const bounds = selected.components?.["falx.collision_source"]?.mesh
            ? undefined : row?.mesh_renderer?.model ?? localBounds(data);
          const edges = row?.physics_wire && bridge.maps
            ? wireReader(bridge.maps)(row.row.entity, row.physics_wire) : undefined;
          const guide = physicsGuide(key, component, data.subarray(16, 32), bounds, edges);
          if (guide) physics.push(...drawPhysicsGuide(ctx, screen, guide, true, canResize()));
        }
      }
      for (const entity of entities) {
        if (!((entity.light && t.lights) || (entity.camera && t.cameras))) continue;
        const m = entity.id === id ? data : getGeometry(entity.id, w / h);
        if (!m[41]) continue;
        const at = drawGuide(
          ctx,
          screen,
          entity.id === id && selected ? selected : entity,
          m,
          entity.id === id || entity.id === hover
        );
        if (at) markers.set(entity.id, at);
      }
      if (t.tool && selected && data[41] && !state.isReadOnly)
        gizmo = drawGizmo(ctx, screen, data, selected, t.tool, t.local, t.center, drag?.handle.index ?? handle);
      if (t.axes) drawAxes(ctx, screen);
    }
  }
  const refresh = () => {
    redraw = true;
  };
  function loop(now: number) {
    try {
      render(now);
    } catch (error) {
      report(error);
      return;
    }
    frame = requestAnimationFrame(loop);
  }

  function preview(e: PoseEdit) {
    bridge.previewTransform?.(e.id, e.position, e.rotation, e.scale);
  }
  function finish(commit: boolean, restore = true) {
    start = null;
    if (resizing) {
      const d = resizing;
      resizing = null;
      if (canvas.hasPointerCapture(d.pointer)) canvas.releasePointerCapture(d.pointer);
      canvas.style.cursor = "";
      if (restore) {
        if (d.kind === "physics") {
          try {
            d.gesture.finish(commit);
            editor().syncFromBridge();
          } catch (error) { report(error); }
          refresh();
          return;
        }
        committing = true;
        void d.gesture.finish(commit).catch(report).finally(() => {
          committing = false;
          volumeDue = 0;
          refresh();
        });
      }
      return;
    }
    const d = drag;
    if (!d) return;
    drag = null;
    if (canvas.hasPointerCapture(d.pointer)) canvas.releasePointerCapture(d.pointer);
    try {
      const { item: e, edit: v } = d;
      const changed = (["position", "rotation", "scale"] as const).some((k) =>
        v[k].some((n, i) => Math.abs(n - e[k][i]) > 1e-7)
      );
      if (commit && changed) {
        bridge.setTransform(e.id, v.position, v.rotation, v.scale);
        editor().syncFromBridge();
      } else if (restore && bridge.maps) bridge.maps.command("cancel");
      else if (restore) preview(e);
    } catch (err) {
      report(err);
      try {
        preview(d.item);
      } catch (error) {
        report(error);
      }
    } finally {
      useViewportTools.setState({ preview: null });
      canvas.style.cursor = "";
    }
  }
  canvas.addEventListener(
    "pointerdown",
    (e) => {
      if (!active() || e.button !== 0 || e.altKey || e.pointerType !== "mouse" || e.buttons !== 1) return;
      const p = point(e);
      ++clickVersion;
      start = p;
      const shape = physicsAt(p);
      if (shape && selected && editor().selectedEntityId === selected.id) {
        resizing = { kind: "physics", pointer: e.pointerId, start: p, id: selected.id,
          gesture: physicsGesture(bridge, selected.id, shape) };
        canvas.setPointerCapture(e.pointerId);
        canvas.style.cursor = "grabbing";
        pointer = null;
        e.preventDefault();
        return;
      }
      const size = sizeAt(p);
      if (size && overlay?.geometry && bridge.volume && editor().selectedEntityId === overlay.geometry.path[0]) {
        resizing = { kind: "volume", id: overlay.geometry.path[0], pointer: e.pointerId, start: p,
          handle: size, initial: overlay, gesture: volumeGesture(bridge.volume) };
        canvas.setPointerCapture(e.pointerId);
        canvas.style.cursor = "grabbing";
        pointer = null;
        e.preventDefault();
        return;
      }
      const h = hit(gizmo, p, tools().tool);
      if (!h || !gizmo || !selected || tools().clean) return;
      const basis = basisOf(matrix);
      drag = {
        item: selected,
        start: p,
        pointer: e.pointerId,
        gizmo,
        handle: h,
        edit: selected,
        screen,
        tangent: tangent(h, p),
        parent: parentBasis(basis, selected),
        dirs: basis.map(unit),
      };
      useViewportTools.setState({ preview: selected });
      canvas.setPointerCapture(e.pointerId);
      e.preventDefault();
    },
    { signal }
  );
  canvas.addEventListener(
    "pointermove",
    (e) => {
      if (!active()) return;
      const p = point(e);
      if (resizing) {
        const d = resizing;
        if (d.pointer !== e.pointerId) return;
        if (d.kind === "physics") {
          const k = e.shiftKey ? 0.1 : 1;
          try {
            d.gesture.preview([(p[0] - d.start[0]) * k, (p[1] - d.start[1]) * k],
              tools().snap && !e.shiftKey ? tools().moveStep : 0);
            refresh();
          } catch (error) {
            report(error);
            finish(false);
          }
          return;
        }
        const [dx, dy] = d.handle.delta;
        const metres = ((p[0] - d.start[0]) * dx + (p[1] - d.start[1]) * dy) * (e.shiftKey ? .1 : 1);
        const edit = resizeVolume(d.initial.geometry!, d.initial.local, d.handle, metres);
        void d.gesture.preview(edit).catch(err => {
          report(err);
          if (resizing === d) finish(false);
        });
        refresh();
        return;
      }
      if (drag) {
        if (drag.pointer !== e.pointerId) return;
        try {
          drag.edit = transform(drag, p, e.shiftKey);
          preview(drag.edit);
          useViewportTools.setState({ preview: drag.edit });
        } catch (err) {
          report(err);
          finish(false);
        }
        return;
      }
      if (start && distance(start, p) > 4) start = null;
      if (e.buttons || e.pointerType !== "mouse") return;
      const index = hit(gizmo, p, tools().tool)?.index ?? null;
      if (index !== handle) {
        handle = index;
        hover = 0;
        refresh();
      }
      const grab = handle !== null || physicsAt(p) || sizeAt(p);
      canvas.style.cursor = grab ? "grab" : "";
      pointer = grab || tools().clean ? null : p;
    },
    { signal }
  );
  canvas.addEventListener(
    "pointerup",
    (e) => {
      if (drag?.pointer === e.pointerId || resizing?.pointer === e.pointerId) {
        finish(true);
        return;
      }
      if (start && active() && e.button === 0 && distance(start, point(e)) <= 4) {
        const next = query(point(e));
        if (typeof next === "number") editor().selectEntity(next || null);
        else {
          const version = ++clickVersion, width = canvas.clientWidth, height = canvas.clientHeight;
          const scene = editor().snapshot.activeScene;
          void next.then((id) => {
            if (!signal.aborted && active() && version === clickVersion && scene === editor().snapshot.activeScene &&
                width === canvas.clientWidth && height === canvas.clientHeight) editor().selectEntity(id || null);
          }).catch(report);
        }
      }
      start = null;
    },
    { signal }
  );
  canvas.addEventListener(
    "pointerleave",
    () => {
      start = null;
      pointer = null;
      ++hoverVersion;
      hover = 0;
      handle = null;
      canvas.style.cursor = "";
      refresh();
    },
    { signal }
  );
  for (const event of ["pointercancel", "lostpointercapture", "blur"] as const)
    canvas.addEventListener(event, () => finish(false), { signal });
  window.addEventListener("blur", () => finish(false), { signal });
  window.addEventListener(
    "keydown",
    (e) => {
      if (!drag && !resizing) return;
      if (e.key === "Escape") finish(false);
      if (e.key !== "Shift") {
        e.preventDefault();
        e.stopImmediatePropagation();
      }
    },
    { capture: true, signal }
  );
  const offMap = bridge.maps?.listen(() => { volumeDue = 0; refresh(); });
  const offSelection = bridge.maps?.watch("tools");
  const offTools = useViewportTools.subscribe(refresh);
  const offView = useViewState.subscribe((state) => {
    pointer = null;
    hover = 0;
    if (state.flying) {
      if (resizing) finish(false);
      start = null;
      handle = null;
      canvas.style.cursor = "";
    }
    refresh();
  });
  const offEditor = useEditorStore.subscribe((next, prev) => {
    const replaced =
      next.projectEpoch !== prev.projectEpoch || next.snapshot.activeScene !== prev.snapshot.activeScene;
    if (drag && (replaced || next.activeTabId !== prev.activeTabId || next.selectedEntityId !== drag.item.id))
      finish(false, !replaced);
    if (resizing && (replaced || next.activeTabId !== prev.activeTabId || next.playStatus !== "editing" ||
      next.selectedEntityId !== resizing.id || next.isReadOnly))
      finish(false, !replaced);
    if (next.snapshot !== prev.snapshot || next.selectedEntityId !== prev.selectedEntityId) volumeDue = 0;
    if (next.snapshot !== prev.snapshot) outlines.clear();
    refresh();
  });
  frame = requestAnimationFrame(loop);
  return () => {
    abort.abort();
    cancelAnimationFrame(frame);
    offMap?.();
    offSelection?.();
    offTools();
    offView();
    offEditor();
    finish(false);
    canvas.style.cursor = "";
  };
}
