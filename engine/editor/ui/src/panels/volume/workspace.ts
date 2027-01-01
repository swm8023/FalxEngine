import { useEffect, useState } from "react";
import { create } from "zustand";
import { useEditorStore } from "@/core/editorStore";
import type { EngineBridge } from "@/core/engineBridge";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { isVolumeAsset, type FieldReference, type VolumeBridge, type VolumeCatalog,
  type VolumeKind, type VolumeDocument } from "@/core/volume";
import { documentUid, writeDrafts, type VolumeDraft } from "@/core/volumeAuthoring";

export const pages = { profile: "Profile 编辑器", timeline: "TOD 时间轴", debug: "Volume Debugger" };
type Page = keyof typeof pages;
interface Workspace {
  page: Page;
  uid: string;
  create?: { kind: VolumeKind; folder: string };
  drafts: Record<string, VolumeDraft>;
  busy: boolean;
  error: string;
  notice: string;
  revision: number;
  repair: FieldReference[];
}

const initial: Workspace = {
  page: "profile", uid: "", drafts: {}, busy: false, error: "", notice: "", revision: 0, repair: [],
};
export const useVolumeDesk = create<Workspace>(() => initial);
export const hasVolumeDrafts = (s: Workspace) => Object.keys(s.drafts).length !== 0;

export function showVolume(page: Page) {
  useVolumeDesk.setState({ page });
  const editor = useEditorStore.getState();
  if (editor.activeTabId.startsWith("animation:")) editor.activateTab("scene");
  useWorkbenchStore.getState().setBottomPanel("volume");
}

export function createVolume(kind: VolumeKind, folder: string) {
  useVolumeDesk.setState({ create: { kind, folder }, notice: "", error: "" });
  showVolume("profile");
}

export function useVolumeIntegration() {
  const request = useEditorStore(s => s.volumeOpenRequest);
  const epoch = useEditorStore(s => s.projectEpoch);
  useEffect(() => { useVolumeDesk.setState(initial, true); }, [epoch]);
  useEffect(() => {
    if (!request) return;
    useVolumeDesk.setState({ uid: request.uid, create: undefined, notice: "", error: "" });
    showVolume("profile");
  }, [request]);
}

export function stageVolume(edit: VolumeDraft["edit"], original?: VolumeDocument) {
  const uid = documentUid(edit);
  useVolumeDesk.setState(s => {
    if (s.busy) return s;
    return {
      uid, create: undefined, notice: "", error: "",
      drafts: { ...s.drafts, [uid]: { edit, original: s.drafts[uid]?.original ?? original } },
      repair: "definition" in edit.source ? [] : s.repair,
    };
  });
}

// Live drag preview (`commit=false` semantics): captures the pre-drag snapshot once so dragging
// sliders/colors updates live without accumulating history, and Escape restores pre-drag state.
const previewSnapshots = new Map<string, VolumeDraft | undefined>();

export function previewVolume(edit: VolumeDraft["edit"], original?: VolumeDocument) {
  const uid = documentUid(edit);
  useVolumeDesk.setState(s => {
    if (s.busy) return s;
    if (!previewSnapshots.has(uid)) {
      previewSnapshots.set(uid, s.drafts[uid] ? structuredClone(s.drafts[uid]) : undefined);
    }
    return {
      uid, create: undefined, notice: "", error: "",
      drafts: { ...s.drafts, [uid]: { edit, original: s.drafts[uid]?.original ?? original } },
      repair: "definition" in edit.source ? [] : s.repair,
    };
  });
}

export function commitVolumePreview(edit: VolumeDraft["edit"], original?: VolumeDocument) {
  const uid = documentUid(edit);
  previewSnapshots.delete(uid);
  stageVolume(edit, original);
}

