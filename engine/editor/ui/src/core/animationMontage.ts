import { duration, unique, type Action, type GraphSource } from "./animationGraph.ts";

type Montage = Pick<GraphSource, "skeleton" | "clips" | "masks" | "slots" | "sockets"> & {
  format: "falx.montage/1"; action: Action;
};

export function segmentsOf(source: GraphSource, action: Action) {
  const order = [{ name: action.clip, clip: action.clip }, ...action.segments ?? []];
  let start = 0;
  return order.map(part => {
    const clip = source.clips.find(c => c.name === part.clip);
    const seconds = clip?.speed ? duration(clip) / Math.abs(clip.speed) : 0;
    const row = { ...part, start, seconds };
    start += seconds;
    return row;
  });
}

export function playbackTime(source: GraphSource, action: Action, section?: string) {
  const rows = segmentsOf(source, action);
  const total = rows.at(-1)!.start + rows.at(-1)!.seconds;
  if (!section) return total;
  const entry = action.sections.find(marker => marker.name === section);
  const clip = source.clips.find(c => c.name === action.clip);
  if (entry && clip?.speed) {
    const offset = clip.speed < 0 ? duration(clip) - entry.time : entry.time;
    return Math.max(0, total - offset / Math.abs(clip.speed));
  }
  return total - (rows.find(row => row.name === section)?.start ?? 0);
}

// Keep dependency order, including the source graph's bottom-to-top slot order.
function subset<T extends { name: string }>(items: T[], names: string[], label: string) {
  const remaining = new Set(names);
  const result = items.filter(item => remaining.delete(item.name));
  if (remaining.size) throw Error("缺少" + label + " · " + [...remaining].join("、"));
  return result;
}

export function exportMontage(source: GraphSource, index: number): Montage {
  const action = source.actions[index];
  if (!action || !source.skeleton) throw Error("请先指定骨架并选择动作");
  const clips = subset(source.clips, segmentsOf(source, action).map(row => row.clip), "片段");
  const slots = subset(source.slots, [action.slot, ...action.blocks], "动作槽");
  const masks = subset(source.masks, slots.flatMap(slot => slot.mask ? [slot.mask] : []), "遮罩");
  const sockets = subset(source.sockets, clips.flatMap(c => c.events.flatMap(e => e.socket ? [e.socket] : [])), "挂点");
  return structuredClone({ format: "falx.montage/1", skeleton: source.skeleton, action, clips, slots, masks, sockets });
}

function canonical(value: unknown): string {
  return JSON.stringify(value, (_, item) => item && typeof item === "object" && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item);
}

function merge<T extends { name: string }>(list: T[], additions: T[]) {
  for (const next of additions) {
    const existing = list.find(v => v.name === next.name);
    if (!existing) list.push(next);
    else if (canonical(next) !== canonical(existing)) throw Error("同名依赖内容不同，请先重命名 · " + next.name);
  }
}

// Work in isolation until the shared compiler accepts the complete candidate.
// A rejected file must not create a partial undo entry or change a live graph.
export function importMontage(source: GraphSource, text: string, validate: (graph: GraphSource) => void) {
  const file: Montage = JSON.parse(text);
  if (file?.format !== "falx.montage/1" || !file.action ||
      ![file.clips, file.slots, file.masks, file.sockets].every(Array.isArray)) throw Error("无法识别的蒙太奇文件");
  if (file.skeleton !== source.skeleton) throw Error("骨架不匹配，请在相同骨架的动画图中导入");
  const graph = structuredClone(source);
  const bundle = exportMontage({ ...graph, ...file, actions: [file.action] }, 0);
  merge(graph.clips, bundle.clips);
  merge(graph.sockets, bundle.sockets);
  merge(graph.masks, bundle.masks);
  merge(graph.slots, bundle.slots);
  bundle.action.name = unique(graph.actions, bundle.action.name);
  graph.actions.push(bundle.action);
  if (!graph.states.length) {
    const clip = bundle.action.clip;
    graph.initial = clip;
    graph.states.push({ name: clip, pose: { kind: "clip", clip } });
  }
  validate(graph);
  return graph;
}
