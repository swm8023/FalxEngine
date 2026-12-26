import React, { useEffect, useMemo, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { phaseLabels, sceneReadiness, useStreamProgressStore } from "@/core/streamProgressStore";
import { levelState, useStreamingStore, type CellStatus, type StreamingBudgetSnapshot } from "@/core/streamingStore";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}

function statusBadgeStyle(status: CellStatus): React.CSSProperties {
  switch (status) {
    case "pinned":
      return { background: "#2563eb33", color: "#93c5fd", border: "1px solid #3b82f688" };
    case "active":
      return { background: "#16a34a33", color: "#86efac", border: "1px solid #22c55e88" };
    case "mounted":
      return { background: "#0ea5e933", color: "#7dd3fc", border: "1px solid #38bdf888" };
    case "loading_cell":
      return { background: "#d9770633", color: "#fcd34d", border: "1px solid #f59e0b88" };
    default:
      return { background: "#52525b33", color: "#a1a1aa", border: "1px solid #52525b88" };
  }
}

function BudgetBar({
  label,
  current,
  soft,
  hard,
}: {
  label: string;
  current: number;
  soft: number;
  hard: number;
}) {
  const denom = Math.max(hard, 1);
  const pct = Math.min(100, (current / denom) * 100);
  const color =
    current > hard ? "#ef4444" : current > soft ? "#f59e0b" : "#22c55e";
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 180, flex: 1 }}>
      <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11, color: "#cbd5e1" }}>
        <span>{label}</span>
        <span>
          {formatBytes(current)} / {formatBytes(soft)} (硬上限 {formatBytes(hard)})
        </span>
      </div>
      <div style={{ height: 6, background: "#1e293b", borderRadius: 3, overflow: "hidden" }}>
        <div style={{ width: `${pct}%`, height: "100%", background: color, transition: "width 120ms" }} />
      </div>
    </div>
  );
}

const phaseStatus = { active: "进行中", done: "完成", failed: "失败", stopped: "已停止" };

function StreamingProgress({ budget }: { budget?: StreamingBudgetSnapshot }) {
  const { phases, shader, progress } = useStreamProgressStore();
  const request = useStreamingStore(s => s.request);
  const play = useEditorStore(s => s.playStatus);
  const native = useEditorStore(s => s.bridge?.mode === "native");
  const [expanded, setExpanded] = useState(false);
  const [filter, setFilter] = useState("all");
  const files = budget?.files ?? [];
  const ready = budget && sceneReadiness(budget, phases.frame?.status === "done", shader);
  const background = files.filter(f => !f.required).length;
  return (
    <div style={{ display: "grid", gap: 5, color: "#b6c4d5", fontSize: 11 }}>
      <div style={{ display: "flex", gap: "4px 14px", flexWrap: "wrap" }}>
        {(Object.keys(phaseLabels) as (keyof typeof phaseLabels)[]).map(key => {
          const sample = phases[key];
          const status = key === "play" && play === "paused" ? "已暂停"
            : key === "play" && play === "faulted" ? "异常"
            : sample ? phaseStatus[sample.status] : "—";
          return (
            <span key={key} title={sample?.detail} style={{ color: sample?.status === "failed" ? "#f87171" : undefined }}>
              {phaseLabels[key]} {status}
              {sample?.elapsed != null && sample.elapsed > 0 && ` · ${sample.elapsed} ms`}
              {sample?.status === "active" && sample.detail && " · " + sample.detail}
            </span>
          );
        })}
      </div>
      <div style={{ display: "flex", gap: "4px 12px", alignItems: "center", flexWrap: "wrap" }}>
        {budget && <strong>{ready} · {budget.operation_ready}/{budget.operation_total}</strong>}
        <span style={{ color: shader?.failed ? "#fcd34d" : undefined }}>
          {shader?.message ?? (native ? "Shader 由原生端管理" : phases.engine?.status === "done" ? "Shader 已装入" : "等待内置 Shader")}
          {shader?.failed && <> · 沿用当前程序 <button onClick={() => void useEditorStore.getState().bridge?.compileProjectShaders()}>重试 Shader</button></>}
        </span>
        <span>传输队列 · 等待 {progress.queued} · 读取 {progress.loading} · 已加载 {progress.loaded} · 失败 {progress.failed}</span>
      </div>
      {budget && <details onToggle={e => setExpanded(e.currentTarget.open)}>
        <summary style={{ cursor: "pointer" }}>
          持有文件 {files.length} · 必需 {files.length - background} · 后台 / 预取 {background}
        </summary>
        {expanded && <div style={{ maxHeight: 240, overflow: "auto" }}>
          <select aria-label="流送文件筛选" value={filter} onChange={e => setFilter(e.target.value)}>
            <option value="all">所有文件</option>
            <option value="operation">当前操作</option>
            <option value="required">必需</option>
            <option value="background">后台 / 预取</option>
            <option value="failed">失败</option>
          </select>
          {files.filter(f => filter === "all" || (filter === "operation" && f.in_operation)
            || (filter === "required" && f.required) || (filter === "background" && !f.required)
            || (filter === "failed" && f.failure)).map(file => (
            <details key={file.uid} style={{ padding: "4px 0", borderBottom: "1px solid #303640", overflowWrap: "anywhere" }}>
              <summary style={{ cursor: "pointer" }}>
                {file.kind} · {file.uid.slice(0, 8)} · {file.stage} → {file.target}
                {file.in_operation && " · 当前操作"}{file.required ? " · 必需" : " · 后台"}
                {" · "}持有者 {file.owners.length}
                {file.failure && <span style={{ color: "#f87171" }}> · {file.failure}</span>}
              </summary>
              <div>UID {file.uid} · 版本 {file.version ?? "—"} · 最近需求帧 {file.last_active_frame ?? "—"}</div>
              <div>CPU {file.cpu_bytes == null ? "—" : formatBytes(file.cpu_bytes)} · VRAM {file.vram_bytes == null ? "—" : formatBytes(file.vram_bytes)}</div>
              {file.failure && <button onClick={() => request(file.uid, "retry_asset")}>重试文件</button>}
              {file.owners.map((owner, index) => <div key={index}>World / 实例 · {owner}</div>)}
            </details>
          ))}
        </div>}
      </details>}
    </div>
  );
}

