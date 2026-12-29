import { create } from "zustand";
import type { EngineBridge } from "./engineBridge";
import type { ModelInspection } from "./types";

export type RigInfo = {
  root: number | null;
  parts: { id: number; name: string; mesh: number }[];
  joints: { id: number; name: string; parent: number | null }[];
};
type Point = [number, number] | null;
export type PoseFrame = {
  joints: Point[];
  trs: number[][] | null;
  grid: [Point, Point][];
  trail: Point[];
  keys: number[] | null;
  duration?: number | null;
  offset: number[];
};
export type SampleRequest = {
  time: number;
  clip: string | null;
  motion: boolean;
  follow: boolean;
  bones: boolean;
  selected: number | null;
  hidden: number[];
};
type Mode = "once" | "repeat" | "order" | "all";
type Clip = { uid: string; name: string; duration: number; tracks: number; keyframes: number };
type State = {
  tab: "clips" | "joints" | "parts" | null;
  jointFilter: string;
  owner: string;
  solo: string;
  info: RigInfo | null;
  frame: PoseFrame | null;
  clips: Clip[];
  list: Clip[];
  query: string;
  clip: string;
  playing: boolean;
  speed: number;
  time: number;
  mode: Mode;
  keys: number[];
  motion: boolean;
  follow: boolean;
  display: "mesh" | "bones" | "both";
  selected: number | null;
  names: boolean;
  hidden: number[];
  ready: boolean;
  loaded: string;
  error: string;
  pending: boolean;
};
function initial(): State {
  return {
    tab: null,
    jointFilter: "",
    owner: "",
    solo: "",
    info: null,
    frame: null,
    clips: [],
    list: [],
    query: "",
    clip: "",
    playing: false,
    speed: 1,
    time: 0,
    mode: "repeat",
    keys: [],
    motion: false,
    follow: false,
    display: "mesh",
    selected: null,
    names: false,
    hidden: [],
    ready: false,
    loaded: "",
    error: "",
    pending: false,
  };
}
export const useMotion = create<State>(() => initial());
const get = useMotion.getState;
export const change = useMotion.setState;
let generation = 0;
let request = 0;
let recoveryAttempted = false;
let bridge: EngineBridge | null = null;
let meshIds = new Map<string, number>();

export function resetMotion(owner = "") {
  generation++;
  request++;
  recoveryAttempted = false;
  bridge = null;
  meshIds.clear();
  change({ ...initial(), owner });
}

export function openEmbedded(solo: string, clip: string) {
  change({ solo, hidden: [] });
  if (clip) {
    change({ query: "", list: get().clips, tab: "clips" });
    choose(clip);
  }
}
function fail(e: unknown) {
  const s = get();
  const label = s.clips.find((c) => c.uid === s.clip)?.name;
  change({
    pending: false,
    playing: false,
    error: [label, (e as Error).message || String(e)].filter(Boolean).join(" · "),
  });
}
export async function attachMotion(engine: EngineBridge, model: ModelInspection, resume = false) {
  if (!engine.openRig || !engine.loadPreviewAsset || model.uid !== get().owner) return;
  const token = ++generation;
  request++;
  if (!resume) recoveryAttempted = false;
  if (model.binding_error) {
    fail(new Error("静态预览 · " + model.binding_error));
    return;
  }
  bridge = engine;
  const meshes = model.sub_assets
    .filter((s) => s.kind === "Mesh")
    .map((s) => [s.source_index, s.source_index === 0 ? model.uid : s.uid] as [number, string]);
  if (!meshes.some(([i]) => i === 0)) meshes.unshift([0, model.uid]);
  meshIds = new Map(model.sub_assets.filter((s) => s.kind === "Mesh").map((s) => [s.uid, s.source_index]));
  const clips = model.sub_assets
    .filter((s) => s.kind === "AnimationClip")
    .sort((a, b) => a.source_index - b.source_index)
    .map((s) => {
      const meta = model.info?.animations[s.source_index];
      return {
        uid: s.uid,
        name: meta?.name ?? s.sub_name,
        duration: meta?.duration ?? 0,
        tracks: meta?.tracks ?? 0,
        keyframes: meta?.keyframes ?? 0,
      };
    });
  change({ clips, list: clips, ready: false, pending: true, error: "" });
  try {
    await Promise.all(meshes.map(([, uid]) => engine.loadPreviewAsset!(uid)));
    if (token !== generation) return;
    const info = engine.openRig(meshes);
    change({ info, ready: true, pending: false, selected: info.root ?? info.joints[0]?.id ?? null });
    const state = get();
    if (state.clip) loadClip(state.clip, state.playing, resume ? state.time : 0);
  } catch (e) {
    if (token === generation) fail(e);
  }
}
export function nextClip(s: State) {
  const i = s.list.findIndex((c) => c.uid === s.clip);
  if (s.mode === "once" || i < 0) return;
  if (s.mode === "repeat") return s.list[i];
  return s.list[i + 1] ?? (s.mode === "all" ? s.list[0] : undefined);
}
export function prefetch() {
  const s = get();
  const next = nextClip(s);
  if (s.ready && s.playing && next && next.uid !== s.clip)
    void bridge?.loadPreviewAsset?.(next.uid).catch(() => {
      /* Surface the error only on selection. */
    });
}
export function choose(uid: string, play = true) {
  recoveryAttempted = false;
  loadClip(uid, play, 0);
}
function loadClip(uid: string, play: boolean, time: number) {
  const id = ++request;
  const keys = uid === get().clip ? get().keys : [];
  change({ clip: uid, playing: !!uid && play, time, error: "", keys, loaded: "", pending: !!uid });
  if (!uid || !get().ready || !bridge?.loadPreviewAsset) return;
  void bridge
    .loadPreviewAsset(uid)
    .then(() => {
      if (id !== request) return;
      change({ loaded: uid, pending: false });
      prefetch();
    })
    .catch((e) => {
      if (id === request) fail(e);
    });
}

