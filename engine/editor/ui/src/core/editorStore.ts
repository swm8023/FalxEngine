import { openEmbedded, resetMotion } from "./motion";
import { isVolumeAsset } from "./volume";
import { appendClip, geometryUid, newGraph, type GraphSource } from "./animationGraph";
import { closeGraph, openGraph, useGraphDocuments } from "./animationDocuments";
import { create } from "zustand";
import type { EngineBridge } from "./engineBridge";
import {
  EMPTY_POST_PROCESS,
  type AssetRecord,
  type DebugViewMode,
  type EditorStateSnapshot,
  type EditorTab,
  type PlayStateSnapshot,
  type PlayStatus,
  type ShaderCompileError,
  type ShaderLibrarySchemaSnapshot,
} from "./types";
import { markPhase, useStreamProgressStore } from "./streamProgressStore";
import { useConsoleStore } from "./consoleStore";
import { confirmDialog } from "./dialogStore";
import { useWorkbenchStore } from "./workbenchStore";

import type {
  GizmoTarget,
  ViewportOverlayData,
} from "../panels/animation/ViewportGizmoOverlay";
import type { GizmoAxis, GizmoMode, Vec3 as GizmoVec3 } from "./gizmoMath";

export interface AnimationViewportBridge {
  uid: string;
  overlay: ViewportOverlayData | null;
  selectedTarget: GizmoTarget | null;
  hoveredBone: string | null;
  gizmoMode: GizmoMode;
  showBones: boolean;
  showMaskHeatmap: boolean;
  readOnly: boolean;
  livePie: boolean;
  onSelectTarget: (target: GizmoTarget | null) => void;
  onHoverBone: (bone: string | null) => void;
  onModeChange: (mode: GizmoMode) => void;
  onShowBonesChange: (show: boolean) => void;
  onShowMaskHeatmapChange: (show: boolean) => void;
  onTranslateDelta: (target: GizmoTarget, delta: GizmoVec3, gestureId: object) => void;
  onRotateDelta: (target: GizmoTarget, axis: GizmoAxis, angleRad: number, gestureId: object) => void;
}

interface EditorStoreState {
  bridge: EngineBridge | null;
  ready: boolean;
  bootError: string | null;
  isReadOnly: boolean;
  snapshot: EditorStateSnapshot;
  storageLabel: string;
  backendLabel: string;

  selectedEntityId: number | null;
  selectedAssetUid: string | null;
  tabs: EditorTab[];
  activeTabId: string;
  animationWide: boolean;
  animationViewport: AnimationViewportBridge | null;
  setAnimationViewport: (bridge: AnimationViewportBridge | null) => void;
  materialPreviewShape: "sphere" | "cube";

  currentFolder: string;
  emptyFolders: string[];
  revealAssetRequest: { uid: string; seq: number } | null;
  volumeOpenRequest: { uid: string; seq: number } | null;
  openVolumeAsset: (uid: string) => void;
  inspectorShowDescriptions: boolean;
  stateVersion: number;
  projectEpoch: number;

  playStatus: PlayStatus;
  playFault: string | null;
  playActiveScene: string | null;
  uiCapturedPointer: boolean;
  uiCapturedKeyboard: boolean;

  debugViewMode: DebugViewMode;
  shaderSchemas: ShaderLibrarySchemaSnapshot;
  shaderErrors: Record<string, ShaderCompileError>;

  setBridge: (bridge: EngineBridge) => void;
  markReady: (ready: boolean, bootError?: string | null) => void;
  syncFromBridge: () => void;
  refreshShaderSchemas: () => void;
  setDebugViewMode: (mode: DebugViewMode) => void;
  setShaderError: (err: ShaderCompileError) => void;
  clearShaderError: (uid: string) => void;

  startPlay: () => Promise<void>;
  togglePausePlay: () => void;
  stopPlay: () => void;
  pollPlayState: () => PlayStateSnapshot | null;

