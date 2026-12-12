import { create } from "zustand";
import type { EngineBridge } from "./engineBridge";
import { EMPTY_POST_PROCESS, type AssetRecord, type EditorStateSnapshot, type EditorTab } from "./types";
import { useConsoleStore } from "./consoleStore";
import { useWorkbenchStore } from "./workbenchStore";

interface EditorStoreState {
  bridge: EngineBridge | null;
  ready: boolean;
  bootError: string | null;
  loadingProject: string | null;
  snapshot: EditorStateSnapshot;
  storageLabel: string;
  backendLabel: string;

  selectedEntityId: number | null;
  selectedAssetUid: string | null;
  tabs: EditorTab[];
  activeTabId: string;
  materialPreviewShape: "sphere" | "cube";
  modelPreviewAnimUid: string;

  currentFolder: string;
  emptyFolders: string[];
  stateVersion: number;
  projectEpoch: number;

  // Dialog states
  newProjectDialogOpen: boolean;
  httpDialogOpen: boolean;

  setBridge: (bridge: EngineBridge) => void;
  markReady: (ready: boolean, bootError?: string | null) => void;
  syncFromBridge: () => void;

  selectEntity: (id: number | null) => void;
  selectAsset: (uid: string | null) => void;
  openAssetTab: (asset: AssetRecord) => void;
  activateTab: (id: string) => void;
  closeTab: (id: string) => void;
  setMaterialPreviewShape: (shape: "sphere" | "cube") => void;
  setModelPreviewAnimUid: (animUid: string) => void;

  setCurrentFolder: (folder: string) => void;
  addEmptyFolder: (folder: string) => void;
  resetForNewProject: () => void;

  setNewProjectDialogOpen: (open: boolean) => void;
  setHttpDialogOpen: (open: boolean) => void;
}

const EMPTY_SNAPSHOT: EditorStateSnapshot = {
  name: "MyGame",
  dirty: false,
  undo: false,
  redo: false,
  activeScene: "",
  entryScene: "",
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

export const useEditorStore = create<EditorStoreState>((set, get) => ({
  bridge: null,
  ready: false,
  bootError: null,
  loadingProject: null,
  snapshot: EMPTY_SNAPSHOT,
  storageLabel: "OPFS / 内存",
  backendLabel: "WebGPU",

  selectedEntityId: null,
  selectedAssetUid: null,
  tabs: [MAIN_SCENE_TAB],
  activeTabId: "scene",
  materialPreviewShape: "sphere",
  modelPreviewAnimUid: "",

  currentFolder: "/assets",
  emptyFolders: [],
  stateVersion: 0,
  projectEpoch: 1,

  newProjectDialogOpen: false,
  httpDialogOpen: false,

  setBridge: (bridge) =>
    set({
      bridge,
      storageLabel: bridge.storageLabel,
      backendLabel: bridge.backendLabel,
    }),

  markReady: (ready, bootError = null) => set({ ready, bootError }),

  syncFromBridge: () => {
    const bridge = get().bridge;
    if (!bridge) return;
    const snapshot = bridge.getState();
    set((s) => {
      const entityExists =
        s.selectedEntityId !== null &&
        (snapshot.scene?.entities || []).some((e) => e.id === s.selectedEntityId);
      const assetExists =
        s.selectedAssetUid !== null &&
        snapshot.assets.some((a) => a.uid === s.selectedAssetUid);
      return {
        snapshot,
        storageLabel: bridge.storageLabel,
        backendLabel: bridge.backendLabel,
        selectedEntityId: entityExists ? s.selectedEntityId : null,
        selectedAssetUid: assetExists ? s.selectedAssetUid : null,
        stateVersion: s.stateVersion + 1,
      };
    });
  },

  selectEntity: (id) => set({ selectedEntityId: id, selectedAssetUid: null }),
  selectAsset: (uid) => set({ selectedAssetUid: uid, selectedEntityId: null }),

  openAssetTab: (asset) => {
    const bridge = get().bridge;
    if (!bridge) return;
    if (asset.kind === "Scene") {
      try {
        bridge.switchScene(asset.uid);
        get().activateTab("scene");
        set({ selectedEntityId: null, selectedAssetUid: null });
        get().syncFromBridge();
      } catch (err) {
        useConsoleStore.getState().push((err as Error).message, "error");
      }
      return;
    }
    const map: Record<string, "texture" | "model" | "material"> = {
      Texture: "texture",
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
    const prefix = kind === "texture" ? "贴图" : kind === "model" ? "模型" : "材质";
    set((s) => {
      const exists = s.tabs.some((t) => t.id === id);
      return {
        tabs: exists
          ? s.tabs
          : [...s.tabs, { id, kind, label: `${prefix}: ${shortName}`, uid: asset.uid, packagePath: asset.packagePath }],
        selectedAssetUid: asset.uid,
        selectedEntityId: null,
      };
    });
    // Ensure right inspector is open so asset editor properties are immediately visible
    const wb = useWorkbenchStore.getState();
    if (!wb.focusMode && (!wb.rightOpen || wb.rightPanel !== "inspector")) {
      wb.setRegionOpen("right", true);
    }
    get().activateTab(id);
  },

  activateTab: (id) => {
    const s = get();
    const tab = s.tabs.find((t) => t.id === id) || MAIN_SCENE_TAB;
    set({ activeTabId: tab.id, modelPreviewAnimUid: "" });
    const bridge = s.bridge;
    if (!bridge) return;
    try {
      if (tab.kind === "scene") {
        bridge.activatePreview("scene");
      } else if (tab.kind === "model") {
        bridge.activatePreview("model", tab.uid, "sphere", "");
      } else if (tab.kind === "material") {
        bridge.activatePreview("material", tab.uid, s.materialPreviewShape, "");
      }
    } catch (err) {
      useConsoleStore.getState().push(`打开标签页失败: ${(err as Error).message}`, "error");
    }
  },

  closeTab: (id) => {
    if (id === "scene") return;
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

  setModelPreviewAnimUid: (animUid) => {
    set({ modelPreviewAnimUid: animUid });
    const s = get();
    const tab = s.tabs.find((t) => t.id === s.activeTabId);
    if (tab?.kind === "model" && s.bridge) {
      try {
        s.bridge.activatePreview("model", tab.uid, "sphere", animUid);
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

  resetForNewProject: () => {
    set((s) => ({
      selectedEntityId: null,
      selectedAssetUid: null,
      tabs: [MAIN_SCENE_TAB],
      activeTabId: "scene",
      currentFolder: "/assets",
      emptyFolders: [],
      projectEpoch: s.projectEpoch + 1,
    }));
    get().activateTab("scene");
    get().syncFromBridge();
    const bridge = get().bridge;
    if (bridge) void bridge.compileProjectShaders();
  },

  setNewProjectDialogOpen: (open) => set({ newProjectDialogOpen: open }),
  setHttpDialogOpen: (open) => set({ httpDialogOpen: open }),
}));
