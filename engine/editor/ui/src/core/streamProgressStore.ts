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
  progress: StreamProgress;
  setProgress: (progress: StreamProgress) => void;
  reset: () => void;
}

export const useStreamProgressStore = create<StreamProgressStoreState>((set) => ({
  progress: EMPTY_STREAM_PROGRESS,
  setProgress: (progress) => set({ progress }),
  reset: () => set({ progress: EMPTY_STREAM_PROGRESS }),
}));
