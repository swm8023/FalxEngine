import { create } from "zustand";
import { persist } from "zustand/middleware";
import type { PanelRegion } from "./panelRegistry";

export type LayoutPreset = "default" | "focus" | "asset";
export type ContentViewMode = "grid" | "list";
export type ProjectSettingsTab = "render" | "texture" | "world";

export interface WorkbenchLayoutState {
  leftOpen: boolean;
  leftPanel: string;
  leftWidth: number;

  rightOpen: boolean;
  rightPanel: string;
  rightWidth: number;

  bottomOpen: boolean;
  bottomPanel: string;
  bottomHeight: number;
  bottomMaximized: boolean;

  cbFoldersWidth: number;
  cbViewMode: ContentViewMode;
  cbThumbSize: number;
  focusMode: boolean;
  /** Transient memory-only snapshot of the right dock prior to entering the bottom Profiler tab. */
  prevRightBeforeProfiler: { panel: string; open: boolean } | null;
  /** Transient unified Project Settings modal state (null when closed). */
  projectSettingsTab: ProjectSettingsTab | null;
  /** Incremented on resetLayout so detached PanelWindows can be reclaimed cleanly. */
  resetNonce: number;

  toggleRailPanel: (region: "left" | "right", panelId: string) => void;
  setRegionOpen: (region: PanelRegion, open: boolean) => void;
  setBottomPanel: (panelId: string) => void;
  toggleBottomMaximized: () => void;
  setSize: (
    key: "leftWidth" | "rightWidth" | "bottomHeight" | "cbFoldersWidth",
    value: number
  ) => void;
  setFocusMode: (enabled: boolean) => void;
  applyPreset: (preset: LayoutPreset) => void;
  resetLayout: () => void;
  openProjectSettings: (tab?: ProjectSettingsTab) => void;
  closeProjectSettings: () => void;
  setCbViewMode: (mode: ContentViewMode) => void;
  setCbThumbSize: (size: number) => void;
}

export const DEFAULT_WORKBENCH_LAYOUT = {
  leftOpen: true,
  leftPanel: "hierarchy",
  leftWidth: 264,
  rightOpen: true,
  rightPanel: "inspector",
  rightWidth: 312,
  bottomOpen: true,
  bottomPanel: "browser",
  bottomHeight: 256,
  bottomMaximized: false,
  cbFoldersWidth: 184,
  cbViewMode: "grid" as ContentViewMode,
  cbThumbSize: 108,
  focusMode: false,
  prevRightBeforeProfiler: null as { panel: string; open: boolean } | null,
  projectSettingsTab: null as ProjectSettingsTab | null,
  resetNonce: 0,
};

// Keep the desktop docks intact when a phone rotates or a window is resized.
const narrow = window.matchMedia("(max-width: 920px)");
const layoutKey = () => narrow.matches ? "falx.editor.workbench.narrow.v1" : "falx.editor.workbench.v1";
const defaultLayout = () => narrow.matches
  ? { ...DEFAULT_WORKBENCH_LAYOUT, leftOpen: false, rightOpen: false, bottomOpen: false }
  : DEFAULT_WORKBENCH_LAYOUT;

export const useWorkbenchStore = create<WorkbenchLayoutState>()(
  persist(
    (set) => ({
      ...defaultLayout(),

      toggleRailPanel: (region, panelId) =>
        set((s) => {
          if (region === "left") {
            const collapse = !s.focusMode && s.leftOpen && s.leftPanel === panelId;
            return {
              focusMode: false,
              leftOpen: !collapse,
              rightOpen: narrow.matches ? false : s.rightOpen,
              leftPanel: panelId,
            };
          }
          const collapse = !s.focusMode && s.rightOpen && s.rightPanel === panelId;
          return {
            focusMode: false,
            rightOpen: !collapse,
            leftOpen: narrow.matches ? false : s.leftOpen,
            rightPanel: panelId,
          };
        }),

      setRegionOpen: (region, open) =>
        set((s) => {
          if (region === "left") return { focusMode: false, leftOpen: open, rightOpen: narrow.matches && open ? false : s.rightOpen };
          if (region === "right") return { focusMode: false, rightOpen: open, leftOpen: narrow.matches && open ? false : s.leftOpen };
          return {
            focusMode: false,
            bottomOpen: open,
            bottomMaximized: open ? s.bottomMaximized : false,
          };
        }),

      setBottomPanel: (panelId) =>
        set((s) => {
          if (panelId === "profiler") {
            const saved =
              s.rightPanel !== "profiler-details"
                ? { panel: s.rightPanel, open: s.rightOpen }
                : s.prevRightBeforeProfiler;
            return {
              focusMode: false,
              bottomOpen: true,
              bottomPanel: panelId,
              rightOpen: !narrow.matches,
              rightPanel: "profiler-details",
              leftOpen: narrow.matches ? false : s.leftOpen,
              prevRightBeforeProfiler: saved,
            };
          }
          if (s.bottomPanel === "profiler" && s.rightPanel === "profiler-details") {
            const restore = s.prevRightBeforeProfiler ?? {
              panel: DEFAULT_WORKBENCH_LAYOUT.rightPanel,
              open: DEFAULT_WORKBENCH_LAYOUT.rightOpen,
            };
            return {
              focusMode: false,
              bottomOpen: true,
              bottomPanel: panelId,
              rightOpen: restore.open,
              rightPanel: restore.panel,
              prevRightBeforeProfiler: null,
            };
          }
          return {
            focusMode: false,
            bottomOpen: true,
            bottomPanel: panelId,
          };
        }),

      toggleBottomMaximized: () =>
        set((s) => ({
          focusMode: false,
          bottomOpen: true,
          bottomMaximized: !s.bottomMaximized,
        })),

      setSize: (key, value) => set({ [key]: Math.round(value) } as Partial<WorkbenchLayoutState>),

      setFocusMode: (enabled) => set({ focusMode: enabled }),

      applyPreset: (preset) => {
        if (preset === "focus") {
          set({ focusMode: true });
        } else if (preset === "asset") {
          set({
            ...DEFAULT_WORKBENCH_LAYOUT,
            leftOpen: false,
            rightOpen: true,
            rightWidth: 280,
            bottomOpen: true,
            bottomPanel: "browser",
            bottomHeight: 410,
            focusMode: false,
          });
        } else {
          set(defaultLayout());
        }
      },

      resetLayout: () =>
        set((s) => ({
          ...defaultLayout(),
          resetNonce: s.resetNonce + 1,
        })),
      openProjectSettings: (tab = "render") => set({ projectSettingsTab: tab }),
      closeProjectSettings: () => set({ projectSettingsTab: null }),
      setCbViewMode: (mode) => set({ cbViewMode: mode }),
      setCbThumbSize: (size) => set({ cbThumbSize: Math.max(84, Math.min(180, Math.round(size))) }),
    }),
    {
      name: layoutKey(),
      merge: (saved, current) => ({ ...current, ...defaultLayout(), ...(saved as Partial<WorkbenchLayoutState>) }),
      partialize: (state) => {
        const {
          prevRightBeforeProfiler: _ignored,
          projectSettingsTab: _ignoredTab,
          resetNonce: _ignoredNonce,
          ...persisted
        } = state;
        return persisted;
      },
    }
  )
);

narrow.addEventListener("change", () => {
  useWorkbenchStore.persist.setOptions({ name: layoutKey() });
  void useWorkbenchStore.persist.rehydrate();
});