export function StreamingPanel() {
  const snapshot = useStreamingStore((s) => s.snapshot);
  const analysis = useStreamingStore((s) => s.analysis);
  const analyzing = useStreamingStore((s) => s.analyzing);
  const analyzeError = useStreamingStore((s) => s.analyzeError);
  const lastEvictedCount = useStreamingStore((s) => s.lastEvictedCount);
  const refresh = useStreamingStore((s) => s.refresh);
  const setMode = useStreamingStore((s) => s.setMode);
  const request = useStreamingStore((s) => s.request);
  const pinCell = useStreamingStore((s) => s.pinCell);
  const unloadCell = useStreamingStore((s) => s.unloadCell);
  const setDataLayer = useStreamingStore((s) => s.setDataLayer);
  const evictUnused = useStreamingStore((s) => s.evictUnused);
  const runAnalyze = useStreamingStore((s) => s.runAnalyze);

  const [tab, setTab] = useState<"cells" | "groups" | "analyze">("cells");
  const [bucketFilter, setBucketFilter] = useState<string>("all");

  useEffect(() => {
    refresh();
    const timer = window.setInterval(refresh, 400);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const filteredCells = useMemo(() => {
    if (!snapshot) return [];
    if (bucketFilter === "all") return snapshot.cells;
    const range = Number(bucketFilter);
    return snapshot.cells.filter((b) => Math.round(b.bucket_range) === Math.round(range));
  }, [snapshot, bucketFilter]);

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        height: "100%",
        padding: 8,
        gap: 8,
        fontSize: 12,
        color: "#e2e8f0",
        overflow: "auto",
      }}
    >
      <StreamingProgress budget={snapshot?.budget} />
      {/* Top Control Bar */}
      <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
        <label style={{ display: "inline-flex", alignItems: "center", gap: 4, cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={snapshot?.camera_streaming_enabled ?? true}
            disabled={!snapshot || (!snapshot.is_partitioned && snapshot.levels.length === 0)}
            onChange={(e) =>
              setMode(
                e.target.checked,
                snapshot?.load_all_override ?? false,
                snapshot?.global_radius_scale ?? 1.0
              )
            }
          />
          视口相机流送
        </label>

        <label style={{ display: "inline-flex", alignItems: "center", gap: 4, cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={snapshot?.load_all_override ?? false}
            disabled={!snapshot || (!snapshot.is_partitioned && snapshot.levels.length === 0)}
            onChange={(e) =>
              setMode(
                snapshot?.camera_streaming_enabled ?? true,
                e.target.checked,
                snapshot?.global_radius_scale ?? 1.0
              )
            }
          />
          加载当前世界全部 Cell
        </label>

        <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
          距离倍率 {(snapshot?.global_radius_scale ?? 1).toFixed(1)}x
          <input
            type="range"
            min={0.5}
            max={3.0}
            step={0.1}
            disabled={!snapshot || (!snapshot.is_partitioned && snapshot.levels.length === 0)}
            value={snapshot?.global_radius_scale ?? 1.0}
            onChange={(e) =>
              setMode(
                snapshot?.camera_streaming_enabled ?? true,
                snapshot?.load_all_override ?? false,
                Number(e.target.value)
              )
            }
            style={{ width: 90 }}
          />
        </label>

        <button
          onClick={evictUnused}
          style={{
            padding: "3px 8px",
            background: "#334155",
            color: "#f8fafc",
            border: "1px solid #475569",
            borderRadius: 4,
            cursor: "pointer",
          }}
        >
          立即回收零引用资源{lastEvictedCount != null ? ` (${lastEvictedCount})` : ""}
        </button>

        <button
          onClick={() => {
            setTab("analyze");
            void runAnalyze("web");
          }}
          disabled={analyzing}
          style={{
            padding: "3px 8px",
            background: "#1d4ed8",
            color: "#ffffff",
            border: "1px solid #2563eb",
            borderRadius: 4,
            cursor: "pointer",
          }}
        >
          {analyzing ? "分析中…" : "依赖与包体分析"}
        </button>

        <div style={{ marginLeft: "auto", display: "flex", gap: 4 }}>
          {(["cells", "groups", "analyze"] as const).map((t) => (
            <button
              key={t}
              onClick={() => setTab(t)}
              style={{
                padding: "2px 8px",
                borderRadius: 4,
                border: "1px solid #475569",
                background: tab === t ? "#0f172a" : "transparent",
                color: tab === t ? "#38bdf8" : "#94a3b8",
                cursor: "pointer",
              }}
            >
              {t === "cells" ? "Level / Cell" : t === "groups" ? "HLOD 切分组" : "Analyze 报告"}
            </button>
          ))}
        </div>
      </div>

      {/* Budget & Residency Telemetry */}
      {snapshot && (
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            gap: 12,
            padding: 6,
            background: "#0f172a88",
            border: "1px solid #1e293b",
            borderRadius: 4,
          }}
        >
          <BudgetBar
            label="CPU 缓存"
            current={snapshot.budget.cpu_bytes}
            soft={snapshot.budget.soft_cpu_bytes}
            hard={snapshot.budget.hard_cpu_bytes}
          />
          <BudgetBar
            label="GPU 估算 VRAM"
            current={snapshot.budget.vram_bytes}
            soft={snapshot.budget.soft_vram_bytes}
            hard={snapshot.budget.hard_vram_bytes}
          />
          <div style={{ display: "flex", alignItems: "center", gap: 10, fontSize: 11, color: "#94a3b8" }}>
            <span>租约: {snapshot.budget.active_leases}</span>
            <span>宽限队: {snapshot.budget.grace_count}</span>
            <span style={{ color: snapshot.budget.required_failed_count > 0 ? "#f87171" : "#94a3b8" }}>
              失败: {snapshot.budget.failed_count} (必需 {snapshot.budget.required_failed_count})
            </span>
          </div>
        </div>
      )}


      {/* DataLayer Quick Controls */}
      {snapshot && snapshot.data_layers.length > 0 && (
        <div style={{ display: "flex", flexWrap: "wrap", gap: 12, alignItems: "center", fontSize: 11 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <span style={{ color: "#94a3b8" }}>DataLayers:</span>
            {snapshot.data_layers.map((dl) => (
              <label key={dl.id} style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                <input
                  type="checkbox"
                  checked={dl.active}
                  onChange={(e) => setDataLayer(dl.name, e.target.checked)}
                />
                {dl.name}
              </label>
            ))}
          </div>
        </div>
      )}

      {/* Main Content Tabs */}
      {tab === "cells" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 6, flex: 1 }}>
          {snapshot?.levels.map((level) => (
            <div key={level.path} style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 8, padding: "6px 0", borderBottom: "1px solid var(--border)" }}>
              <strong title={level.scene}>{level.name} · #{level.path}</strong>
              <span style={{ color: level.failure ? "#f87171" : level.active ? "#4ade80" : "#94a3b8" }}>
                {levelState(level)}
              </span>
              <span>Hard {level.hard_ready}/{level.hard_total}</span>
              <span style={{ marginLeft: "auto" }}>{level.loads ? `加载 ×${level.loads}` : level.requested && !level.pins ? "流送" : ""}</span>
              <button onClick={() => request(level.path, level.loads ? "unload" : "load")}>
                {level.loads ? "卸载" : "加载"}
              </button>
              <button onClick={() => request(level.path, level.pins ? "unpin" : "pin")}>
                {level.pins ? `解除固定 ×${level.pins}` : "固定整个 Level"}
              </button>
              {level.failure && <><button onClick={() => request(level.path, "retry")}>重试</button><span style={{ color: "#f87171" }}>{level.failure}</span></>}
            </div>
          ))}
          {!snapshot || snapshot.cells.length === 0 ? (
            <div style={{ color: "#94a3b8", padding: 12 }}>
              编辑视口整文件挂载。配置分区后，Play 和发布版按 Cell 加载，外部 Level 由放置实体的设置决定。
            </div>
          ) : (
            <>
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11 }}>
                <span style={{ color: "#94a3b8" }}>数值距离桶筛选:</span>
                <button
                  onClick={() => setBucketFilter("all")}
                  style={{
                    padding: "1px 6px",
                    borderRadius: 3,
                    border: "1px solid #475569",
                    background: bucketFilter === "all" ? "#2563eb44" : "transparent",
                    color: "#e2e8f0",
                    cursor: "pointer",
                  }}
                >
                  全部 ({snapshot.cells.length})
                </button>
                {snapshot.buckets.map((range) => (
                  <button
                    key={range}
                    onClick={() => setBucketFilter(String(range))}
                    style={{
                      padding: "1px 6px",
                      borderRadius: 3,
                      border: "1px solid #475569",
                      background: bucketFilter === String(range) ? "#2563eb44" : "transparent",
                      color: "#e2e8f0",
                      cursor: "pointer",
                    }}
                  >
                    {range}m
                  </button>
                ))}
              </div>
              <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 11 }}>
                <thead>
                  <tr style={{ textAlign: "left", borderBottom: "1px solid #334155", color: "#94a3b8" }}>
                    <th style={{ padding: "4px 6px" }}>Cell</th>
                    <th style={{ padding: "4px 6px" }}>距离桶</th>
                    <th style={{ padding: "4px 6px" }}>状态</th>
                    <th style={{ padding: "4px 6px" }}>当前距离 / 加载距</th>
                    <th style={{ padding: "4px 6px" }}>实体数</th>
                    <th style={{ padding: "4px 6px" }}>估算显存</th>
                    <th style={{ padding: "4px 6px" }}>操作</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredCells.map((b) => (
                    <tr key={b.cell_id} style={{ borderBottom: "1px solid #1e293b" }}>
                      <td style={{ padding: "4px 6px" }}>
                        <span>{b.label || `Cell ${b.cell_id}`}</span>
                        {b.always_loaded && (
                          <span
                            style={{
                              marginLeft: 6,
                              padding: "0 4px",
                              borderRadius: 3,
                              fontSize: 9,
                              background: "#f59e0b33",
                              color: "#fcd34d",
                              border: "1px solid #f59e0b66",
                            }}
                          >
                            Always
                          </span>
                        )}
                        {b.is_manual && !b.always_loaded && (
                          <span
                            style={{
                              marginLeft: 6,
                              padding: "0 4px",
                              borderRadius: 3,
                              fontSize: 9,
                              background: "#10b98133",
                              color: "#6ee7b7",
                              border: "1px solid #10b98166",
                            }}
                          >
                            Manual
                          </span>
                        )}
                      </td>
                      <td style={{ padding: "4px 6px" }}>{b.bucket_range}m</td>
                      <td style={{ padding: "4px 6px" }}>
                        <span
                          style={{
                            ...statusBadgeStyle(b.status),
                            padding: "1px 6px",
                            borderRadius: 3,
                            fontSize: 10,
                          }}
                        >
                          {b.status}
                        </span>
                      </td>
                      <td style={{ padding: "4px 6px" }}>
                        {b.last_distance >= 0 ? `${b.last_distance.toFixed(1)}m` : "—"} / {b.load_range.toFixed(0)}m
                      </td>
                      <td style={{ padding: "4px 6px" }}>{b.entity_count}</td>
                      <td style={{ padding: "4px 6px" }}>{formatBytes(b.estimated_gpu_bytes)}</td>
                      <td style={{ padding: "4px 6px", display: "flex", gap: 4 }}>
                        {b.failure && <button title={b.failure} onClick={() => request(String(b.cell_id), "retry_cell")}>重试</button>}
                        <button
                          onClick={() => pinCell(b.cell_id, b.manual_pin_count === 0)}
                          style={{
                            padding: "1px 6px",
                            borderRadius: 3,
                            border: "1px solid #475569",
                            background: b.manual_pin_count > 0 ? "#2563eb66" : "#1e293b",
                            color: "#e2e8f0",
                            cursor: "pointer",
                          }}
                        >
                          {b.manual_pin_count > 0 ? "Unpin" : "Pin"}
                        </button>
                        <button
                          onClick={() => unloadCell(b.cell_id)}
                          disabled={b.always_loaded}
                          title={b.always_loaded ? "always_loaded 常驻盒不可卸载" : "卸载当前 Cell"}
                          style={{
                            padding: "1px 6px",
                            borderRadius: 3,
                            border: "1px solid #7f1d1d",
                            background: b.always_loaded ? "#1e293b" : "#450a0a",
                            color: b.always_loaded ? "#64748b" : "#fca5a5",
                            cursor: b.always_loaded ? "not-allowed" : "pointer",
                          }}
                        >
                          卸载
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </>
          )}
        </div>
      )}

      {tab === "groups" && (
        <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 11 }}>
          <thead>
            <tr style={{ textAlign: "left", borderBottom: "1px solid #334155", color: "#94a3b8" }}>
              <th style={{ padding: "4px 6px" }}>Group ID</th>
              <th style={{ padding: "4px 6px" }}>父级 Group</th>
              <th style={{ padding: "4px 6px" }}>切分态 (is_split)</th>
              <th style={{ padding: "4px 6px" }}>子级就绪</th>
              <th style={{ padding: "4px 6px" }}>HLOD 就绪</th>
              <th style={{ padding: "4px 6px" }}>手动 Pin</th>
            </tr>
          </thead>
          <tbody>
            {(snapshot?.groups ?? []).map((g) => (
              <tr key={g.group_id} style={{ borderBottom: "1px solid #1e293b" }}>
                <td style={{ padding: "4px 6px" }}>#{g.group_id}</td>
                <td style={{ padding: "4px 6px", color: "#94a3b8" }}>
                  {g.parent_group_id != null ? `#${g.parent_group_id}` : "根级"}
                </td>
                <td style={{ padding: "4px 6px", color: g.is_split ? "#86efac" : "#93c5fd" }}>
                  {g.is_split ? "已切分（显示精细子级）" : "聚合态（显示当前 HLOD）"}
                </td>
                <td style={{ padding: "4px 6px" }}>
                  {g.ready_children} / {g.total_children}
                </td>
                <td style={{ padding: "4px 6px" }}>
                  {g.self_ready ? "GpuReady" : g.wants_proxy_reload ? "重载中…" : "未就绪"}
                </td>
                <td style={{ padding: "4px 6px" }}>{g.manual_pin_count}</td>
              </tr>
            ))}
            {(!snapshot || snapshot.groups.length === 0) && (
              <tr>
                <td colSpan={6} style={{ padding: 10, color: "#94a3b8" }}>
                  当前世界未声明 <code>falx.lod</code> HLOD 替换组。
                </td>
              </tr>
            )}
          </tbody>
        </table>
      )}

      {tab === "analyze" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 6, fontSize: 11 }}>
          {analyzeError && <div style={{ color: "#f87171" }}>分析失败: {analyzeError}</div>}
          {!analysis && !analyzing && (
            <div style={{ color: "#94a3b8" }}>点击上方“依赖与包体分析”按钮查询工程首屏必载、分桶占比、重复与孤儿资产。</div>
          )}
          {analysis && (
            <>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 14 }}>
                <span>总资产: {analysis.total_assets}</span>
                <span>总包体: {formatBytes(analysis.total_cooked_bytes)}</span>
                <span>首屏必载: {formatBytes(analysis.startup_required_bytes)}</span>
                <span>首屏初始流送: {formatBytes(analysis.startup_initial_stream_bytes)}</span>
                <span style={{ color: "#86efac" }}>
                  隐藏/延迟节省: {formatBytes(analysis.hidden_deferred_bytes)}
                </span>
                <span>重复组: {analysis.duplicate_content_groups.length}</span>
                <span>孤儿资产: {analysis.orphan_assets.length}</span>
                <span style={{ color: analysis.large_asset_warnings.length > 0 ? "#fbbf24" : "#94a3b8" }}>
                  超大资产预警 (&gt;16MiB): {analysis.large_asset_warnings.length}
                </span>
              </div>
              {analysis.buckets.length > 0 && (
                <div>
                  <div style={{ color: "#94a3b8", marginBottom: 4 }}>数值距离桶统计:</div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
                    {analysis.buckets.map((b) => (
                      <span
                        key={b.bucket_range_m}
                        style={{
                          padding: "2px 8px",
                          background: "#1e293b",
                          borderRadius: 4,
                          border: "1px solid #334155",
                        }}
                      >
                        {b.bucket_range_m}m: {b.cell_count} Cell · {b.entity_count} 实体 ·{" "}
                        {formatBytes(b.estimated_bytes)}
                      </span>
                    ))}
                  </div>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
