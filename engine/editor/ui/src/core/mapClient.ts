import type { BootstrapResponse, RuntimeHandle } from "./projectStorage";
import { WorldHierarchy, focusPose, type Page, type IndexRow, type LiveRow } from "./worldHierarchy.ts";
import type { ComponentValue, MeshProjection, SceneEntity, SunCascadeState, SunCascades } from "./types";

type Vector = [number, number, number];
export interface Selected {
  row: LiveRow;
  source_map?: string;
  components?: Record<string, ComponentValue>;
  transform?: { translation: Vector; rotation: Vector; scale: Vector };
  visible: boolean | null;
  mesh_renderer: MeshProjection | null;
  physics_wire?: string | null;
}
interface RequestSpec { path: string; method: string; body?: unknown }
interface Ticket extends RequestSpec { ticket: number }
interface Status {
  dirty: boolean; undo: boolean; redo: boolean; map: string; revision: string; play: boolean; awaiting: number;
  sunCascades?: SunCascadeState;
}

class HttpError extends Error {
  status = 0;
}

// Replay only reads and the idempotent Cook check. PUT has its own frozen
// ticket and needs an explicit retry after an ambiguous network failure.
export async function requestMap(spec: RequestSpec, signal: AbortSignal, report: (msg: string) => void) {
  for (let attempt = 0; ; attempt++) {
    signal.throwIfAborted();
    const timer = AbortSignal.timeout(spec.method === "GET" ? 30000 : 120000);
    try {
      const response = await fetch(spec.path, {
        signal: AbortSignal.any([signal, timer]), credentials: "same-origin", cache: "no-store",
        method: spec.method, headers: spec.method === "GET" ? {} : { "Content-Type": "application/json" },
        body: spec.method === "GET" ? undefined : JSON.stringify(spec.body),
      });
      if (!response.ok) {
        const error = new HttpError("HTTP " + response.status + " " + (await response.text()).slice(0, 1024));
        error.status = response.status;
        throw error;
      }
      return new Uint8Array(await response.arrayBuffer());
    } catch (error) {
      signal.throwIfAborted();
      if (attempt >= 3 || spec.method === "PUT" ||
          !(timer.aborted || error instanceof TypeError ||
            error instanceof HttpError && [408,429,500,502,503,504].includes(error.status))) throw error;
      report(spec.path + " 重试 " + (attempt + 1) + "/3");
      await new Promise(resolve => setTimeout(resolve, 500 << attempt));
    }
  }
}

export class MapClient {
  readonly tree = new WorldHierarchy();
  private engine: RuntimeHandle;
  private report: (message: string) => void;
  private transport = new AbortController();
  private subscription?: AbortController;
  private loadingIndex = false;
  private busy = false;
  private pending = 0;
  private tick?: ReturnType<typeof setInterval>;
  private listeners = new Set<() => void>();
  private revision = 0;
  private inspector = 0;
  private tools = 0;
  private focusKey = "";
  private hierarchy = 0;
  private projection = "";
  private lastSample = 0;
  private playing = false;
  private info: BootstrapResponse;
  private failed: Ticket[] = [];
  error = "";
  selected?: Selected;
  /** Project only the inspected entity, never the whole map or a second scene. */
  get selectedEntity(): SceneEntity | undefined {
    const selected = this.selected;
    const { row, transform, components } = selected ?? {};
    if (!row || !components || !transform || row.path?.length !== 1 ||
        this.tree.selected?.live?.entity !== row.entity) return undefined;
    const component = <K extends keyof SceneEntity>(key: K) =>
      (components["falx." + key] ?? null) as SceneEntity[K];
    return {
      id: row.path[0], name: row.name, order: row.order, parent: Number(components["falx.hierarchy"]?.parent) || null,
      position: transform.translation, rotation: transform.rotation, scale: transform.scale, visible: row.visible !== false,
      mesh_renderer: component("mesh_renderer"), light: component("light"), camera: component("camera"),
      environment: component("environment"), animator: component("animator"), components,
    };
  }
  cells: Record<string,number> = {};
  readonly pins = new Set<string>();
  map: string;
  constructor(engine: RuntimeHandle, info: BootstrapResponse, report: (message: string) => void) {
    this.engine = engine;
    this.report = report;
    this.info = info;
    this.map = info.editor_startup_scene || info.entry_scene;
  }
  listen = (callback: () => void) => {
    this.listeners.add(callback);
    return () => { this.listeners.delete(callback); };
  };
  snapshot = () => this.revision;
  notify() {
    this.revision++;
    this.listeners.forEach(cb => cb());
  }
  private fail(error: unknown) {
    if (this.error === String(error)) return;
    this.error = String(error);
    this.report(this.error);
    this.notify();
  }
  private read<T>() { return JSON.parse(this.engine.decoder.decode(this.engine.output())) as T; }
  command<T>(op: string, fields: object = {}): T {
    this.engine.input(JSON.stringify({ op, ...fields }));
    this.engine.call("editor_map_command");
    return this.read<T>();
  }
  status() { return this.command<Status>("status"); }