// A forced unload or skeleton reimport can race a sample. Keep the last
// frame visible and allow one recovery until a new pose has been presented.
async function recoverSample(engine: EngineBridge, s: State, error: unknown) {
  const message = error instanceof Error ? error.message : String(error);
  const clipMissing = s.loaded && message.includes("片段尚未加载");
  const reopen = /模型尚未加载|模型骨架已更新|无预览模型/.test(message);
  if (recoveryAttempted || (!clipMissing && !reopen) || !engine.loadPreviewAsset) {
    fail(error);
    return;
  }
  recoveryAttempted = true;
  const id = ++request;
  change({ pending: true });
  try {
    if (clipMissing) {
      await engine.loadPreviewAsset(s.loaded);
      if (id === request) change({ pending: false });
    } else {
      const model = await engine.inspectModel(s.owner);
      if (id !== request) return;
      if (model.uid !== s.owner) throw new Error("模型已切换");
      await attachMotion(engine, model, true);
    }
  } catch (e) {
    if (id === request) fail(e);
  }
}
export function search(query: string) {
  const s = get();
  const list = s.clips.filter((c) => c.name.toLowerCase().includes(query.trim().toLowerCase()));
  change({ list, query });
  if (!list.some((c) => c.uid === s.clip) && (s.clip || !list.length)) choose(list[0]?.uid ?? "", false);
  else prefetch();
}
export function togglePlay() {
  const s = get();
  const clip = s.list.find((c) => c.uid === s.clip);
  if (!clip || s.error) choose(clip?.uid ?? s.list[0]?.uid ?? "");
  else {
    change({ playing: !s.playing, time: s.time >= clip.duration ? 0 : s.time });
    prefetch();
  }
}
export function step(forward: boolean) {
  const { keys, time } = get();
  let i = forward ? 0 : keys.length - 1;
  while (i >= 0 && i < keys.length && (forward ? keys[i] <= time + 1e-6 : keys[i] >= time - 1e-6))
    i += forward ? 1 : -1;
  change({ playing: false, time: keys[i] ?? time });
}

// A single clock owns both the visible pose and its inspection data.
export function tickMotion(dt: number) {
  const s = get();
  if (!s.ready || !bridge?.sampleRig || s.pending || s.error) return;
  const clip = s.list.find((c) => c.uid === s.loaded);
  let time = s.time;
  if (clip && s.playing) {
    time += dt * s.speed;
    if (time >= clip.duration) {
      const next = nextClip(s);
      if (!next || clip.duration <= 0) {
        time = clip.duration;
        change({ playing: false });
      } else if (next.uid === clip.uid) time %= clip.duration;
      else {
        choose(next.uid);
        return;
      }
    }
  }
  const hidden = s
    .info!.parts.filter(
      (p) => s.display === "bones" || s.hidden.includes(p.id) || (s.solo && meshIds.get(s.solo) !== p.mesh)
    )
    .map((p) => p.id);
  try {
    const frame = bridge.sampleRig({
      clip: s.loaded || null,
      time,
      hidden,
      motion: s.motion,
      follow: s.follow,
      bones: s.display !== "mesh",
      selected: s.selected,
    });
    recoveryAttempted = false;
    if (clip && frame.duration != null && frame.duration !== clip.duration) {
      const updated = { ...clip, duration: frame.duration };
      const refresh = (item: Clip) => item.uid === clip.uid ? updated : item;
      change({ clips: s.clips.map(refresh), list: s.list.map(refresh) });
    }
    change({ time, frame, keys: frame.keys ?? s.keys });
  } catch (e) {
    void recoverSample(bridge, s, e);
  }
}
