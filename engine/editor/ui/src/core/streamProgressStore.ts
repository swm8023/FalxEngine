import { create } from "zustand";
import type { StreamProgress } from "./types";

export const EMPTY_STREAM_PROGRESS: StreamProgress = {
  queued: 0,
  loading: 0,
  loaded: 0,
  failed: 0,
  settled: true,
};

export const phaseLabels = {
  project: "工程连接", engine: "引擎初始化", scene: "场景进入",
  frame: "首帧采样", play: "Play", switch: "切图",
};
type Phase = keyof typeof phaseLabels;
type PhaseState = "active" | "done" | "failed" | "stopped";
interface PhaseSample {
  status: PhaseState;
  detail: string;
  start: number;
  elapsed?: number;
}

// One sample per stage. Concurrent startup work has independent start times.
export function markPhase(key: Phase, status: PhaseState, detail = "") {
  useStreamProgressStore.setState(({ phases }) => {
    const prev = phases[key];
    const now = performance.now();
    const start = prev?.status === "active" ? prev.start : now;
    const elapsed = status === "active" ? undefined : Math.round(now - start);
    return { phases: { ...phases, [key]: { status, detail, start, elapsed } } };
  });
}

export function sceneReadiness(
  budget: { operation_total: number; operation_ready: number },
  firstFrame: boolean,
  shader: { failed: boolean } | null
) {
  if (!firstFrame) return "等待首帧";
  if (budget.operation_ready < budget.operation_total) return "准备中";
  if (shader) return shader.failed ? "沿用当前 Shader" : "等待 Shader";
  return "当前操作就绪";
}

interface StreamProgressStoreState {
  phases: Partial<Record<Phase, PhaseSample>>;
  startup: string;
  shader: { message: string; failed: boolean } | null;
  progress: StreamProgress;
  setProgress: (progress: StreamProgress) => void;
  reset: () => void;
}

export const useStreamProgressStore = create<StreamProgressStoreState>((set) => ({
  phases: {},
  startup: "正在加载引擎…",
  shader: null,
  progress: EMPTY_STREAM_PROGRESS,
  setProgress: (progress) => set({ progress }),
  reset: () => set({ phases: {}, progress: EMPTY_STREAM_PROGRESS, startup: "正在加载引擎…", shader: null }),
}));