  rebase(revision: string) {
    if (this.status().revision !== revision) this.command("rebase", { revision });
    this.info.revision = revision;
  }

  attachedSession() {
    if (this.transport.signal.aborted) return undefined;
    try { return this.status(); }
    catch (error) {
      // A native host may have a live graphics surface but no mounted document.
      const message = error instanceof Error ? error.message : String(error);
      if (message === "no Map session" || (this.busy && message === "Map is not ready")) return undefined;
      throw error;
    }
  }

  setSunCascades(token: string, value: SunCascades) {
    if (this.transport.signal.aborted || this.playing || this.info.read_only)
      throw new Error("当前地图不可编辑级联阴影");
    this.command("set_sun_cascades", { token, value });
  }

  // Watch only while the settings panel is mounted. A draw can finish
  // without an editor mutation (first frame, shader reload, atlas fallback).
  watchSunCascades(previous: SunCascadeState, sync: () => void, report: (message: string) => void) {
    const { signal } = this.transport;
    if (signal.aborted) return;
    const stop = () => {
      clearInterval(timer);
      signal.removeEventListener("abort", stop);
    };
    const check = () => {
      if (this.busy || this.playing || signal.aborted) return;
      try {
        const next = this.attachedSession()?.sunCascades;
        if (!next) stop();
        if (!next || next.token !== previous.token || next.activeCount !== previous.activeCount ||
            next.writable !== previous.writable) sync();
      } catch (error) {
        stop();
        report(error instanceof Error ? error.message : String(error));
      }
    };
    const timer = setInterval(check, 500);
    signal.addEventListener("abort", stop, { once: true });
    check();
    return stop;
  }

