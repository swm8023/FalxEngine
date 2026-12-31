import React, { useEffect, useMemo, useState } from "react";

export type AnimationToolSection = "terrain" | "morph" | "compression" | "retarget";

export type PreviewTerrainPreset =
  | { kind: "flat" }
  | { kind: "slope"; angle_deg: number }
  | { kind: "stairs"; step_height: number; step_depth: number }
  | { kind: "wall"; distance: number };

export type SkinMode = "linear" | "dual_quaternion";

export type MorphTargetPreviewItem = {
  name: string;
  default_weight: number;
  active_weight: number;
  override_weight?: number | null;
  curve_driven?: boolean;
};

export type CompressionTier = "lossless" | "high" | "standard" | "compact";

export type CompressionStats = {
  tier?: CompressionTier;
  uncompressed_bytes: number;
  compressed_bytes: number;
  ratio: number;
  max_position_error: number;
  max_rotation_error_deg: number;
  max_scale_error?: number;
  tracks_original?: number;
  tracks_kept: number;
  tracks_constant: number;
  tracks_stripped: number;
  keyframes_original?: number;
  keyframes_kept?: number;
};

export type ClipAssetOption = {
  uid: string;
  name: string;
  path?: string;
  tier?: CompressionTier;
};

export type SkeletonAssetOption = {
  uid: string;
  name: string;
  path?: string;
};

export type RetargetChainMappingPreview = {
  source_chain: string;
  target_chain: string;
  ik_blend?: number;
  rotation_alpha?: number;
};

export type RetargetRequest = {
  source_skeleton: string;
  target_skeleton: string;
  clip_uid: string;
  source_ikrig_path: string;
  target_ikrig_path: string;
  profile_path: string;
  output_path: string;
  sample_rate?: number;
  chain_mappings?: RetargetChainMappingPreview[];
};

export type RetargetResult = {
  ok: boolean;
  output_path?: string;
  message?: string;
  frames_sampled?: number;
  pelvis_height_ratio?: number;
  effective_root_scale?: number;
  max_end_effector_error?: number;
  chain_reports?: {
    chain_name: string;
    max_end_effector_error: number;
    mean_end_effector_error: number;
  }[];
};

export type AnimationToolsPanelProps = {
  activeSection?: AnimationToolSection;
  onChangeSection?: (section: AnimationToolSection) => void;
  readOnly?: boolean;

  terrain: PreviewTerrainPreset;
  onChangeTerrain: (next: PreviewTerrainPreset) => void;

  morphTargets: MorphTargetPreviewItem[];
  skinMode: SkinMode;
  onSetMorphWeight: (name: string, weight: number | null) => void;
  onResetAllMorphs: () => void;
  onChangeSkinMode: (mode: SkinMode) => void;

  clipAssets?: ClipAssetOption[];
  selectedClipUid?: string;
  compressionTier?: CompressionTier;
  compressionStats?: CompressionStats | null;
  onInspectCompression?: (
    clipUid: string,
    tier?: CompressionTier
  ) => Promise<CompressionStats | void> | CompressionStats | void;
  onSetCompressionTier?: (
    clipUid: string,
    tier: CompressionTier
  ) => Promise<CompressionStats | void> | CompressionStats | void;

  skeletonAssets?: SkeletonAssetOption[];
  defaultSourceSkeleton?: string;
  defaultTargetSkeleton?: string;
  defaultRetargetClipUid?: string;
  defaultChainMappings?: RetargetChainMappingPreview[];
  retargetResult?: RetargetResult | null;
  onRunRetarget?: (
    request: RetargetRequest
  ) => Promise<RetargetResult | void> | RetargetResult | void;
};

const SECTION_TABS: { id: AnimationToolSection; label: string }[] = [
  { id: "terrain", label: "测试地形" },
  { id: "morph", label: "Morph & 蒙皮" },
  { id: "compression", label: "FLXANM02 压缩" },
  { id: "retarget", label: "骨架重定向" },
];

const QUICK_TERRAIN_CHIPS: { label: string; preset: PreviewTerrainPreset }[] = [
  { label: "平地", preset: { kind: "flat" } },
  { label: "25° 斜坡", preset: { kind: "slope", angle_deg: 25 } },
  { label: "12cm 台阶", preset: { kind: "stairs", step_height: 0.12, step_depth: 0.3 } },
  { label: "前方阻挡墙", preset: { kind: "wall", distance: 0.8 } },
];

const TIER_META: Record<CompressionTier, { label: string; tol: string }> = {
  lossless: { label: "Lossless 无损", tol: "0.01mm / 0.001°" },
  high: { label: "High 高质量", tol: "0.25mm / 0.025°" },
  standard: { label: "Standard 标准", tol: "0.50mm / 0.050°" },
  compact: { label: "Compact 紧凑", tol: "2.00mm / 0.150°" },
};

const DEFAULT_CHAINS: RetargetChainMappingPreview[] = [
  { source_chain: "Spine", target_chain: "Spine", ik_blend: 0, rotation_alpha: 1 },
  { source_chain: "LeftArm", target_chain: "LeftArm", ik_blend: 0.5, rotation_alpha: 1 },
  { source_chain: "RightArm", target_chain: "RightArm", ik_blend: 0.5, rotation_alpha: 1 },
  { source_chain: "LeftLeg", target_chain: "LeftLeg", ik_blend: 1, rotation_alpha: 1 },
  { source_chain: "RightLeg", target_chain: "RightLeg", ik_blend: 1, rotation_alpha: 1 },
];