export function cancelVolumePreview(uid: string) {
  if (!previewSnapshots.has(uid)) return;
  const previous = previewSnapshots.get(uid);
  previewSnapshots.delete(uid);
  useVolumeDesk.setState(s => {
    if (s.busy) return s;
    const nextDrafts = { ...s.drafts };
    if (previous) nextDrafts[uid] = previous;
    else delete nextDrafts[uid];
    return { drafts: nextDrafts, notice: "", error: "" };
  });
}

export function discardVolume(uid: string) {
  useVolumeDesk.setState(s => {
    const { [uid]: discarded, ...drafts } = s.drafts;
    return {
      uid: discarded.edit.create ? "" : uid, drafts, notice: "", error: "",
      repair: "definition" in discarded.edit.source ? [] : s.repair, revision: s.revision + 1,
    };
  });
}

export function refreshVolume() {
  useVolumeDesk.setState(s => ({ revision: s.revision + 1, notice: "", error: "" }));
}

export function useCatalog(api: VolumeBridge) {
  const revision = useVolumeDesk(s => s.revision);
  const map = useEditorStore(s => s.snapshot.activeScene);
  const signature = useEditorStore(s => s.snapshot.assets.filter(isVolumeAsset).map(a => a.uid + a.contentHash).join());
  const [catalog, setCatalog] = useState<VolumeCatalog>();
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true;
    setError("");
    void api.request({ op: "catalog" }).then(data => {
      if (live) setCatalog(data);
    }, e => { if (live) setError(String(e)); });
    return () => { live = false; };
  }, [api, map, revision, signature]);
  return { catalog, error };
}

// A single write covers all dependent drafts. Play can see this undoable
// revision without saving project files. A repair requires its own action.
export async function applyVolumeDrafts(options: { repair?: boolean; validate_only?: boolean } = {}) {
  const desk = useVolumeDesk.getState();
  const drafts = Object.values(desk.drafts);
  if (!drafts.length) return;
  const editor = useEditorStore.getState();
  const api = editor.bridge?.volume;
  if (desk.busy) throw Error("正在处理 Volume 草稿");
  if (!api || editor.playStatus !== "editing" || editor.isReadOnly) throw Error("需在可写的编辑模式下应用 Volume 草稿");
  useVolumeDesk.setState({ busy: true, notice: "", error: "" });
  try {
    const { definitions } = await api.request({ op: "catalog" });
    const result = await writeDrafts(api, drafts, definitions, options);
    if (result.needs_repair) {
      useVolumeDesk.setState({ repair: result.references });
      throw Error("定义变更影响已有引用，请核对下列来源并修复");
    }
    if (options.validate_only) {
      useVolumeDesk.setState({ notice: "校验通过，尚未应用" });
    } else {
      useVolumeDesk.setState(s => ({
        drafts: {}, repair: [], revision: s.revision + 1, notice: "已应用，可撤销。保存工程后写入磁盘。",
      }));
    }
  } catch (error) {
    useVolumeDesk.setState({ error: (error as Error).message });
    showVolume("profile");
    throw error;
  } finally {
    useVolumeDesk.setState({ busy: false });
  }
}

export async function saveWithVolumeDrafts(bridge: EngineBridge) {
  await applyVolumeDrafts();
  await bridge.saveProject();
  const desk = useVolumeDesk.getState();
  if (desk.uid && !hasVolumeDrafts(desk)) useVolumeDesk.setState({ notice: "工程已保存", error: "" });
}

export async function volumeAction(action: "apply" | "validate" | "repair" | "save" | "play") {
  try {
    const editor = useEditorStore.getState();
    if (action === "save" && editor.bridge) {
      await saveWithVolumeDrafts(editor.bridge);
      editor.syncFromBridge();
      return;
    }
    await applyVolumeDrafts({ validate_only: action === "validate", repair: action === "repair" });
    if (action === "play") await editor.startPlay();
  } catch (error) {
    useVolumeDesk.setState({ error: (error as Error).message });
    useConsoleStore.getState().push(String(error), "error");
  }
}