  async open(uid = this.map, initial = true, data = this.info) {
    if (this.busy || this.playing) throw new Error("请先结束当前地图操作");
    if (!initial && this.status().dirty) throw new Error("切换关卡前请先保存或撤销当前地图修改");
    const state = initial && this.engine.attached ? this.attachedSession() : undefined;
    if (state) {
      this.map = state.map;
      this.playing = state.play;
    } else {
      const settingsChanged = data !== this.info;
      const { files, registry, behavior_schemas } = data;
      this.engine.input(JSON.stringify({
        project_id: data.project_id, revision: data.revision,
        editor_startup_scene: uid, read_only: data.read_only,
        settings: initial || settingsChanged ? { files, registry, behavior_schemas } : undefined,
      }));
      this.engine.call("editor_map_open");
      this.info = data;
      if (settingsChanged && !initial) {
        // A full project refresh retires resident Volume payloads. Drop
        // in-flight requests from the preceding revision before mounting.
        this.engine.call("editor_pending_scene_deps", true);
        this.engine.assetStream.sync?.(true, []);
      }
      this.map = uid;
      this.pins.clear();
      this.tree.select("", 1);
      this.tree.select("", 4);
      this.focusKey = "";
      this.resetTransport();
      await this.drain(this.transport.signal);
      this.status();
      this.engine.call("editor_pending_scene_deps");
      this.engine.assetStream.sync?.(initial, []);
    }
    this.subscribe();
    this.tick ??= setInterval(() => this.pump(), 65);
  }
  private resetTransport() {
    this.transport.abort();
    this.transport = new AbortController();
    this.failed = [];
    this.error = "";
    this.disconnect();
  }
  dispose() {
    clearInterval(this.tick);
    this.transport.abort();
    this.disconnect();
  }
  private async deliver(ticket: Ticket, signal: AbortSignal) {
    const bytes = await requestMap(ticket, signal, this.report);
    signal.throwIfAborted();
    this.engine.input(bytes);
    this.engine.call("editor_map_reply", ticket.ticket, 200);
  }
  private async drain(signal: AbortSignal) {
    this.busy = true;
    try {
      for (;;) {
        signal.throwIfAborted();
        const ticket = this.command<Ticket | null>("next");
        if (!ticket) break;
        await this.deliver(ticket, signal);
      }
    } finally { this.busy = false; }
  }
  private pump() {
    if (this.busy) return;
    const signal = this.transport.signal;
    try {
      while (this.pending < 6 && !this.failed.length) {
        const ticket = this.command<Ticket | null>("next");
        if (!ticket) break;
        this.pending++;
        void this.deliver(ticket, signal).catch(e => {
          if (signal.aborted || String(e).includes("late Map response")) return;
          this.failed.push(ticket);
          this.fail(ticket.path + " · " + e);
        }).finally(() => this.pending--);
      }
      this.poll();
    } catch (e) { this.fail(e); }
  }
  retry() {
    const failed = this.failed;
    this.error = "";
    this.failed = [];
    for (const ticket of failed) {
      const signal = this.transport.signal;
      void this.deliver(ticket, signal).catch(e => {
        if (!signal.aborted) { this.failed.push(ticket); this.fail(e); }
      });
    }
    this.notify();
    this.pump();
  }
  async startPlay(signal: AbortSignal) {
    this.disconnect();
    try {
      await this.drain(AbortSignal.any([signal, this.transport.signal]));
      if (!this.status().play) throw new Error("运行地图未就绪");
      this.playing = true;
    } catch (e) {
      if (!this.transport.signal.aborted) this.engine.call("editor_play_stop");
      throw e;
    } finally { if (!this.transport.signal.aborted) this.subscribe(); }
  }
  stopPlay() {
    this.disconnect();
    this.engine.call("editor_play_stop");
    this.playing = false;
    this.subscribe();
  }
  async save() {
    if (this.playing || this.busy || this.info.read_only) throw new Error("当前地图不可写");
    if (!this.status().dirty) return;
    const ticket = this.command<RequestSpec & { ticket: string }>("save");
    const signal = this.transport.signal;
    this.busy = true;
    let written = false;
    try {
      const bytes = await requestMap(ticket, signal, this.report);
      written = true;
      signal.throwIfAborted();
      const reply = JSON.parse(this.engine.decoder.decode(bytes));
      this.command("saved", { reply });
      await this.drain(signal);
      this.info.revision = reply.revision;
    } catch (e) {
      if (!written && !signal.aborted && e instanceof HttpError && e.status < 500)
        this.command("rejected", { ticket: ticket.ticket });
      throw e;
    } finally { this.busy = false; this.refresh(); }
  }
  watch(kind: "hierarchy" | "inspector" | "tools") {
    this[kind]++;
    this.subscribe();
    return () => {
      this[kind]--;
      this.subscribe();
    };
  }
  private disconnect() {
    this.subscription?.abort();
    this.subscription = undefined;
    this.loadingIndex = false;
    const since = this.tree.cursor;
    if (since) {
      try { this.command("hierarchy", { subscribe:false, since }); }
      catch (error) { if (!this.transport.signal.aborted) this.report(String(error)); }
    }
    this.tree.unsubscribe();
    this.selected = undefined;
    this.projection = "";
  }
  private get needsSelection() { return this.inspector > 0 || this.tools > 0 && !this.playing; }
  private subscribe() {
    if (!this.hierarchy && !(this.needsSelection && this.tree.hasSelection(this.playing ? 4 : 1))) {
      this.disconnect();
      return;
    }
    if (!this.subscription) {
      this.subscription = new AbortController();
      this.tree.subscribe(this.playing ? 4 : 1);
    }
    this.refresh();
  }
  private async index(signal: AbortSignal) {
    this.loadingIndex = true;
    try {
      const map = this.map;
      const spec = this.command<RequestSpec & { version: string }>("index", { map });
      const bytes = await requestMap(spec, signal, this.report);
      if (signal.aborted || this.tree.cursor?.version !== spec.version) return;
      this.engine.input(bytes);
      this.engine.call("editor_map_index", map, spec.version);
      const data = this.read<{ rows: IndexRow[]; cells: Record<string, number> }>();
      this.cells = data.cells;
      this.tree.index(spec.version, data.rows);
      if (this.focusKey) {
        const target = this.focusKey;
        this.focusKey = "";
        if (this.tree.selected?.key === target) this.focus(target);
      }
      this.notify();
    } catch (error) { if (!signal.aborted) this.fail(error); }
    finally { if (!signal.aborted) this.loadingIndex = false; }
  }
  refresh() {
    this.lastSample = 0;
    try { this.poll(); } catch (error) { this.fail(error); }
  }
  private poll() {
    if (!this.subscription || this.busy) return;
    const page = this.command<Page>("hierarchy", { subscribe:true, since:this.tree.cursor });
    let changed = this.tree.apply(page);
    if ((this.hierarchy || this.focusKey) && !this.playing && !this.tree.indexed && !this.loadingIndex && !this.error && this.tree.cursor)
      void this.index(this.subscription.signal);
    const entity = this.tree.selected?.live?.entity;
    if (this.needsSelection && entity && this.tree.cursor) {
      const now = performance.now();
      if (changed || !this.lastSample || now - this.lastSample > 200) {
        this.lastSample = now;
        this.engine.input(JSON.stringify({ op:"selected", cursor:this.tree.cursor, entity }));
        this.engine.call("editor_map_command");
        const raw = this.engine.decoder.decode(this.engine.output());
        if (raw !== this.projection) {
          this.projection = raw;
          this.selected = JSON.parse(raw);
          changed = true;
        }
      }
    } else if (this.selected) {
      this.selected = undefined;
      this.projection = "";
      changed = true;
    }
    if (changed) this.notify();
  }
  select(key: string) {
    this.focusKey = "";
    this.tree.select(key, this.playing ? 4 : 1);
    this.lastSample = 0;
    this.subscribe();
    this.notify();
  }
  focusAfterOpen(key: string) {
    if (this.tree.indexed) this.focus(key);
    else {
      this.focusKey = key;
      this.refresh();
    }
  }
  focus(key: string) {
    if (this.playing) return;
    const node = this.tree.get(key);
    if (!node?.bounds) return;
    const camera = this.engine.camera();
    const { eye, target } = focusPose(node.bounds, camera.eye, camera.lookAt);
    this.engine.call("editor_navigate", ...eye, ...target, true);
  }
  edit(key: string, value: object) {
    const path = this.tree.selected?.live?.path;
    if (path?.length !== 1 || this.playing || this.info.read_only) throw new Error("当前对象不可写");
    this.command("component", { path, key, value });
    this.refresh();
  }
}
