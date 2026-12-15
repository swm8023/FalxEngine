import { create } from "zustand";
import { persist } from "zustand/middleware";
import type { PanelRegion } from "./panelRegistry";

export type LayoutPreset = "default" | "focus" | "asset";
export type ContentViewMode = "grid" | "list";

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
};

export const useWorkbenchStore = create<WorkbenchLayoutState>()(
  persist(
    (set) => ({
      ...DEFAULT_WORKBENCH_LAYOUT,

      toggleRailPanel: (region, panelId) =>
        set((s) => {
          if (region === "left") {
            const collapse = !s.focusMode && s.leftOpen && s.leftPanel === panelId;
            return {
              focusMode: false,
              leftOpen: !collapse,
              leftPanel: panelId,
            };
          }
          const collapse = !s.focusMode && s.rightOpen && s.rightPanel === panelId;
          return {
            focusMode: false,
            rightOpen: !collapse,
            rightPanel: panelId,
          };
        }),

      setRegionOpen: (region, open) =>
        set((s) => {
          if (region === "left") return { focusMode: false, leftOpen: open };
          if (region === "right") return { focusMode: false, rightOpen: open };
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
              rightOpen: true,
              rightPanel: "profiler-details",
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
          set({ ...DEFAULT_WORKBENCH_LAYOUT });
        }
      },

      resetLayout: () => set({ ...DEFAULT_WORKBENCH_LAYOUT }),
      setCbViewMode: (mode) => set({ cbViewMode: mode }),
      setCbThumbSize: (size) => set({ cbThumbSize: Math.max(84, Math.min(180, Math.round(size))) }),
    }),
    {
      name: "falx.editor.workbench.v1",
      partialize: (state) => {
        const { prevRightBeforeProfiler: _ignored, ...persisted } = state;
        return persisted;
      },
    }
  )
);
