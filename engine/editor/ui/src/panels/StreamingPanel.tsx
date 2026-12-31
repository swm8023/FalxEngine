import React, { useEffect, useMemo, useState } from "react";
import { Icon } from "@/components/Icon";
import { SliderInput } from "@/components/properties/SliderInput";
import { Badge, Banner, Button, Chip, EmptyState, Pill } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { phaseLabels, sceneReadiness, useStreamProgressStore } from "@/core/streamProgressStore";
import {
  levelState,
  useStreamingStore,
  type CellStatus,
  type StreamingBudgetSnapshot,
} from "@/core/streamingStore";
import "@/styles/streaming.css";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}

function statusBadgeTone(status: CellStatus): "accent" | "ok" | "info" | "warn" | undefined {
  switch (status) {
    case "pinned":
      return "accent";
    case "active":
      return "ok";
    case "mounted":
      return "info";
    case "loading_cell":
      return "warn";
    default:
      return undefined;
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
  const tone = current > hard ? "danger" : current > soft ? "warn" : "ok";
  return (
    <div className="budget-item">
      <div className="budget-head">
        <span>{label}</span>
        <span className="mono-num">
          {formatBytes(current)} / {formatBytes(soft)} (硬上限 {formatBytes(hard)})
        </span>
      </div>
      <div className="budget-track">
        <div className={`budget-fill ${tone}`} style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}

const phaseStatus = { active: "进行中", done: "完成", failed: "失败", stopped: "已停止" };

function StreamingProgress({ budget }: { budget?: StreamingBudgetSnapshot }) {
  const { phases, shader, progress } = useStreamProgressStore();
  const request = useStreamingStore((s) => s.request);
  const play = useEditorStore((s) => s.playStatus);
  const native = useEditorStore((s) => s.bridge?.mode === "native");
  const [expanded, setExpanded] = useState(false);
  const [filter, setFilter] = useState("all");
  const files = budget?.files ?? [];
  const ready = budget && sceneReadiness(budget, phases.frame?.status === "done", shader);
  const background = files.filter((f) => !f.required).length;

  const visibleFiles = useMemo(
    () =>
      files.filter(
        (f) =>
          filter === "all" ||
          (filter === "operation" && f.in_operation) ||
          (filter === "required" && f.required) ||
          (filter === "background" && !f.required) ||
          (filter === "failed" && f.failure)
      ),
    [files, filter]
  );

  return (
    <div className="stream-progress-card">
      <div className="stream-phase-strip">
        {(Object.keys(phaseLabels) as (keyof typeof phaseLabels)[]).map((key) => {
          const sample = phases[key];
          const status =
            key === "play" && play === "paused"
              ? "已暂停"
              : key === "play" && play === "faulted"
              ? "异常"
              : sample
              ? phaseStatus[sample.status]
              : "—";
          const phaseClass =
            sample?.status === "failed"
              ? " failed"
              : sample?.status === "done"
              ? " done"
              : sample?.status === "active"
              ? " active"
              : "";
          return (
            <span key={key} title={sample?.detail} className={`stream-phase-item${phaseClass}`}>
              {phaseLabels[key]} {status}
              {sample?.elapsed != null && sample.elapsed > 0 && ` · ${sample.elapsed} ms`}
              {sample?.status === "active" && sample.detail && " · " + sample.detail}
            </span>
          );
        })}
      </div>

      <div className="stream-summary-row">
        {budget && (
          <Pill tone={budget.required_failed_count > 0 ? "danger" : "ok"} dot>
            {ready} · {budget.operation_ready}/{budget.operation_total}
          </Pill>
        )}
        <span className={shader?.failed ? "stream-summary-warn" : undefined}>
          {shader?.message ??
            (native
              ? "Shader 由原生端管理"
              : phases.engine?.status === "done"
              ? "Shader 已装入"
              : "等待内置 Shader")}
          {shader?.failed && (
            <>
              {" · 沿用当前程序 "}
              <Button
                size="sm"
                onClick={() => void useEditorStore.getState().bridge?.compileProjectShaders()}
              >
                重试 Shader
              </Button>
            </>
          )}
        </span>
        <span className="mono-num">
          传输队列 · 等待 {progress.queued} · 读取 {progress.loading} · 已加载 {progress.loaded} · 失败{" "}
          {progress.failed}
        </span>
      </div>

      {budget && (
        <details className="stream-files-details" onToggle={(e) => setExpanded(e.currentTarget.open)}>
          <summary>
            持有文件 {files.length} · 必需 {files.length - background} · 后台 / 预取 {background}
          </summary>
          {expanded && (
            <div className="stream-files-body">
              <div className="stream-files-filter">
                <select
                  aria-label="流送文件筛选"
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                >
                  <option value="all">所有文件</option>
                  <option value="operation">当前操作</option>
                  <option value="required">必需</option>
                  <option value="background">后台 / 预取</option>
                  <option value="failed">失败</option>
                </select>
                <span className="stream-text-muted">共 {visibleFiles.length} 项</span>
              </div>
              {visibleFiles.map((file) => (
                <details key={file.uid} className="stream-file-entry">
                  <summary>
                    {file.kind} · {file.uid.slice(0, 8)} · {file.stage} → {file.target}
                    {file.in_operation && " · 当前操作"}
                    {file.required ? " · 必需" : " · 后台"}
                    {" · "}持有者 {file.owners.length}
                    {file.failure && <span className="stream-text-danger"> · {file.failure}</span>}
                  </summary>
                  <div className="stream-file-meta">
                    <div>
                      UID {file.uid} · 版本 {file.version ?? "—"} · 最近需求帧{" "}
                      {file.last_active_frame ?? "—"}
                    </div>
                    <div>
                      CPU {file.cpu_bytes == null ? "—" : formatBytes(file.cpu_bytes)} · VRAM{" "}
                      {file.vram_bytes == null ? "—" : formatBytes(file.vram_bytes)}
                    </div>
                    {file.failure && (
                      <div>
                        <Button size="sm" onClick={() => request(file.uid, "retry_asset")}>
                          重试文件
                        </Button>
                      </div>
                    )}
                    {file.owners.map((owner, index) => (
                      <div key={index}>World / 实例 · {owner}</div>
                    ))}
                  </div>
                </details>
              ))}
            </div>
          )}
        </details>
      )}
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

  const modeDisabled = !snapshot || (!snapshot.is_partitioned && snapshot.levels.length === 0);

  return (
    <div id="streaming-panel" className="stream-panel">
      {/* Top Control Bar */}
      <div className="stream-toolbar">
        <label className="fx-checkbox">
          <input
            type="checkbox"
            checked={snapshot?.camera_streaming_enabled ?? true}
            disabled={modeDisabled}
            onChange={(e) =>
              setMode(
                e.target.checked,
                snapshot?.load_all_override ?? false,
                snapshot?.global_radius_scale ?? 1.0
              )
            }
          />
          <span>视口相机流送</span>
        </label>

        <label className="fx-checkbox">
          <input
            type="checkbox"
            checked={snapshot?.load_all_override ?? false}
            disabled={modeDisabled}
            onChange={(e) =>
              setMode(
                snapshot?.camera_streaming_enabled ?? true,
                e.target.checked,
                snapshot?.global_radius_scale ?? 1.0
              )
            }
          />
          <span>加载当前世界全部 Cell</span>
        </label>

        <div className="stream-scale-control">
          <span>距离倍率</span>
          <div className="stream-scale-slider">
            <SliderInput
              value={snapshot?.global_radius_scale ?? 1.0}
              min={0.5}
              max={3.0}
              step={0.1}
              precision={1}
              disabled={modeDisabled}
              label="流送距离倍率"
              onChange={(val) =>
                setMode(
                  snapshot?.camera_streaming_enabled ?? true,
                  snapshot?.load_all_override ?? false,
                  val
                )
              }
            />
          </div>
        </div>

        <Button size="sm" onClick={evictUnused}>
          <Icon name="refresh" size="sm" />
          <span>立即回收零引用资源{lastEvictedCount != null ? ` (${lastEvictedCount})` : ""}</span>
        </Button>

        <Button
          size="sm"
          variant="primary"
          disabled={analyzing}
          onClick={() => {
            setTab("analyze");
            void runAnalyze("web");
          }}
        >
          <Icon name="activity" size="sm" />
          <span>{analyzing ? "分析中…" : "依赖与包体分析"}</span>
        </Button>

        <div className="stream-toolbar-spacer">
          <div className="sub-tabs" role="tablist" aria-label="流送监控子视图">
            {(["cells", "groups", "analyze"] as const).map((t) => (
              <button
                key={t}
                type="button"
                role="tab"
                aria-selected={tab === t}
                className={`sub-tab-btn${tab === t ? " active" : ""}`}
                onClick={() => setTab(t)}
              >
                {t === "cells" ? "Level / Cell" : t === "groups" ? "HLOD 切分组" : "Analyze 报告"}
              </button>
            ))}
          </div>
        </div>
      </div>

      <div className="stream-scroll">
        <StreamingProgress budget={snapshot?.budget} />

        {/* Budget & Residency Telemetry */}
        {snapshot && (
          <div className="stream-budget-strip">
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
            <div className="stream-telemetry-chips">
              <Badge>租约 {snapshot.budget.active_leases}</Badge>
              <Badge>宽限队 {snapshot.budget.grace_count}</Badge>
              <Badge tone={snapshot.budget.required_failed_count > 0 ? "danger" : undefined}>
                失败 {snapshot.budget.failed_count} (必需 {snapshot.budget.required_failed_count})
              </Badge>
            </div>
          </div>
        )}

        {/* DataLayer Quick Controls */}
        {snapshot && snapshot.data_layers.length > 0 && (
          <div className="stream-datalayers">
            <span className="stream-datalayers-label">DataLayers:</span>
            {snapshot.data_layers.map((dl) => (
              <label key={dl.id} className="fx-checkbox">
                <input
                  type="checkbox"
                  checked={dl.active}
                  onChange={(e) => setDataLayer(dl.name, e.target.checked)}
                />
                <span>{dl.name}</span>
              </label>
            ))}
          </div>
        )}

        {/* Main Content Tabs */}
        {tab === "cells" && (
          <div className="stream-section">
            {snapshot && snapshot.levels.length > 0 && (
              <div className="stream-level-list">
                {snapshot.levels.map((level) => (
                  <div key={level.path} className="stream-level-row">
                    <Icon name="map" size="sm" />
                    <span className="stream-level-name" title={level.scene}>
                      {level.name} · #{level.path}
                    </span>
                    <Badge tone={level.failure ? "danger" : level.active ? "ok" : undefined}>
                      {levelState(level)}
                    </Badge>
                    <span className="mono-num stream-text-muted">
                      Hard {level.hard_ready}/{level.hard_total}
                    </span>
                    {level.failure && (
                      <span className="stream-text-danger">{level.failure}</span>
                    )}
                    <div className="stream-level-actions">
                      <span className="stream-text-muted">
                        {level.loads
                          ? `加载 ×${level.loads}`
                          : level.requested && !level.pins
                          ? "流送"
                          : ""}
                      </span>
                      <Button
                        size="sm"
                        onClick={() => request(level.path, level.loads ? "unload" : "load")}
                      >
                        {level.loads ? "卸载" : "加载"}
                      </Button>
                      <Button
                        size="sm"
                        variant={level.pins ? "primary" : "default"}
                        onClick={() => request(level.path, level.pins ? "unpin" : "pin")}
                      >
                        {level.pins ? `解除固定 ×${level.pins}` : "固定整个 Level"}
                      </Button>
                      {level.failure && (
                        <Button size="sm" variant="danger" onClick={() => request(level.path, "retry")}>
                          重试
                        </Button>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}

            {!snapshot || snapshot.cells.length === 0 ? (
              <EmptyState
                icon="globe"
                title="当前世界未启用空间分区"
                description="编辑视口整文件挂载。配置分区后，Play 和发布版按 Cell 加载，外部 Level 由放置实体的设置决定。"
              />
            ) : (
              <>
                <div className="stream-filter-bar">
                  <span>数值距离桶筛选:</span>
                  <Chip
                    active={bucketFilter === "all"}
                    count={snapshot.cells.length}
                    onClick={() => setBucketFilter("all")}
                  >
                    全部
                  </Chip>
                  {snapshot.buckets.map((range) => (
                    <Chip
                      key={range}
                      active={bucketFilter === String(range)}
                      onClick={() => setBucketFilter(String(range))}
                    >
                      {range}m
                    </Chip>
                  ))}
                </div>

                <div className="fx-table-wrap">
                  <table className="fx-table">
                    <thead>
                      <tr>
                        <th>Cell</th>
                        <th className="num">距离桶</th>
                        <th>状态</th>
                        <th className="num">当前距离 / 加载距</th>
                        <th className="num">实体数</th>
                        <th className="num">估算显存</th>
                        <th>操作</th>
                      </tr>
                    </thead>
                    <tbody>
                      {filteredCells.map((b) => (
                        <tr key={b.cell_id}>
                          <td>
                            <span className="stream-cell-name">
                              <span>{b.label || `Cell ${b.cell_id}`}</span>
                              {b.always_loaded && <Badge tone="warn">Always</Badge>}
                              {b.is_manual && !b.always_loaded && <Badge tone="ok">Manual</Badge>}
                            </span>
                          </td>
                          <td className="num">{b.bucket_range}m</td>
                          <td>
                            <Badge tone={statusBadgeTone(b.status)}>{b.status}</Badge>
                          </td>
                          <td className="num">
                            {b.last_distance >= 0 ? `${b.last_distance.toFixed(1)}m` : "—"} /{" "}
                            {b.load_range.toFixed(0)}m
                          </td>
                          <td className="num">{b.entity_count}</td>
                          <td className="num">{formatBytes(b.estimated_gpu_bytes)}</td>
                          <td>
                            <div className="stream-cell-actions">
                              {b.failure && (
                                <Button
                                  size="sm"
                                  variant="danger"
                                  title={b.failure}
                                  onClick={() => request(String(b.cell_id), "retry_cell")}
                                >
                                  重试
                                </Button>
                              )}
                              <Button
                                size="sm"
                                variant={b.manual_pin_count > 0 ? "primary" : "default"}
                                onClick={() => pinCell(b.cell_id, b.manual_pin_count === 0)}
                              >
                                <Icon name="pin" size="sm" />
                                <span>{b.manual_pin_count > 0 ? "Unpin" : "Pin"}</span>
                              </Button>
                              <Button
                                size="sm"
                                variant="danger"
                                disabled={b.always_loaded}
                                title={b.always_loaded ? "always_loaded 常驻盒不可卸载" : "卸载当前 Cell"}
                                onClick={() => unloadCell(b.cell_id)}
                              >
                                卸载
                              </Button>
                            </div>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            )}
          </div>
        )}

        {tab === "groups" && (
          <div className="stream-section">
            {!snapshot || snapshot.groups.length === 0 ? (
              <EmptyState
                icon="layers"
                title="暂无 HLOD 替换组"
                description="当前世界未声明 falx.lod HLOD 替换组。"
              />
            ) : (
              <div className="fx-table-wrap">
                <table className="fx-table">
                  <thead>
                    <tr>
                      <th>Group ID</th>
                      <th>父级 Group</th>
                      <th>切分态 (is_split)</th>
                      <th className="num">子级就绪</th>
                      <th>HLOD 就绪</th>
                      <th className="num">手动 Pin</th>
                    </tr>
                  </thead>
                  <tbody>
                    {snapshot.groups.map((g) => (
                      <tr key={g.group_id}>
                        <td className="mono-num">#{g.group_id}</td>
                        <td className="mono-num stream-text-muted">
                          {g.parent_group_id != null ? `#${g.parent_group_id}` : "根级"}
                        </td>
                        <td className={g.is_split ? "stream-text-ok" : "stream-text-accent"}>
                          {g.is_split ? "已切分（显示精细子级）" : "聚合态（显示当前 HLOD）"}
                        </td>
                        <td className="num">
                          {g.ready_children} / {g.total_children}
                        </td>
                        <td>
                          <Badge
                            tone={g.self_ready ? "ok" : g.wants_proxy_reload ? "warn" : undefined}
                          >
                            {g.self_ready ? "GpuReady" : g.wants_proxy_reload ? "重载中…" : "未就绪"}
                          </Badge>
                        </td>
                        <td className="num">{g.manual_pin_count}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}

        {tab === "analyze" && (
          <div className="stream-section">
            {analyzeError && <Banner tone="error">分析失败: {analyzeError}</Banner>}
            {!analysis && !analyzing && (
              <EmptyState
                icon="activity"
                title="尚未生成包体分析报告"
                description="点击上方「依赖与包体分析」按钮查询工程首屏必载、分桶占比、重复与孤儿资产。"
                action={
                  <Button size="sm" variant="primary" onClick={() => void runAnalyze("web")}>
                    立即运行分析
                  </Button>
                }
              />
            )}
            {analysis && (
              <>
                <div className="stream-analyze-metrics">
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">总资产</span>
                    <span className="stream-analyze-stat-v">{analysis.total_assets}</span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">总包体</span>
                    <span className="stream-analyze-stat-v">
                      {formatBytes(analysis.total_cooked_bytes)}
                    </span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">首屏必载</span>
                    <span className="stream-analyze-stat-v">
                      {formatBytes(analysis.startup_required_bytes)}
                    </span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">首屏初始流送</span>
                    <span className="stream-analyze-stat-v">
                      {formatBytes(analysis.startup_initial_stream_bytes)}
                    </span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">隐藏 / 延迟节省</span>
                    <span className="stream-analyze-stat-v stream-text-ok">
                      {formatBytes(analysis.hidden_deferred_bytes)}
                    </span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">重复组 / 孤儿资产</span>
                    <span className="stream-analyze-stat-v">
                      {analysis.duplicate_content_groups.length} / {analysis.orphan_assets.length}
                    </span>
                  </div>
                  <div className="stream-analyze-stat">
                    <span className="stream-analyze-stat-k">超大资产预警 (&gt;16MiB)</span>
                    <span
                      className={`stream-analyze-stat-v${
                        analysis.large_asset_warnings.length > 0 ? " stream-text-warn" : ""
                      }`}
                    >
                      {analysis.large_asset_warnings.length}
                    </span>
                  </div>
                </div>

                {analysis.buckets.length > 0 && (
                  <div className="stream-section">
                    <span className="stream-datalayers-label">数值距离桶统计</span>
                    <div className="stream-bucket-grid">
                      {analysis.buckets.map((b) => (
                        <Badge key={b.bucket_range_m}>
                          {b.bucket_range_m}m: {b.cell_count} Cell · {b.entity_count} 实体 ·{" "}
                          {formatBytes(b.estimated_bytes)}
                        </Badge>
                      ))}
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