function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(2)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function terrainMatchesChip(a: PreviewTerrainPreset, b: PreviewTerrainPreset): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "flat") return true;
  if (a.kind === "slope" && b.kind === "slope") return Math.abs(a.angle_deg - b.angle_deg) < 0.5;
  if (a.kind === "stairs" && b.kind === "stairs") {
    return Math.abs(a.step_height - b.step_height) < 0.005 && Math.abs(a.step_depth - b.step_depth) < 0.01;
  }
  if (a.kind === "wall" && b.kind === "wall") return Math.abs(a.distance - b.distance) < 0.02;
  return false;
}

function TerrainSchematic({ terrain }: { terrain: PreviewTerrainPreset }) {
  return (
    <svg
      viewBox="0 0 220 64"
      aria-hidden="true"
      style={{
        width: "100%",
        height: "64px",
        display: "block",
        background: "var(--surface-0)",
        borderRadius: "var(--radius-sm)",
        border: "1px solid var(--border-subtle)",
      }}
    >
      {/* Reference floor line */}
      <line x1={12} y1={50} x2={208} y2={50} stroke="var(--border-subtle)" strokeDasharray="3 3" />
      {terrain.kind === "flat" && (
        <line x1={16} y1={50} x2={204} y2={50} stroke="var(--kind-anim-graph)" strokeWidth={2.2} />
      )}
      {terrain.kind === "slope" && (() => {
        const rad = (clamp(terrain.angle_deg, -35, 35) * Math.PI) / 180;
        const dy = Math.tan(rad) * 70;
        const y1 = clamp(36 + dy * 0.5, 10, 56);
        const y2 = clamp(36 - dy * 0.5, 10, 56);
        return (
          <>
            <polygon
              points={`24,${y1} 196,${y2} 196,58 24,58`}
              fill="var(--kind-anim-graph-soft)"
              stroke="none"
            />
            <line x1={24} y1={y1} x2={196} y2={y2} stroke="var(--kind-anim-graph)" strokeWidth={2.2} />
          </>
        );
      })()}
      {terrain.kind === "stairs" && (() => {
        const sh = clamp(terrain.step_height * 60, 4, 14);
        const sd = clamp(terrain.step_depth * 85, 14, 42);
        const pts: string[] = ["16,54"];
        let x = 36;
        let y = 54;
        pts.push(`${x},${y}`);
        for (let i = 0; i < 4 && x < 200; i++) {
          y = Math.max(10, y - sh);
          pts.push(`${x},${y}`);
          x = Math.min(204, x + sd);
          pts.push(`${x},${y}`);
        }
        return (
          <polyline
            points={pts.join(" ")}
            fill="none"
            stroke="var(--kind-anim-graph)"
            strokeWidth={2.2}
          />
        );
      })()}
      {terrain.kind === "wall" && (() => {
        const wallX = clamp(54 + terrain.distance * 48, 66, 198);
        return (
          <>
            <line x1={16} y1={50} x2={204} y2={50} stroke="var(--border-strong)" strokeWidth={1.6} />
            <circle cx={42} cy={38} r={6} fill="var(--accent-soft)" stroke="var(--accent)" strokeWidth={1.5} />
            <line x1={48} y1={38} x2={wallX} y2={38} stroke="var(--warn)" strokeDasharray="3 2" />
            <rect
              x={wallX}
              y={10}
              width={10}
              height={40}
              fill="var(--warn-soft)"
              stroke="var(--warn)"
              strokeWidth={1.6}
            />
          </>
        );
      })()}
    </svg>
  );
}

