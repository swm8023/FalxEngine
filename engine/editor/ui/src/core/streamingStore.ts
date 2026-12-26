import { create } from "zustand";
import { useEditorStore } from "./editorStore";

export type CellStatus =
  | "unloaded"
  | "loading_cell"
  | "mounted"
  | "active"
  | "pinned";

export interface StreamingBudgetSnapshot {
  operation_total: number;
  operation_ready: number;
  files: Array<{
    uid: string;
    kind: string;
    stage: string;
    target: "CPU" | "GPU";
    owners: string[];
    version?: string | null;
    last_active_frame?: number;
    cpu_bytes?: number;
    vram_bytes?: number;
    in_operation?: boolean;
    required: boolean;
    failure: string | null;
  }>;
  cpu_bytes: number;
  soft_cpu_bytes: number;
  hard_cpu_bytes: number;
  vram_bytes: number;
  soft_vram_bytes: number;
  hard_vram_bytes: number;
  active_leases: number;
  grace_count: number;
  failed_count: number;
  required_failed_count: number;
}

export interface StreamingCellSnapshot {
  cell_id: number;
  label: string;
  bucket_range: number;
  always_loaded: boolean;
  is_manual: boolean;
  status: CellStatus;
  failure: string | null;
  manual_pin_count: number;
  force_unloaded: boolean;
  last_distance: number;
  load_range: number;
  unload_range: number;
  entity_count: number;
  estimated_gpu_bytes: number;
}

export interface StreamingDataLayerSnapshot {
  id: number;
  name: string;
  active: boolean;
  default_active: boolean;
}

export interface StreamingGroupSnapshot {
  group_id: number;
  parent_group_id: number | null;
  is_split: boolean;
  self_ready: boolean;
  ready_children: number;
  total_children: number;
  manual_pin_count: number;
  wants_proxy_reload: boolean;
}

export interface StreamingLevelSnapshot {
  path: string;
  name: string;
  scene: string;
  requested: boolean;
  mounted: boolean;
  active: boolean;
  loads: number;
  pins: number;
  hard_ready: number;
  hard_total: number;
  failure: string | null;
}

export interface MountedEntitySnapshot {
  path: string;
  parent: string;
  name: string;
  pinned: boolean;
}

export function levelState(level: StreamingLevelSnapshot): string {
  if (level.failure) return "失败";
  if (level.active) return "已激活";
  if (level.mounted) return "已预载";
  return level.requested ? "加载中" : "未流入";
}

export interface StreamingSnapshot {
  mesh_lods?: Record<number, [number | null, number | null]>;
  is_partitioned: boolean;
  camera_streaming_enabled: boolean;
  load_all_override: boolean;
  global_radius_scale: number;
  buckets: number[];
  data_layers: StreamingDataLayerSnapshot[];
  cells: StreamingCellSnapshot[];
  levels: StreamingLevelSnapshot[];
  mounted_entities: MountedEntitySnapshot[];
  groups: StreamingGroupSnapshot[];
  budget: StreamingBudgetSnapshot;
}

export interface ProjectAnalysisSummary {
  project_name: string;
  platform: string;
  entry_scene: string;
  is_partitioned: boolean;
  total_assets: number;
  total_cooked_bytes: number;
  total_uncompressed_bytes: number;
  startup_required_bytes: number;
  startup_initial_stream_bytes: number;
  hidden_deferred_bytes: number;
  buckets: Array<{
    bucket_range_m: number;
    cell_count: number;
    entity_count: number;
    estimated_bytes: number;
  }>;
  large_asset_warnings: Array<{
    uid: string;
    path: string;
    kind: string;
    cooked_bytes: number;
    threshold_bytes: number;
  }>;
  duplicate_content_groups: Array<{
    content_hash: string;
    byte_len: number;
    assets: Array<[string, string]>;
  }>;
  orphan_assets: Array<{
    uid: string;
    path: string;
    kind: string;
  }>;
}

interface StreamingStoreState {
  snapshot: StreamingSnapshot | null;
  analysis: ProjectAnalysisSummary | null;
  analyzing: boolean;
  analyzeError: string | null;
  lastEvictedCount: number | null;
  refresh: () => void;
  setMode: (cameraEnabled: boolean, loadAll: boolean, radiusScale: number) => void;
  request: (path: string, action: string) => void;
  pinCell: (cellId: number, pin: boolean) => void;
  unloadCell: (cellId: number) => void;
  setDataLayer: (name: string, active: boolean) => void;
  evictUnused: () => void;
  runAnalyze: (platform?: "web" | "dx12" | "vulkan" | "android") => Promise<void>;
}

export const useStreamingStore = create<StreamingStoreState>((set, get) => ({
  snapshot: null,
  analysis: null,
  analyzing: false,
  analyzeError: null,
  lastEvictedCount: null,

  refresh: () => {
    const bridge = useEditorStore.getState().bridge;
    if (!bridge?.getStreamingSnapshot) return;
    const snapshot = bridge.getStreamingSnapshot();
    if (snapshot) set({ snapshot });
  },

  setMode: (cameraEnabled, loadAll, radiusScale) => {
    const bridge = useEditorStore.getState().bridge;
    bridge?.setStreamingMode?.(cameraEnabled, loadAll, radiusScale);
    get().refresh();
  },

  request: (path, action) => {
    useEditorStore.getState().bridge?.requestStreaming?.(path, action);
    get().refresh();
  },

  pinCell: (cellId, pin) => {
    const bridge = useEditorStore.getState().bridge;
    bridge?.pinStreamingCell?.(cellId, pin);
    get().refresh();
  },

  unloadCell: (cellId) => {
    const bridge = useEditorStore.getState().bridge;
    bridge?.unloadStreamingCell?.(cellId);
    get().refresh();
  },

  setDataLayer: (name, active) => {
    const bridge = useEditorStore.getState().bridge;
    bridge?.setStreamingDataLayer?.(name, active);
    get().refresh();
  },

  evictUnused: () => {
    const bridge = useEditorStore.getState().bridge;
    const evicted = bridge?.evictUnusedAssets?.() ?? 0;
    set({ lastEvictedCount: evicted });
    get().refresh();
  },

  runAnalyze: async (platform = "web") => {
    const bridge = useEditorStore.getState().bridge;
    if (!bridge?.analyzeProject) {
      set({ analyzeError: "当前模式不支持后端依赖分析" });
      return;
    }
    set({ analyzing: true, analyzeError: null });
    try {
      const analysis = await bridge.analyzeProject(platform);
      set({ analysis, analyzing: false });
    } catch (err) {
      set({
        analyzing: false,
        analyzeError: err instanceof Error ? err.message : String(err),
      });
    }
  },
}));
