import { create } from "zustand";
import type { StreamProgress } from "./types";

export const EMPTY_STREAM_PROGRESS: StreamProgress = {
  queued: 0,
  loading: 0,
  loaded: 0,
  failed: 0,
  settled: true,
};

interface StreamProgressStoreState {
  startup: string;
  shader: { message: string; failed: boolean } | null;
  progress: StreamProgress;
  setProgress: (progress: StreamProgress) => void;
  reset: () => void;
}

export const useStreamProgressStore = create<StreamProgressStoreState>((set) => ({
  startup: "正在加载引擎…",
  shader: null,
  progress: EMPTY_STREAM_PROGRESS,
  setProgress: (progress) => set({ progress }),
  reset: () => set({ progress: EMPTY_STREAM_PROGRESS, startup: "正在加载引擎…", shader: null }),
}));
