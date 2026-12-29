import { create } from "zustand";
import type { GraphSource } from "./animationGraph";
import type { EngineBridge } from "./engineBridge";

type Document = {
  source: GraphSource;
  saved?: GraphSource;
  path: string;
  undo: GraphSource[];
  redo: GraphSource[];
  group?: object;
  saving?: Promise<void>;
  error?: string;
};
type Documents = Record<string, Document>;
export const useGraphDocuments = create<Documents>(() => ({}));
export const graphTabUid = (id: string) => id.startsWith("animation:") ? id.slice("animation:".length) : "";
export const hasDrafts = (docs: Documents) => Object.values(docs).some(d => d.source !== d.saved || !!d.saving);
const { getState, setState } = useGraphDocuments;

export function openGraph(source: GraphSource, saved: boolean, path = "") {
  setState({ [source.uid]: { source, saved: saved ? source : undefined, path, undo: [], redo: [] } });
}

export function closeGraph(uid: string) {
  const docs = { ...getState() };
  delete docs[uid];
  setState(docs, true);
}

export type Edit = (modify: (draft: GraphSource) => void, group?: object) => void;
export function editGraph(uid: string, modify: (draft: GraphSource) => void, group?: object) {
  const doc = getState()[uid];
  if (!doc) return;
  const source = structuredClone(doc.source);
  modify(source);
  if (JSON.stringify(source) === JSON.stringify(doc.source)) return;
  // A pointer gesture (or one focused input) makes exactly one undo entry.
  const undo = group && group === doc.group ? doc.undo : [...doc.undo.slice(-79), doc.source];
  setState({ [uid]: { ...doc, source, undo, redo: [], group, error: undefined } });
}

export function graphHistory(uid: string, op: "undo" | "redo") {
  const doc = getState()[uid];
  const source = doc?.[op].at(-1);
  if (!source) return;
  const back = op === "undo" ? "redo" : "undo";
  setState({
    [uid]: {
      ...doc, source, [op]: doc[op].slice(0, -1), [back]: [...doc[back], doc.source],
      group: undefined, error: undefined,
    },
  });
}

export async function saveGraph(uid: string, bridge: EngineBridge) {
  const doc = getState()[uid];
  if (!doc) throw Error("动画图已关闭");
  if (doc.saving) return doc.saving;
  if (doc.saved === doc.source) return;
  if (bridge.isReadOnly || !bridge.saveAnimationGraph) throw Error("当前工程无法写入动画图");
  const saving = bridge.saveAnimationGraph(doc.source).then(path => {
    const current = getState()[uid];
    if (current?.saving === saving)
      setState({ [uid]: { ...current, path, saved: doc.source, saving: undefined } });
  }).catch(error => {
    const current = getState()[uid];
    if (current?.saving === saving)
      setState({ [uid]: { ...current, error: String(error), saving: undefined } });
    throw error;
  });
  setState({ [uid]: { ...doc, saving, error: undefined, group: undefined } });
  return saving;
}

export async function savePendingGraphs(bridge: EngineBridge) {
  for (const uid of Object.keys(getState())) await saveGraph(uid, bridge);
}
