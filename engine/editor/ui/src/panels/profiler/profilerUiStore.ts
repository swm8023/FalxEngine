import { create } from "zustand";
import type {
  FrameDetailsResult,
  RangeAnalysisResult,
  ResolvedModule,
  ResolvedTrack,
  StoredScope,
  ViewportQueryResult,
} from "./profilerStoreCore.ts";

export type AnalysisTabKey = "details" | "callTree" | "bottomUp" | "hotspots" | "statistics";

export type ProfilerSelection =
  | { kind: "scope"; uid: number; frameId: number; timeNs: number }
  | { kind: "frame"; frameId?: number; timeNs?: number; source: "curve" | "frame" };

export interface ProfilerSessionSummary {
  sessionId: number;
  platformName: string;
  targetName: string;
  adapterName: string;
  gpuClockCalibrated: boolean;
  gpuTimestampsSupported: boolean;
  minTimeNs: number;
  maxTimeNs: number;
  totalFrames: number;
  evictedFrames: number;
  totalDroppedBatches: number;
  totalDroppedEvents: number;
  modules: ResolvedModule[];
  tracks: ResolvedTrack[];
}

export interface ProfilerWorkerHandlers {
  getScopeDetails: (uid: number) => Promise<StoredScope | null>;
  getFrameDetails: (opts: {
    frameId?: number;
    timeNs?: number;
    rangeStartNs?: number;
    rangeEndNs?: number;
  }) => Promise<FrameDetailsResult>;
  analyzeRange: (rangeStartNs: number, rangeEndNs: number) => Promise<RangeAnalysisResult>;
  clearBrush: () => void;
  searchScopeName: (name: string) => void;
}

interface ProfilerUiState {
  session: ProfilerSessionSummary | null;
  viewRange: [number, number];
  brushedRange: [number, number] | null;
  selection: ProfilerSelection | null;
  activeTab: AnalysisTabKey;
  selectedScope: StoredScope | null;
  frameDetails: FrameDetailsResult | null;
  detailsLoading: boolean;
  analysis: RangeAnalysisResult | null;
  analysisLoading: boolean;
  analysisStale: boolean;
  handlers: ProfilerWorkerHandlers | null;
  dataRevision: number;

  registerHandlers: (handlers: ProfilerWorkerHandlers | null) => void;
  syncSessionFromViewport: (vp: ViewportQueryResult, viewRange: [number, number]) => void;
  setViewRange: (range: [number, number]) => void;
  setBrushedRange: (range: [number, number] | null) => void;
  setSelection: (sel: ProfilerSelection | null) => void;
  setActiveTab: (tab: AnalysisTabKey) => void;
  setDetailsResult: (scope: StoredScope | null, frame: FrameDetailsResult | null) => void;
  setDetailsLoading: (loading: boolean) => void;
  setAnalysisResult: (res: RangeAnalysisResult | null) => void;
  setAnalysisLoading: (loading: boolean) => void;
  resetSessionData: () => void;
}

export const useProfilerUiStore = create<ProfilerUiState>((set) => ({
  session: null,
  viewRange: [0, 200_000_000],
  brushedRange: null,
  selection: null,
  activeTab: "details",
  selectedScope: null,
  frameDetails: null,
  detailsLoading: false,
  analysis: null,
  analysisLoading: false,
  analysisStale: false,
  handlers: null,
  dataRevision: 0,

  registerHandlers: (handlers) => set({ handlers }),

  syncSessionFromViewport: (vp, viewRange) =>
    set((s) => ({
      session: {
        sessionId: vp.sessionId,
        platformName: vp.platformName,
        targetName: vp.targetName,
        adapterName: vp.adapterName,
        gpuClockCalibrated: vp.gpuClockCalibrated,
        gpuTimestampsSupported: vp.gpuTimestampsSupported,
        minTimeNs: vp.minTimeNs,
        maxTimeNs: vp.maxTimeNs,
        totalFrames: vp.totalFrames,
        evictedFrames: vp.evictedFrames,
        totalDroppedBatches: vp.totalDroppedBatches,
        totalDroppedEvents: vp.totalDroppedEvents,
        modules: vp.modules,
        tracks: vp.tracks,
      },
      viewRange,
      analysisStale: s.analysis !== null,
      dataRevision: s.dataRevision + 1,
    })),

  setViewRange: (viewRange) =>
    set((s) => ({
      viewRange,
      analysisStale: s.analysis !== null && s.brushedRange === null,
    })),

  setBrushedRange: (brushedRange) =>
    set((s) => ({
      brushedRange,
      analysisStale: s.analysis !== null,
    })),

  setSelection: (selection) =>
    set({
      selection,
      ...(selection === null ? { selectedScope: null, frameDetails: null, detailsLoading: false } : {}),
    }),

  setActiveTab: (activeTab) => set({ activeTab }),

  setDetailsResult: (selectedScope, frameDetails) =>
    set({ selectedScope, frameDetails, detailsLoading: false }),

  setDetailsLoading: (detailsLoading) => set({ detailsLoading }),

  setAnalysisResult: (analysis) =>
    set({ analysis, analysisLoading: false, analysisStale: false }),

  setAnalysisLoading: (analysisLoading) => set({ analysisLoading }),

  resetSessionData: () =>
    set({
      session: null,
      brushedRange: null,
      selection: null,
      selectedScope: null,
      frameDetails: null,
      detailsLoading: false,
      analysis: null,
      analysisLoading: false,
      analysisStale: false,
    }),
}));