  selectEntity: (id: number | null) => void;
  selectAsset: (uid: string | null) => void;
  openAssetTab: (asset: AssetRecord) => void;
  newAnimationGraph: (asset?: AssetRecord) => void;
  showAnimationGraph: (source: GraphSource, asset?: AssetRecord) => void;
  activateTab: (id: string) => void;
  closeTab: (id: string) => Promise<void>;
  setMaterialPreviewShape: (shape: "sphere" | "cube") => void;

  setCurrentFolder: (folder: string) => void;
  addEmptyFolder: (folder: string) => void;
  revealAssetInBrowser: (uid: string) => void;
  setInspectorShowDescriptions: (show: boolean) => void;
  resetForRescan: () => void;
}

const EMPTY_SNAPSHOT: EditorStateSnapshot = {
  name: "FalxProject",
  dirty: false,
  undo: false,
  redo: false,
  activeScene: "",
  entryScene: "",
  lightingPath: "deferred",
  postProcess: EMPTY_POST_PROCESS,
  postProcessDefaults: EMPTY_POST_PROCESS,
  postProcessBypass: false,
  scene: null,
  assets: [],
  pendingWrites: [],
  pendingDeletes: [],
};

const MAIN_SCENE_TAB: EditorTab = {
  id: "scene",
  kind: "scene",
  label: "主场景",
  uid: "",
};