export function AnimationToolsPanel({
  activeSection,
  onChangeSection,
  readOnly = false,
  terrain,
  onChangeTerrain,
  morphTargets,
  skinMode,
  onSetMorphWeight,
  onResetAllMorphs,
  onChangeSkinMode,
  clipAssets = [],
  selectedClipUid,
  compressionTier = "standard",
  compressionStats,
  onInspectCompression,
  onSetCompressionTier,
  skeletonAssets = [],
  defaultSourceSkeleton = "",
  defaultTargetSkeleton = "",
  defaultRetargetClipUid = "",
  defaultChainMappings,
  retargetResult,
  onRunRetarget,
}: AnimationToolsPanelProps) {
  const [localSection, setLocalSection] = useState<AnimationToolSection>(activeSection ?? "terrain");
  const section = activeSection ?? localSection;
  const setSection = (next: AnimationToolSection) => {
    setLocalSection(next);
    onChangeSection?.(next);
  };

  // Morph search filter & local touched state (for per-target clear even when override_weight is omitted)
  const [morphQuery, setMorphQuery] = useState("");
  const [touchedMorphs, setTouchedMorphs] = useState<Record<string, boolean>>({});

  // Compression inspector local state
  const [compClipUid, setCompClipUid] = useState(selectedClipUid ?? clipAssets[0]?.uid ?? "");
  const [compTier, setCompTier] = useState<CompressionTier>(compressionTier);
  const [compBusy, setCompBusy] = useState(false);
  const [compError, setCompError] = useState("");
  const [compMessage, setCompMessage] = useState("");
  const [localCompStats, setLocalCompStats] = useState<CompressionStats | null>(null);

  useEffect(() => {
    if (selectedClipUid) {
      setCompClipUid(selectedClipUid);
      setLocalCompStats(null);
    }
  }, [selectedClipUid]);

  useEffect(() => {
    setCompTier(compressionTier);
  }, [compressionTier]);

  const effectiveClipUid = compClipUid || selectedClipUid || clipAssets[0]?.uid || "";
  const effectiveStats = localCompStats ?? compressionStats ?? null;

  // Retarget form state
  const [srcSkel, setSrcSkel] = useState(defaultSourceSkeleton || skeletonAssets[0]?.uid || "");
  const [dstSkel, setDstSkel] = useState(defaultTargetSkeleton || skeletonAssets[1]?.uid || skeletonAssets[0]?.uid || "");
  const [retargetClip, setRetargetClip] = useState(defaultRetargetClipUid || clipAssets[0]?.uid || "");
  const [srcIkRigPath, setSrcIkRigPath] = useState("assets/rigs/source.ikrig.json");
  const [dstIkRigPath, setDstIkRigPath] = useState("assets/rigs/target.ikrig.json");
  const [profilePath, setProfilePath] = useState("assets/rigs/retarget.retarget.json");
  const [outputPath, setOutputPath] = useState("assets/animations/retargeted.anim.toml");
  const [sampleRate, setSampleRate] = useState(30);
  const [chains, setChains] = useState<RetargetChainMappingPreview[]>(
    defaultChainMappings && defaultChainMappings.length > 0 ? defaultChainMappings : DEFAULT_CHAINS
  );
  const [retargetBusy, setRetargetBusy] = useState(false);
  const [retargetError, setRetargetError] = useState("");
  const [localRetargetResult, setLocalRetargetResult] = useState<RetargetResult | null>(null);

  useEffect(() => {
    if (defaultSourceSkeleton && !srcSkel) setSrcSkel(defaultSourceSkeleton);
  }, [defaultSourceSkeleton, srcSkel]);

  useEffect(() => {
    if (defaultTargetSkeleton && !dstSkel) setDstSkel(defaultTargetSkeleton);
  }, [defaultTargetSkeleton, dstSkel]);

  useEffect(() => {
    if (defaultRetargetClipUid && !retargetClip) setRetargetClip(defaultRetargetClipUid);
  }, [defaultRetargetClipUid, retargetClip]);

  const effectiveRetargetResult = localRetargetResult ?? retargetResult ?? null;

  const filteredMorphs = useMemo(() => {
    const q = morphQuery.trim().toLowerCase();
    if (!q) return morphTargets;
    return morphTargets.filter((m) => m.name.toLowerCase().includes(q));
  }, [morphTargets, morphQuery]);

  const activeMorphCount = useMemo(
    () => morphTargets.filter((m) => Math.abs(m.active_weight) > 1e-4 || m.override_weight != null).length,
    [morphTargets]
  );

  const handleInspectCompression = async () => {
    if (!effectiveClipUid || !onInspectCompression) return;
    setCompBusy(true);
    setCompError("");
    setCompMessage("");
    try {
      const res = await onInspectCompression(effectiveClipUid, compTier);
      if (res) setLocalCompStats(res);
      setCompMessage("已更新压缩统计");
    } catch (err) {
      setCompError(err instanceof Error ? err.message : String(err));
    } finally {
      setCompBusy(false);
    }
  };

  const handleApplyCompressionTier = async () => {
    if (!effectiveClipUid || !onSetCompressionTier || readOnly) return;
    setCompBusy(true);
    setCompError("");
    setCompMessage("");
    try {
      const res = await onSetCompressionTier(effectiveClipUid, compTier);
      if (res) setLocalCompStats(res);
      setCompMessage(`已应用 ${TIER_META[compTier].label} 并触发重 Cook`);
    } catch (err) {
      setCompError(err instanceof Error ? err.message : String(err));
    } finally {
      setCompBusy(false);
    }
  };

  const outputPathInvalid = !outputPath.trim().endsWith(".anim.toml");

  const handleRunRetarget = async () => {
    if (!onRunRetarget || readOnly) return;
    if (!srcSkel.trim() || !dstSkel.trim() || !retargetClip.trim() || outputPathInvalid) {
      setRetargetError("请完整填写源/目标骨架 UID、动作片段 UID 以及 .anim.toml 输出路径。");
      return;
    }
    setRetargetBusy(true);
    setRetargetError("");
    try {
      const res = await onRunRetarget({
        source_skeleton: srcSkel.trim(),
        target_skeleton: dstSkel.trim(),
        clip_uid: retargetClip.trim(),
        source_ikrig_path: srcIkRigPath.trim(),
        target_ikrig_path: dstIkRigPath.trim(),
        profile_path: profilePath.trim(),
        output_path: outputPath.trim(),
        sample_rate: sampleRate,
        chain_mappings: chains,
      });
      if (res) setLocalRetargetResult(res);
    } catch (err) {
      setRetargetError(err instanceof Error ? err.message : String(err));
    } finally {
      setRetargetBusy(false);
    }
  };

  return (
    <div
      className="anim-tools-panel"
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-3)",
        background: "var(--surface-1)",
        color: "var(--text-primary)",
      }}
    >
      {/* 4-Section Tab Strip */}
      <div
        role="tablist"
        aria-label="动画资产与预览工具"
        className="ag-row"
        style={{
          padding: "var(--space-2)",
          background: "var(--surface-2)",
          borderBottom: "1px solid var(--border-default)",
          gap: "var(--space-1)",
        }}
      >
        {SECTION_TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={section === t.id}
            aria-pressed={section === t.id}
            onClick={() => setSection(t.id)}
            style={{ flex: "1 0 auto" }}
          >
            {t.label}
            {t.id === "morph" && activeMorphCount > 0 && (
              <span
                style={{
                  padding: "0 var(--space-2)",
                  borderRadius: "var(--radius-pill)",
                  background: "var(--kind-anim-graph-soft)",
                  color: "var(--kind-anim-graph)",
                  fontSize: "var(--text-2xs)",
                  fontFamily: "var(--font-mono)",
                }}
              >
                {activeMorphCount}
              </span>
            )}
          </button>
        ))}
      </div>

      {/* Section 1: Preview Terrain Preset */}
      {section === "terrain" && (
        <section className="ag-section" aria-label="预览测试地形">
          <div className="ag-row ag-heading">
            <strong>预览测试地形（Preview Terrain Preset）</strong>
          </div>
          <p>切换预览世界地面几何与 Ground / Gait / Warping 碰撞高度场。</p>

          {/* Quick preset chips */}
          <div className="ag-row" aria-label="快捷地形预设" style={{ gap: "var(--space-2)" }}>
            {QUICK_TERRAIN_CHIPS.map((chip) => {
              const active = terrainMatchesChip(terrain, chip.preset);
              return (
                <button
                  key={chip.label}
                  type="button"
                  aria-pressed={active}
                  onClick={() => onChangeTerrain(chip.preset)}
                >
                  {chip.label}
                </button>
              );
            })}
          </div>

          <TerrainSchematic terrain={terrain} />

          {/* Terrain kind selector */}
          <div className="ag-row" role="group" aria-label="地形类型" style={{ gap: "var(--space-1)" }}>
            {(
              [
                { kind: "flat", label: "Flat 平地" },
                { kind: "slope", label: "Slope 斜坡" },
                { kind: "stairs", label: "Stairs 台阶" },
                { kind: "wall", label: "Wall 墙体" },
              ] as const
            ).map((opt) => (
              <button
                key={opt.kind}
                type="button"
                aria-pressed={terrain.kind === opt.kind}
                style={{ flex: "1 0 auto" }}
                onClick={() => {
                  if (opt.kind === "flat") onChangeTerrain({ kind: "flat" });
                  else if (opt.kind === "slope") {
                    onChangeTerrain({
                      kind: "slope",
                      angle_deg: terrain.kind === "slope" ? terrain.angle_deg : 20,
                    });
                  } else if (opt.kind === "stairs") {
                    onChangeTerrain({
                      kind: "stairs",
                      step_height: terrain.kind === "stairs" ? terrain.step_height : 0.12,
                      step_depth: terrain.kind === "stairs" ? terrain.step_depth : 0.3,
                    });
                  } else {
                    onChangeTerrain({
                      kind: "wall",
                      distance: terrain.kind === "wall" ? terrain.distance : 0.8,
                    });
                  }
                }}
              >
                {opt.label}
              </button>
            ))}
          </div>

          {terrain.kind === "flat" && (
            <div className="ag-item">
              <small>标准水平地面（Y = 0.00 m），用于基线步态与脚锁滑步诊断。</small>
            </div>
          )}

          {terrain.kind === "slope" && (
            <div className="ag-item">
              <div className="ag-row" style={{ justifyContent: "space-between" }}>
                <span>坡度角（angle_deg）</span>
                <code style={{ color: "var(--kind-anim-graph)" }}>{terrain.angle_deg.toFixed(1)}°</code>
              </div>
              <div className="ag-row">
                <input
                  type="range"
                  aria-label="斜坡坡度角度"
                  min={-35}
                  max={35}
                  step={1}
                  value={clamp(terrain.angle_deg, -35, 35)}
                  onChange={(e) =>
                    onChangeTerrain({ kind: "slope", angle_deg: clamp(Number(e.target.value), -35, 35) })
                  }
                  style={{ flex: 1 }}
                />
                <input
                  type="number"
                  aria-label="斜坡坡度数值"
                  min={-35}
                  max={35}
                  step={1}
                  value={terrain.angle_deg}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (Number.isFinite(n)) {
                      onChangeTerrain({ kind: "slope", angle_deg: clamp(n, -35, 35) });
                    }
                  }}
                  style={{ width: "68px" }}
                />
              </div>
            </div>
          )}

          {terrain.kind === "stairs" && (
            <div className="ag-item">
              <div className="ag-row" style={{ justifyContent: "space-between" }}>
                <span>单级踏高（step_height）</span>
                <code style={{ color: "var(--kind-anim-graph)" }}>
                  {terrain.step_height.toFixed(2)} m ({(terrain.step_height * 100).toFixed(0)} cm)
                </code>
              </div>
              <div className="ag-row">
                <input
                  type="range"
                  aria-label="台阶高度"
                  min={0.02}
                  max={0.45}
                  step={0.01}
                  value={clamp(terrain.step_height, 0.02, 0.45)}
                  onChange={(e) =>
                    onChangeTerrain({
                      kind: "stairs",
                      step_height: Number(e.target.value),
                      step_depth: terrain.step_depth,
                    })
                  }
                  style={{ flex: 1 }}
                />
                <input
                  type="number"
                  aria-label="台阶高度数值"
                  min={0.02}
                  max={0.45}
                  step={0.01}
                  value={Number(terrain.step_height.toFixed(3))}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (Number.isFinite(n)) {
                      onChangeTerrain({
                        kind: "stairs",
                        step_height: clamp(n, 0.02, 0.45),
                        step_depth: terrain.step_depth,
                      });
                    }
                  }}
                  style={{ width: "72px" }}
                />
              </div>

              <div className="ag-row" style={{ justifyContent: "space-between" }}>
                <span>单级踏深（step_depth）</span>
                <code style={{ color: "var(--kind-anim-graph)" }}>
                  {terrain.step_depth.toFixed(2)} m ({(terrain.step_depth * 100).toFixed(0)} cm)
                </code>
              </div>
              <div className="ag-row">
                <input
                  type="range"
                  aria-label="台阶深度"
                  min={0.15}
                  max={0.8}
                  step={0.01}
                  value={clamp(terrain.step_depth, 0.15, 0.8)}
                  onChange={(e) =>
                    onChangeTerrain({
                      kind: "stairs",
                      step_height: terrain.step_height,
                      step_depth: Number(e.target.value),
                    })
                  }
                  style={{ flex: 1 }}
                />
                <input
                  type="number"
                  aria-label="台阶深度数值"
                  min={0.15}
                  max={0.8}
                  step={0.01}
                  value={Number(terrain.step_depth.toFixed(3))}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (Number.isFinite(n)) {
                      onChangeTerrain({
                        kind: "stairs",
                        step_height: terrain.step_height,
                        step_depth: clamp(n, 0.15, 0.8),
                      });
                    }
                  }}
                  style={{ width: "72px" }}
                />
              </div>
            </div>
          )}

          {terrain.kind === "wall" && (
            <div className="ag-item">
              <div className="ag-row" style={{ justifyContent: "space-between" }}>
                <span>墙体距角色前方（distance）</span>
                <code style={{ color: "var(--warn-text)" }}>{terrain.distance.toFixed(2)} m</code>
              </div>
              <div className="ag-row">
                <input
                  type="range"
                  aria-label="前方墙体距离"
                  min={0.2}
                  max={3.0}
                  step={0.05}
                  value={clamp(terrain.distance, 0.2, 3.0)}
                  onChange={(e) =>
                    onChangeTerrain({ kind: "wall", distance: Number(e.target.value) })
                  }
                  style={{ flex: 1 }}
                />
                <input
                  type="number"
                  aria-label="前方墙体距离数值"
                  min={0.2}
                  max={3.0}
                  step={0.05}
                  value={Number(terrain.distance.toFixed(2))}
                  onChange={(e) => {
                    const n = e.target.valueAsNumber;
                    if (Number.isFinite(n)) {
                      onChangeTerrain({ kind: "wall", distance: clamp(n, 0.2, 3.0) });
                    }
                  }}
                  style={{ width: "72px" }}
                />
              </div>
            </div>
          )}
        </section>
      )}

      {/* Section 2: Morph Targets Live Preview & SkinMode */}
      {section === "morph" && (
        <section className="ag-section" aria-label="Morph Targets 与蒙皮预览">
          {/* SkinMode Toggle */}
          <div className="ag-item">
            <div className="ag-row ag-heading">
              <strong>蒙皮算法预览（SkinMode）</strong>
              <code style={{ color: "var(--accent-text)" }}>
                {skinMode === "dual_quaternion" ? "32 B/骨 · DQS" : "64 B/骨 · LBS"}
              </code>
            </div>
            <div className="ag-row" role="group" aria-label="蒙皮模式切换">
              <button
                type="button"
                aria-pressed={skinMode === "linear"}
                style={{ flex: 1 }}
                onClick={() => onChangeSkinMode("linear")}
              >
                Linear（线性蒙皮）
              </button>
              <button
                type="button"
                aria-pressed={skinMode === "dual_quaternion"}
                style={{ flex: 1 }}
                onClick={() => onChangeSkinMode("dual_quaternion")}
              >
                DualQuaternion（双四元数）
              </button>
            </div>
            <small>
              DualQuaternion 可显著消除肩/腕/膝大角度扭转时的体积塌陷，支持与 Morph 变形叠加。
            </small>
          </div>

          {/* Morph targets list */}
          <div className="ag-row ag-heading">
            <strong>Morph Targets（{morphTargets.length}）</strong>
            <button
              type="button"
              disabled={morphTargets.length === 0}
              onClick={() => {
                setTouchedMorphs({});
                onResetAllMorphs();
              }}
            >
              Reset All Morphs
            </button>
          </div>

          {morphTargets.length > 0 && (
            <input
              type="search"
              aria-label="筛选 Morph Target"
              placeholder="搜索融合变形目标名…"
              value={morphQuery}
              onChange={(e) => setMorphQuery(e.target.value)}
            />
          )}

          {filteredMorphs.length === 0 ? (
            <div className="ag-item">
              <small>
                {morphTargets.length === 0
                  ? "当前预览网格未包含 Morph Targets（BlendShapes）。"
                  : "没有匹配的 Morph Target。"}
              </small>
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: "var(--space-2)" }}>
              {filteredMorphs.map((target) => {
                const isOverridden = target.override_weight != null;
                const canClear =
                  isOverridden ||
                  !!touchedMorphs[target.name] ||
                  Math.abs(target.active_weight - target.default_weight) > 1e-4;
                const displayWeight = target.override_weight ?? target.active_weight;
                return (
                  <div key={target.name} className="ag-item" style={{ gap: "var(--space-2)" }}>
                    <div className="ag-row" style={{ justifyContent: "space-between", gap: "var(--space-2)" }}>
                      <strong style={{ fontSize: "var(--text-xs)", color: "var(--text-primary)" }}>
                        {target.name}
                      </strong>
                      <div className="ag-row" style={{ gap: "var(--space-1)" }}>
                        {target.curve_driven && (
                          <span
                            style={{
                              padding: "1px var(--space-2)",
                              borderRadius: "var(--radius-pill)",
                              background: "var(--kind-anim-graph-soft)",
                              color: "var(--kind-anim-graph)",
                              fontSize: "var(--text-2xs)",
                            }}
                          >
                            曲线驱动
                          </span>
                        )}
                        {isOverridden && (
                          <span
                            style={{
                              padding: "1px var(--space-2)",
                              borderRadius: "var(--radius-pill)",
                              background: "var(--accent-soft)",
                              color: "var(--accent-text)",
                              fontSize: "var(--text-2xs)",
                            }}
                          >
                            覆盖
                          </span>
                        )}
                        <button
                          type="button"
                          title={`清除 ${target.name} 手动覆盖`}
                          aria-label={`清除 ${target.name}`}
                          disabled={!canClear}
                          onClick={() => {
                            setTouchedMorphs((prev) => {
                              if (!prev[target.name]) return prev;
                              const next = { ...prev };
                              delete next[target.name];
                              return next;
                            });
                            onSetMorphWeight(target.name, null);
                          }}
                        >
                          清除
                        </button>
                      </div>
                    </div>

                    <div className="ag-row" style={{ gap: "var(--space-2)" }}>
                      <input
                        type="range"
                        aria-label={`${target.name} 权重滑条`}
                        min={0}
                        max={1}
                        step={0.01}
                        value={clamp(displayWeight, 0, 1)}
                        onChange={(e) => {
                          setTouchedMorphs((prev) => ({ ...prev, [target.name]: true }));
                          onSetMorphWeight(target.name, Number(e.target.value));
                        }}
                        style={{ flex: 1 }}
                      />
                      <input
                        type="number"
                        aria-label={`${target.name} 权重数值`}
                        min={0}
                        max={1}
                        step={0.01}
                        value={Number(displayWeight.toFixed(3))}
                        onChange={(e) => {
                          const n = e.target.valueAsNumber;
                          if (Number.isFinite(n)) {
                            setTouchedMorphs((prev) => ({ ...prev, [target.name]: true }));
                            onSetMorphWeight(target.name, clamp(n, 0, 1));
                          }
                        }}
                        style={{ width: "68px" }}
                      />
                    </div>
                    <small style={{ color: "var(--text-muted)" }}>
                      默认 {target.default_weight.toFixed(2)} · 实时合成 {target.active_weight.toFixed(2)}
                    </small>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {/* Section 3: FLXANM02 Compression Inspector */}
      {section === "compression" && (
        <section className="ag-section" aria-label="FLXANM02 压缩检视器">
          <div className="ag-row ag-heading">
            <strong>FLXANM02 压缩检视器</strong>
          </div>

          {clipAssets.length > 0 ? (
            <label className="ag-field">
              动作资产
              <select
                aria-label="选择检视压缩的动作资产"
                value={effectiveClipUid}
                onChange={(e) => {
                  const uid = e.target.value;
                  setCompClipUid(uid);
                  const found = clipAssets.find((c) => c.uid === uid);
                  if (found?.tier) setCompTier(found.tier);
                  setLocalCompStats(null);
                  setCompError("");
                  setCompMessage("");
                }}
              >
                {clipAssets.map((c) => (
                  <option key={c.uid} value={c.uid}>
                    {c.name}
                  </option>
                ))}
              </select>
            </label>
          ) : (
            <label className="ag-field">
              动作 UID
              <input
                type="text"
                aria-label="动作资产 UID"
                placeholder="输入 AnimationClip UID"
                value={compClipUid}
                onChange={(e) => setCompClipUid(e.target.value)}
              />
            </label>
          )}

          {/* Compression Tier Selector */}
          <div style={{ display: "grid", gridTemplateColumns: "repeat(2, minmax(0, 1fr))", gap: "var(--space-2)" }}>
            {(["lossless", "high", "standard", "compact"] as CompressionTier[]).map((tier) => (
              <button
                key={tier}
                type="button"
                aria-pressed={compTier === tier}
                onClick={() => setCompTier(tier)}
                style={{
                  flexDirection: "column",
                  alignItems: "flex-start",
                  padding: "var(--space-2) var(--space-3)",
                  height: "auto",
                }}
              >
                <span style={{ fontWeight: 600 }}>{TIER_META[tier].label}</span>
                <small style={{ color: "var(--text-muted)", fontSize: "var(--text-2xs)" }}>
                  误差容限 {TIER_META[tier].tol}
                </small>
              </button>
            ))}
          </div>

          <div className="ag-row">
            <button
              type="button"
              disabled={!effectiveClipUid || !onInspectCompression || compBusy}
              onClick={() => void handleInspectCompression()}
            >
              {compBusy ? "检测中…" : "检测统计"}
            </button>
            <button
              type="button"
              className="ag-primary"
              disabled={readOnly || !effectiveClipUid || !onSetCompressionTier || compBusy}
              onClick={() => void handleApplyCompressionTier()}
              style={{ flex: 1 }}
            >
              Apply Tier &amp; Re-cook
            </button>
          </div>

          {compError && <p role="alert">{compError}</p>}
          {compMessage && !compError && (
            <small style={{ color: "var(--ok-text)" }}>{compMessage}</small>
          )}

          {/* Stats readout */}
          {effectiveStats ? (
            <div className="ag-item" style={{ gap: "var(--space-3)" }}>
              {/* Visual size bar */}
              <div style={{ display: "flex", flexDirection: "column", gap: "var(--space-1)" }}>
                <div className="ag-row" style={{ justifyContent: "space-between" }}>
                  <span>体积对比</span>
                  <code style={{ color: "var(--ok-text)" }}>
                    {formatBytes(effectiveStats.compressed_bytes)} / {formatBytes(effectiveStats.uncompressed_bytes)}
                  </code>
                </div>
                <div
                  style={{
                    height: "8px",
                    borderRadius: "var(--radius-pill)",
                    background: "var(--surface-3)",
                    overflow: "hidden",
                  }}
                >
                  <div
                    style={{
                      width: `${clamp(
                        effectiveStats.uncompressed_bytes > 0
                          ? (effectiveStats.compressed_bytes / effectiveStats.uncompressed_bytes) * 100
                          : 100,
                        2,
                        100
                      )}%`,
                      height: "100%",
                      background: "var(--kind-anim-graph)",
                      borderRadius: "var(--radius-pill)",
                    }}
                  />
                </div>
              </div>

              {/* 4 KPI cells */}
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                  gap: "var(--space-2)",
                }}
              >
                <div
                  style={{
                    padding: "var(--space-2)",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--surface-0)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <small style={{ display: "block", color: "var(--text-muted)" }}>压缩比</small>
                  <strong style={{ fontFamily: "var(--font-mono)", color: "var(--ok-text)" }}>
                    {effectiveStats.ratio.toFixed(2)}×
                  </strong>
                </div>
                <div
                  style={{
                    padding: "var(--space-2)",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--surface-0)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <small style={{ display: "block", color: "var(--text-muted)" }}>节省体积</small>
                  <strong style={{ fontFamily: "var(--font-mono)", color: "var(--accent-text)" }}>
                    {effectiveStats.uncompressed_bytes > 0
                      ? `${((1 - effectiveStats.compressed_bytes / effectiveStats.uncompressed_bytes) * 100).toFixed(1)}%`
                      : "0.0%"}
                  </strong>
                </div>
                <div
                  style={{
                    padding: "var(--space-2)",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--surface-0)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <small style={{ display: "block", color: "var(--text-muted)" }}>最大位置误差</small>
                  <strong style={{ fontFamily: "var(--font-mono)", color: "var(--text-primary)" }}>
                    {(effectiveStats.max_position_error * 1000).toFixed(3)} mm
                  </strong>
                </div>
                <div
                  style={{
                    padding: "var(--space-2)",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--surface-0)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <small style={{ display: "block", color: "var(--text-muted)" }}>最大旋转误差</small>
                  <strong style={{ fontFamily: "var(--font-mono)", color: "var(--text-primary)" }}>
                    {effectiveStats.max_rotation_error_deg.toFixed(3)}°
                  </strong>
                </div>
              </div>

              {/* Tracks kept / constant / stripped */}
              <div className="ag-row" style={{ justifyContent: "space-between", fontSize: "var(--text-xs)" }}>
                <span style={{ color: "var(--ok-text)" }}>保留轨道 · {effectiveStats.tracks_kept}</span>
                <span style={{ color: "var(--info-text)" }}>常量轨道 · {effectiveStats.tracks_constant}</span>
                <span style={{ color: "var(--text-muted)" }}>剔除轨道 · {effectiveStats.tracks_stripped}</span>
              </div>
              {effectiveStats.keyframes_original != null && effectiveStats.keyframes_kept != null && (
                <small style={{ color: "var(--text-muted)" }}>
                  关键帧：{effectiveStats.keyframes_kept} / {effectiveStats.keyframes_original}
                </small>
              )}
            </div>
          ) : (
            <div className="ag-item">
              <small>点击「检测统计」或「Apply Tier &amp; Re-cook」查看 FLXANM02 量化压缩指标。</small>
            </div>
          )}
        </section>
      )}

      {/* Section 4: Offline Cross-Skeleton Retarget Panel */}
      {section === "retarget" && (
        <section className="ag-section" aria-label="离线跨骨架重定向">
          <div className="ag-row ag-heading">
            <strong>离线跨骨架重定向（IK Rig Retarget）</strong>
          </div>
          <p>通过 `.ikrig.json` 与 `.retarget.json` 将源骨架动作离线重定向并导出为目标 `.anim.toml`。</p>

          <div className="ag-item" style={{ gap: "var(--space-2)" }}>
            {skeletonAssets.length > 0 ? (
              <>
                <label className="ag-field">
                  源骨架
                  <select
                    disabled={readOnly}
                    aria-label="源骨架"
                    value={srcSkel}
                    onChange={(e) => setSrcSkel(e.target.value)}
                  >
                    <option value="">请选择源骨架…</option>
                    {skeletonAssets.map((s) => (
                      <option key={s.uid} value={s.uid}>
                        {s.name}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="ag-field">
                  目标骨架
                  <select
                    disabled={readOnly}
                    aria-label="目标骨架"
                    value={dstSkel}
                    onChange={(e) => setDstSkel(e.target.value)}
                  >
                    <option value="">请选择目标骨架…</option>
                    {skeletonAssets.map((s) => (
                      <option key={s.uid} value={s.uid}>
                        {s.name}
                      </option>
                    ))}
                  </select>
                </label>
              </>
            ) : (
              <>
                <label className="ag-field">
                  源骨架 UID
                  <input
                    type="text"
                    disabled={readOnly}
                    aria-label="源骨架 UID"
                    placeholder="输入源骨架网格 UID"
                    value={srcSkel}
                    onChange={(e) => setSrcSkel(e.target.value)}
                  />
                </label>
                <label className="ag-field">
                  目标骨架 UID
                  <input
                    type="text"
                    disabled={readOnly}
                    aria-label="目标骨架 UID"
                    placeholder="输入目标骨架网格 UID"
                    value={dstSkel}
                    onChange={(e) => setDstSkel(e.target.value)}
                  />
                </label>
              </>
            )}

            {clipAssets.length > 0 ? (
              <label className="ag-field">
                源动作片段
                <select
                  disabled={readOnly}
                  aria-label="源动作片段"
                  value={retargetClip}
                  onChange={(e) => setRetargetClip(e.target.value)}
                >
                  <option value="">请选择源动作…</option>
                  {clipAssets.map((c) => (
                    <option key={c.uid} value={c.uid}>
                      {c.name}
                    </option>
                  ))}
                </select>
              </label>
            ) : (
              <label className="ag-field">
                动作 UID
                <input
                  type="text"
                  disabled={readOnly}
                  aria-label="源动作片段 UID"
                  placeholder="输入源 AnimationClip UID"
                  value={retargetClip}
                  onChange={(e) => setRetargetClip(e.target.value)}
                />
              </label>
            )}

            <label className="ag-field">
              源 IK Rig
              <input
                type="text"
                disabled={readOnly}
                aria-label="源 ikrig.json 路径"
                placeholder="assets/rigs/source.ikrig.json"
                value={srcIkRigPath}
                onChange={(e) => setSrcIkRigPath(e.target.value)}
              />
            </label>
            <label className="ag-field">
              目标 IK Rig
              <input
                type="text"
                disabled={readOnly}
                aria-label="目标 ikrig.json 路径"
                placeholder="assets/rigs/target.ikrig.json"
                value={dstIkRigPath}
                onChange={(e) => setDstIkRigPath(e.target.value)}
              />
            </label>
            <label className="ag-field">
              重定向配置
              <input
                type="text"
                disabled={readOnly}
                aria-label="retarget.json 路径"
                placeholder="assets/rigs/profile.retarget.json"
                value={profilePath}
                onChange={(e) => setProfilePath(e.target.value)}
              />
            </label>
            <label className="ag-field">
              输出路径
              <input
                type="text"
                disabled={readOnly}
                aria-label="输出 anim.toml 路径"
                aria-invalid={outputPathInvalid}
                placeholder="assets/animations/out.anim.toml"
                value={outputPath}
                onChange={(e) => setOutputPath(e.target.value)}
              />
            </label>
            {outputPathInvalid && <small role="alert">输出路径必须以 .anim.toml 结尾。</small>}

            <label className="ag-field">
              采样率 Hz
              <input
                type="number"
                disabled={readOnly}
                min={1}
                max={240}
                step={1}
                value={sampleRate}
                onChange={(e) => {
                  const n = e.target.valueAsNumber;
                  if (Number.isFinite(n)) setSampleRate(clamp(n, 1, 240));
                }}
              />
            </label>
          </div>

          {/* Inline Chain Mapping Preview */}
          <details className="ag-item">
            <summary style={{ cursor: "pointer", fontSize: "var(--text-xs)", color: "var(--accent-text)" }}>
              骨骼链映射预览（{chains.length} 条链）
            </summary>
            <div style={{ display: "flex", flexDirection: "column", gap: "var(--space-2)", marginTop: "var(--space-2)" }}>
              {chains.map((ch, idx) => (
                <div key={idx} className="ag-row" style={{ gap: "var(--space-1)" }}>
                  <input
                    type="text"
                    disabled={readOnly}
                    aria-label={`源链 ${idx + 1}`}
                    value={ch.source_chain}
                    onChange={(e) =>
                      setChains((prev) =>
                        prev.map((item, i) => (i === idx ? { ...item, source_chain: e.target.value } : item))
                      )
                    }
                    style={{ flex: 1 }}
                  />
                  <span style={{ color: "var(--text-muted)" }}>→</span>
                  <input
                    type="text"
                    disabled={readOnly}
                    aria-label={`目标链 ${idx + 1}`}
                    value={ch.target_chain}
                    onChange={(e) =>
                      setChains((prev) =>
                        prev.map((item, i) => (i === idx ? { ...item, target_chain: e.target.value } : item))
                      )
                    }
                    style={{ flex: 1 }}
                  />
                  <input
                    type="number"
                    disabled={readOnly}
                    aria-label={`链 ${idx + 1} IK 权重`}
                    title="IK Blend (0..1)"
                    min={0}
                    max={1}
                    step={0.1}
                    value={ch.ik_blend ?? 0}
                    onChange={(e) => {
                      const n = e.target.valueAsNumber;
                      if (Number.isFinite(n)) {
                        setChains((prev) =>
                          prev.map((item, i) => (i === idx ? { ...item, ik_blend: clamp(n, 0, 1) } : item))
                        );
                      }
                    }}
                    style={{ width: "56px" }}
                  />
                  {!readOnly && (
                    <button
                      type="button"
                      className="ag-remove"
                      aria-label={`删除链映射 ${idx + 1}`}
                      onClick={() => setChains((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      ×
                    </button>
                  )}
                </div>
              ))}
              {!readOnly && (
                <button
                  type="button"
                  onClick={() =>
                    setChains((prev) => [
                      ...prev,
                      { source_chain: "NewChain", target_chain: "NewChain", ik_blend: 0, rotation_alpha: 1 },
                    ])
                  }
                >
                  ＋ 添加链映射
                </button>
              )}
            </div>
          </details>

          <button
            type="button"
            className="ag-primary"
            disabled={readOnly || !onRunRetarget || retargetBusy || outputPathInvalid}
            onClick={() => void handleRunRetarget()}
          >
            {retargetBusy ? "正在重定向求解…" : "执行离线重定向并导出"}
          </button>

          {retargetError && <p role="alert">{retargetError}</p>}

          {effectiveRetargetResult && (
            <div
              className="ag-item"
              style={{
                borderColor: effectiveRetargetResult.ok ? "var(--ok-border)" : "var(--danger-border)",
              }}
            >
              <div className="ag-row" style={{ justifyContent: "space-between" }}>
                <strong
                  style={{
                    fontSize: "var(--text-xs)",
                    color: effectiveRetargetResult.ok ? "var(--ok-text)" : "var(--danger-text)",
                  }}
                >
                  {effectiveRetargetResult.ok ? "重定向完成" : "重定向失败"}
                </strong>
                {effectiveRetargetResult.frames_sampled != null && (
                  <code>{effectiveRetargetResult.frames_sampled} 帧</code>
                )}
              </div>
              {effectiveRetargetResult.output_path && (
                <code>输出：{effectiveRetargetResult.output_path}</code>
              )}
              {effectiveRetargetResult.message && <small>{effectiveRetargetResult.message}</small>}
              {effectiveRetargetResult.pelvis_height_ratio != null && (
                <small style={{ color: "var(--text-secondary)" }}>
                  骨盆高度比 {effectiveRetargetResult.pelvis_height_ratio.toFixed(3)} · 根缩放{" "}
                  {(effectiveRetargetResult.effective_root_scale ?? 1).toFixed(3)} · 最大末端误差{" "}
                  {((effectiveRetargetResult.max_end_effector_error ?? 0) * 1000).toFixed(2)} mm
                </small>
              )}
              {effectiveRetargetResult.chain_reports && effectiveRetargetResult.chain_reports.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: "var(--space-1)" }}>
                  {effectiveRetargetResult.chain_reports.map((cr) => (
                    <div
                      key={cr.chain_name}
                      className="ag-row"
                      style={{ justifyContent: "space-between", fontSize: "var(--text-2xs)" }}
                    >
                      <span>{cr.chain_name}</span>
                      <code>
                        max {(cr.max_end_effector_error * 1000).toFixed(2)} mm / mean{" "}
                        {(cr.mean_end_effector_error * 1000).toFixed(2)} mm
                      </code>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