let openRequest = 0;
let startingPlay: AbortController | undefined;
export const useEditorStore = create<EditorStoreState>((set, get) => ({
  bridge: null,
  ready: false,
  bootError: null,
  isReadOnly: false,
  snapshot: EMPTY_SNAPSHOT,
  storageLabel: "连接后端…",
  backendLabel: "WebGPU",

  selectedEntityId: null,
  selectedAssetUid: null,
  tabs: [MAIN_SCENE_TAB],
  activeTabId: "scene",
  animationWide: true,
  animationViewport: null,
  setAnimationViewport: (animationViewport) => set({ animationViewport }),
  materialPreviewShape: "sphere",

  currentFolder: "/assets",
  emptyFolders: [],
  revealAssetRequest: null,
  volumeOpenRequest: null,
  openVolumeAsset: uid => set(s => ({
    selectedEntityId: null, selectedAssetUid: uid,
    volumeOpenRequest: { uid, seq: (s.volumeOpenRequest?.seq ?? 0) + 1 },
  })),
  inspectorShowDescriptions: false,
  stateVersion: 0,
  projectEpoch: 1,

  playStatus: "editing",
  playFault: null,
  playActiveScene: null,
  uiCapturedPointer: false,
  uiCapturedKeyboard: false,

  debugViewMode: "lit",
  shaderSchemas: { blob_count: 0, shaders: [] },
  shaderErrors: {},

  setBridge: (bridge) =>
    set({
      bridge,
      storageLabel: bridge.storageLabel,
      backendLabel: bridge.backendLabel,
      isReadOnly: bridge.isReadOnly,
    }),

  markReady: (ready, bootError = null) => {
    if (bootError) {
      const { phases } = useStreamProgressStore.getState();
      for (const key of ["project", "engine", "scene"] as const) {
        if (phases[key]?.status === "active") markPhase(key, "failed", bootError);
      }
    }
    set({ ready, bootError });
  },

  refreshShaderSchemas: () => {
    const bridge = get().bridge;
    if (!bridge) return;
    try {
      const schemas = bridge.getShaderSchemas();
      set({ shaderSchemas: schemas });
    } catch {
      // Ignore transient errors before shaders are installed.
    }
  },

  setDebugViewMode: (mode) => {
    const bridge = get().bridge;
    if (!bridge) return;
    try {
      bridge.setDebugViewMode(mode);
      set({ debugViewMode: mode });
    } catch (err) {
      useConsoleStore.getState().push(`切换调试视图失败: ${(err as Error).message}`, "error");
    }
  },

  setShaderError: (err) =>
    set((s) => ({
      shaderErrors: { ...s.shaderErrors, [err.uid]: err },
    })),

  clearShaderError: (uid) =>
    set((s) => {
      if (!(uid in s.shaderErrors)) return s;
      const next = { ...s.shaderErrors };
      delete next[uid];
      return { shaderErrors: next };
    }),

  syncFromBridge: () => {
    const bridge = get().bridge;
    if (!bridge) return;
    const snapshot = bridge.getState();
    set((s) => {
      const entityExists =
        s.selectedEntityId !== null &&
        (!!bridge.maps || (snapshot.scene?.entities || []).some((e) => e.id === s.selectedEntityId));
      const assetExists =
        s.selectedAssetUid !== null &&
        snapshot.assets.some((a) => a.uid === s.selectedAssetUid);
      return {
        snapshot,
        storageLabel: bridge.storageLabel,
        backendLabel: bridge.backendLabel,
        isReadOnly: bridge.isReadOnly,
        selectedEntityId: entityExists ? s.selectedEntityId : null,
        selectedAssetUid: assetExists ? s.selectedAssetUid : null,
        stateVersion: s.stateVersion + 1,
      };
    });
  },

  startPlay: async () => {
    const { bridge, activeTabId } = get();
    if (!bridge || get().playStatus !== "editing") return;
    if (activeTabId !== "scene") {
      get().activateTab("scene");
    }
    // A preview requested before Play must not activate after the session starts.
    openRequest++;
    if (useStreamProgressStore.getState().phases.switch?.status === "active") markPhase("switch", "stopped");
    markPhase("play", "active", "读取入口与玩法模块");
    const controller = new AbortController();
    startingPlay = controller;
    set({ playStatus: "starting", playFault: null });
    try {
      await bridge.playStart(controller.signal);
      if (controller.signal.aborted || bridge !== get().bridge) return;
      markPhase("play", "done");
      markPhase("frame", "active");
      set({
        playStatus: "playing",
        playFault: null,
        playActiveScene: get().snapshot.activeScene,
        uiCapturedPointer: false,
        uiCapturedKeyboard: false,
      });
      useConsoleStore.getState().push("进入 Play Mode（WORLD_PLAY 独立运行，Shift+Esc 退出）", "info");
    } catch (err) {
      if (controller.signal.aborted || bridge !== get().bridge) return;
      markPhase("play", "failed", (err as Error).message);
      set({ playStatus: "editing", playActiveScene: null });
      useConsoleStore.getState().push(`启动 Play Mode 失败: ${(err as Error).message}`, "error");
    } finally {
      if (startingPlay === controller) startingPlay = undefined;
    }
  },

  togglePausePlay: () => {
    const { bridge, playStatus } = get();
    if (!bridge || (playStatus !== "playing" && playStatus !== "paused")) return;
    const nextPaused = playStatus === "playing";
    try {
      bridge.playPause(nextPaused);
      set({ playStatus: nextPaused ? "paused" : "playing" });
    } catch (err) {
      useConsoleStore.getState().push(`切换暂停失败: ${(err as Error).message}`, "error");
    }
  },

  stopPlay: () => {
    const { bridge, playStatus } = get();
    if (!bridge || playStatus === "editing") return;
    markPhase("play", "stopped");
    if (useStreamProgressStore.getState().phases.switch?.status === "active") markPhase("switch", "stopped");
    if (playStatus === "starting") {
      startingPlay?.abort();
      set({ playStatus: "editing", playActiveScene: null });
      return;
    }
    try {
      bridge.playStop();
      markPhase("frame", "active");
    } catch (err) {
      useConsoleStore.getState().push(`停止 Play Mode 失败: ${(err as Error).message}`, "error");
    }
    set({
      playStatus: "editing",
      playFault: null,
      playActiveScene: null,
      uiCapturedPointer: false,
      uiCapturedKeyboard: false,
    });
    get().syncFromBridge();
    useConsoleStore.getState().push("已退出 Play Mode，恢复编辑场景", "info");
  },

  pollPlayState: () => {
    const { bridge, playStatus } = get();
    if (!bridge || playStatus === "editing" || playStatus === "starting") return null;
    try {
      const ps = bridge.getPlayState();
      const consoleStore = useConsoleStore.getState();
      for (const line of ps.newLogs) {
        consoleStore.push(`[Play] ${line}`, "info");
      }
      for (const err of ps.newErrors) {
        consoleStore.push(err, "error");
      }
      if (ps.stopRequested || !ps.active) {
        get().stopPlay();
        return ps;
      }
      const lastSwitch = useStreamProgressStore.getState().phases.switch;
      if (ps.pendingScene) {
        if (lastSwitch?.status !== "active" || lastSwitch.detail !== ps.pendingScene) {
          markPhase("switch", "active", ps.pendingScene);
        }
      } else if (ps.activeScene && ps.activeScene !== get().playActiveScene) {
        markPhase("switch", "done", ps.activeScene);
        markPhase("frame", "active");
      } else if (lastSwitch?.status === "active") {
        const error = ps.fault || ps.newErrors.at(-1);
        markPhase("switch", error ? "failed" : "stopped", error || lastSwitch.detail);
      }
      set({
        playStatus: ps.status,
        playFault: ps.fault,
        playActiveScene: ps.activeScene,
        uiCapturedPointer: ps.uiCapturedPointer,
        uiCapturedKeyboard: ps.uiCapturedKeyboard,
      });
      return ps;
    } catch {
      // Ignore transient poll errors during teardown.
      return null;
    }
  },

  selectEntity: (id) => {
    get().bridge?.maps?.select(id === null ? "" : String(id));
    set({ selectedEntityId: id, selectedAssetUid: null });
  },
  selectAsset: (uid) => set({ selectedAssetUid: uid, selectedEntityId: null }),

  newAnimationGraph: async (asset) => {
    const { bridge, isReadOnly, playStatus } = get();
    if (!bridge?.animationGraph || isReadOnly || playStatus !== "editing") {
      useConsoleStore.getState().push("请在可写工程的编辑模式下新建动画图", "warn");
      return;
    }
    const request = ++openRequest;
    try {
      const source = newGraph();
      if (asset) {
        await bridge.readAssetDocument?.(asset.uid);
        if (request !== openRequest || bridge !== get().bridge) return;
        get().syncFromBridge();
        const owner = asset.kind === "Mesh" ? asset : get().snapshot.assets.find(
          a => a.sourceFile === asset.sourceFile && a.kind === "Mesh" && !a.subName
        );
        if (owner) {
          const model = await bridge.inspectModel(owner.uid);
          if (request !== openRequest || bridge !== get().bridge) return;
          source.skeleton = geometryUid(model.sub_assets, asset.uid);
          const clip = asset.kind === "Mesh" ? model.animations[0] : model.animations.find(c => c[1] === asset.uid);
          if (clip) appendClip(source, clip[1], clip[0], clip[2]);
        }
        if (asset.kind === "AnimationClip" && !source.clips.length)
          appendClip(source, asset.uid, asset.subName || asset.packagePath.split("/").at(-1)!, 1);
      }
      get().showAnimationGraph(source);
    } catch (err) {
      useConsoleStore.getState().push("无法新建动画图 · " + String(err), "error");
    }
  },

  showAnimationGraph: (source, asset) => {
    const { uid } = source;
    const id = "animation:" + uid;
    if (!useGraphDocuments.getState()[uid]) openGraph(source, !!asset, asset?.sourceFile);
    const shortName = asset?.packagePath.split("/").at(-1) || uid.slice(0, 8);
    const tab: EditorTab = { id, uid, kind: "animation", label: "动画图 · " + shortName, packagePath: asset?.packagePath };
    set(s => ({
      tabs: s.tabs.some(t => t.id === id) ? s.tabs : [...s.tabs, tab],
      selectedEntityId: null, selectedAssetUid: asset?.uid ?? null,
    }));
    if (useWorkbenchStore.getState().bottomMaximized) useWorkbenchStore.setState({ bottomMaximized: false });
    get().activateTab(id);
  },

  openAssetTab: async (asset) => {
    const bridge = get().bridge;
    if (!bridge) return;
    const request = ++openRequest;
    if (isVolumeAsset(asset)) {
      get().openVolumeAsset(asset.uid);
      return;
    }
    if (useStreamProgressStore.getState().phases.switch?.status === "active") markPhase("switch", "stopped");
    if (asset.kind === "Scene") markPhase("switch", "active", asset.packagePath);
    if (bridge.readAssetDocument && !asset.builtin && !(bridge.maps && asset.kind === "Scene")) {
      try {
        await bridge.readAssetDocument(asset.uid);
        if (request !== openRequest || bridge !== get().bridge) return;
        get().syncFromBridge();
      } catch (err) {
        if (request !== openRequest) return;
        if (asset.kind === "Scene") markPhase("switch", "failed", (err as Error).message);
        useConsoleStore.getState().push((err as Error).message, "error");
        return;
      }
    }
    if (asset.kind === "AnimationGraph") {
      try {
        if (!bridge.animationGraph) throw Error("当前后端不支持动画图");
        const source = useGraphDocuments.getState()[asset.uid]?.source ??
          bridge.animationGraph({ op: "read", uid: asset.uid });
        if (source.uid !== asset.uid) throw Error("动画图与资产 UID 不匹配");
        get().showAnimationGraph(source, asset);
      } catch (err) {
        useConsoleStore.getState().push("打开动画图失败 · " + String(err), "error");
      }
      return;
    }
    const embedded = asset.subName && (asset.kind === "AnimationClip" || asset.kind === "Mesh");
    const owner = embedded && get().snapshot.assets.find(
      (a) => a.kind === "Mesh" && !a.subName && a.sourceFile === asset.sourceFile
    );
    if (owner) {
      if (get().activeTabId !== "model:" + owner.uid) await get().openAssetTab(owner);
      if (get().activeTabId !== "model:" + owner.uid) return;
      openEmbedded(asset.kind === "Mesh" ? asset.uid : "", asset.kind === "AnimationClip" ? asset.uid : "");
      set({ selectedAssetUid: asset.uid });
      return;
    }
    if (asset.kind === "Mesh" && get().activeTabId === "model:" + asset.uid) {
      openEmbedded("", "");
      set({ selectedAssetUid: asset.uid });
      return;
    }
    if (asset.kind === "Scene") {
      try {
        await bridge.switchScene(asset.uid);
        markPhase("switch", "done", asset.packagePath);
        markPhase("frame", "active");
        get().activateTab("scene");
        set({ selectedEntityId: null, selectedAssetUid: null });
        get().syncFromBridge();
      } catch (err) {
        markPhase("switch", "failed", (err as Error).message);
        useConsoleStore.getState().push((err as Error).message, "error");
      }
      return;
    }
    const map: Record<string, "texture" | "model" | "material" | "ui"> = {
      Texture: "texture",
      UiLayout: "ui",
      Mesh: "model",
      Material: "material",
    };
    const kind = map[asset.kind];
    if (!kind) {
      set({ selectedAssetUid: asset.uid, selectedEntityId: null });
      return;
    }
    const id = `${kind}:${asset.uid}`;
    const shortName = asset.packagePath.split("/").at(-1) || asset.uid;
    const prefix = kind === "ui" ? "UI" : kind === "texture" ? "贴图" : kind === "model" ? "模型" : "材质";
    set((s) => {
      const exists = s.tabs.some((t) => t.id === id);
      return {
        tabs: exists
          ? s.tabs
          : [...s.tabs, { id, kind, label: `${prefix}: ${shortName}`, uid: asset.uid, packagePath: asset.packagePath }],
        selectedAssetUid: asset.uid,
        selectedEntityId: kind === "ui" ? s.selectedEntityId : null,
      };
    });
    const wb = useWorkbenchStore.getState();
    if (!wb.focusMode && (!wb.rightOpen || wb.rightPanel !== "inspector")) {
      wb.setRegionOpen("right", true);
    }
    get().activateTab(id);
  },

  activateTab: (id) => {
    const s = get();
    const tab = s.tabs.find((t) => t.id === id) || MAIN_SCENE_TAB;
    const preservePie =
      s.playStatus !== "editing" && (tab.kind === "scene" || tab.kind === "animation");
    if (s.playStatus !== "editing" && !preservePie) {
      get().stopPlay();
    }
    if ((tab.kind === "model" || tab.kind === "animation") && s.activeTabId === id) return;
    resetMotion(tab.kind === "model" ? tab.uid : "");
    set({
      activeTabId: tab.id,
      animationViewport: tab.kind === "animation" ? s.animationViewport : null,
    });
    const bridge = s.bridge;
    if (!bridge || preservePie) return;
    try {
      if (tab.kind === "scene" || tab.kind === "animation") {
        bridge.activatePreview("scene");
      } else if (tab.kind === "ui") {
        bridge.activatePreview("ui", tab.uid);
      } else if (tab.kind === "model") {
        bridge.activatePreview("model", tab.uid, "sphere", "");
      } else if (tab.kind === "material") {
        bridge.activatePreview("material", tab.uid, s.materialPreviewShape, "");
      }
    } catch (err) {
      if (tab.kind === "ui") {
        set({ activeTabId: "scene" });
        bridge.activatePreview("scene");
      }
      useConsoleStore.getState().push(`打开标签页失败: ${(err as Error).message}`, "error");
    }
  },

  closeTab: async (id) => {
    if (id === "scene") return;
    const tab = get().tabs.find(t => t.id === id);
    if (tab?.kind === "animation") {
      const doc = useGraphDocuments.getState()[tab.uid];
      if (doc?.saving) return;
      if (doc && doc.source !== doc.saved) {
        const ok = await confirmDialog({
          title: "放弃未保存修改",
          message: "放弃这张动画图的未保存修改并关闭？",
          confirmLabel: "放弃并关闭",
          cancelLabel: "取消",
          danger: true,
        });
        if (!ok) return;
        if (useGraphDocuments.getState()[tab.uid]?.saving) return;
      }
      closeGraph(tab.uid);
    }
    const wasActive = get().activeTabId === id;
    set((s) => ({ tabs: s.tabs.filter((t) => t.id !== id) }));
    if (wasActive) get().activateTab("scene");
  },

  setMaterialPreviewShape: (shape) => {
    set({ materialPreviewShape: shape });
    const s = get();
    const tab = s.tabs.find((t) => t.id === s.activeTabId);
    if (tab?.kind === "material" && s.bridge) {
      try {
        s.bridge.activatePreview("material", tab.uid, shape, "");
      } catch (err) {
        useConsoleStore.getState().push((err as Error).message, "error");
      }
    }
  },

  setCurrentFolder: (folder) => set({ currentFolder: folder }),
  addEmptyFolder: (folder) =>
    set((s) => ({
      emptyFolders: s.emptyFolders.includes(folder) ? s.emptyFolders : [...s.emptyFolders, folder],
      currentFolder: folder,
    })),

  revealAssetInBrowser: (uid) => {
    const asset = get().snapshot.assets.find((a) => a.uid === uid);
    if (!asset || asset.builtin) return;
    const owner = asset.subName
      ? get().snapshot.assets.find((a) => !a.subName && a.sourceFile === asset.sourceFile)
      : asset;
    const path = (owner ?? asset).packagePath;
    const segs = path.split("/").slice(1, -1);
    const folder = segs.length ? "/" + segs.join("/") : "/assets";
    const wb = useWorkbenchStore.getState();
    wb.setBottomPanel("browser");
    set((s) => ({
      currentFolder: folder,
      revealAssetRequest: { uid: asset.uid, seq: (s.revealAssetRequest?.seq ?? 0) + 1 },
    }));
  },

  setInspectorShowDescriptions: (show) => set({ inspectorShowDescriptions: show }),

  resetForRescan: () => {
    useGraphDocuments.setState({}, true);
    if (get().playStatus !== "editing") {
      get().stopPlay();
    }
    set((s) => ({
      selectedEntityId: null,
      selectedAssetUid: null,
      tabs: [MAIN_SCENE_TAB],
      activeTabId: "scene",
      currentFolder: "/assets",
      emptyFolders: [],
      projectEpoch: s.projectEpoch + 1,
      volumeOpenRequest: null,
    }));
    get().activateTab("scene");
    get().syncFromBridge();
    const bridge = get().bridge;
    if (bridge) void bridge.compileProjectShaders();
  },
}));
