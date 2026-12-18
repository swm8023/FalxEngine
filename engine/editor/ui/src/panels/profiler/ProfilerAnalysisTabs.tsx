import React, { useMemo, useState } from "react";
import { GPU_SCOPE_FLAG, GPU_WORK_KIND } from "./profilerBinary.ts";
import type {
  CallTreeNode,
  FrameDetailsResult,
  RangeAnalysisResult,
  ScopeStatRow,
  StoredScope,
} from "./profilerStoreCore.ts";
import type { AnalysisTabKey, ProfilerSelection, ProfilerSessionSummary } from "./profilerUiStore";

type SortCol = "name" | "count" | "totalNs" | "avgNs" | "maxNs" | "selfNs";

interface ProfilerAnalysisTabsProps {
  activeTab: AnalysisTabKey;
  onChangeTab: (tab: AnalysisTabKey) => void;
  session: ProfilerSessionSummary | null;
  selection: ProfilerSelection | null;
  selectedScope: StoredScope | null;
  frameDetails: FrameDetailsResult | null;
  detailsLoading: boolean;
  analysis: RangeAnalysisResult | null;
  analysisLoading: boolean;
  analysisStale: boolean;
  brushedRange: [number, number] | null;
  onClearBrush: () => void;
  onRefreshAnalysis: () => void;
  onSearchScopeName: (name: string) => void;
}

function fmtDurNs(ns: number): string {
  if (!Number.isFinite(ns) || ns < 0) return "—";
  if (ns >= 1_000_000) return `${(ns / 1_000_000).toFixed(3)} ms`;
  if (ns >= 1_000) return `${(ns / 1_000).toFixed(1)} µs`;
  return `${Math.round(ns)} ns`;
}

function fmtCount(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  return Math.round(v).toLocaleString();
}

function fmtMetric(v: number | null | undefined, _unit: string): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  return Number.isInteger(v) ? v.toLocaleString() : v.toFixed(1);
}

function gpuWorkLabel(kind: number): string {
  if (kind === GPU_WORK_KIND.Compute) return "Compute";
  if (kind === GPU_WORK_KIND.Copy) return "Copy";
  return "Graphics";
}

const CallTreeRows: React.FC<{
  nodes: CallTreeNode[];
  depth: number;
  expanded: Set<string>;
  onToggle: (id: string) => void;
  onSelectName: (name: string) => void;
}> = ({ nodes, depth, expanded, onToggle, onSelectName }) => {
  return (
    <>
      {nodes.map((node) => {
        const hasChildren = node.children.length > 0;
        const isOpen = expanded.has(node.id);
        return (
          <React.Fragment key={node.id}>
            <tr onClick={() => onSelectName(node.name)} style={{ cursor: "pointer" }}>
              <td className="name-cell" style={{ paddingLeft: 5 + depth * 12 }} title={`${node.name} (${node.trackName})`}>
                {hasChildren ? (
                  <button
                    type="button"
                    className="prof-tree-toggle"
                    onClick={(ev) => {
                      ev.stopPropagation();
                      onToggle(node.id);
                    }}
                  >
                    {isOpen ? "▾" : "▸"}
                  </button>
                ) : (
                  <span className="prof-tree-spacer" />
                )}
                <span>{node.name}</span>
                {node.incomplete && <span className="prof-badge-gap">⚠</span>}
              </td>
              <td className="num">{node.count}</td>
              <td className="num">{fmtDurNs(node.totalNs)}</td>
              <td className="num">{fmtDurNs(node.selfNs)}</td>
              <td className="num">{fmtDurNs(node.avgNs)}</td>
              <td className="num">{fmtDurNs(node.maxNs)}</td>
              <td>{node.trackName}</td>
            </tr>
            {hasChildren && isOpen && (
              <CallTreeRows
                nodes={node.children}
                depth={depth + 1}
                expanded={expanded}
                onToggle={onToggle}
                onSelectName={onSelectName}
              />
            )}
          </React.Fragment>
        );
      })}
    </>
  );
};

export const ProfilerAnalysisTabs: React.FC<ProfilerAnalysisTabsProps> = ({
  activeTab,
  onChangeTab,
  session,
  selection,
  selectedScope,
  frameDetails,
  detailsLoading,
  analysis,
  analysisLoading,
  analysisStale,
  brushedRange,
  onClearBrush,
  onRefreshAnalysis,
  onSearchScopeName,
}) => {
  const [expandedNodes, setExpandedNodes] = useState<Set<string>>(() => new Set());
  const [sortCol, setSortCol] = useState<SortCol>("selfNs");
  const [sortAsc, setSortAsc] = useState(false);
  const [statFilter, setStatFilter] = useState("");

  const toggleNode = (id: string) => {
    setExpandedNodes((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const handleSort = (col: SortCol) => {
    if (sortCol === col) setSortAsc((v) => !v);
    else {
      setSortCol(col);
      setSortAsc(col === "name");
    }
  };

  const sortedStats = useMemo(() => {
    const base: ScopeStatRow[] =
      activeTab === "hotspots"
        ? analysis?.hotspots ?? []
        : analysis?.statistics ?? [];
    const q = statFilter.trim().toLowerCase();
    const filtered = q
      ? base.filter(
          (r) =>
            r.name.toLowerCase().includes(q) ||
            r.trackName.toLowerCase().includes(q)
        )
      : base;
    const copy = filtered.slice();
    copy.sort((a, b) => {
      const dir = sortAsc ? 1 : -1;
      if (sortCol === "name") return a.name.localeCompare(b.name) * dir;
      return (a[sortCol] - b[sortCol]) * dir;
    });
    return copy;
  }, [activeTab, analysis, statFilter, sortCol, sortAsc]);

  const trackNameById = useMemo(() => {
    const map = new Map<number, string>();
    for (const t of session?.tracks ?? []) map.set(t.id, t.name);
    return map;
  }, [session]);

  const moduleNameById = useMemo(() => {
    const map = new Map<number, string>();
    for (const m of session?.modules ?? []) map.set(m.id, m.name);
    return map;
  }, [session]);

  const originNs = session && Number.isFinite(session.minTimeNs) ? session.minTimeNs : 0;
  const isAnalysisTab = activeTab !== "details";

  return (
    <div className="prof-analysis prof-sidebar-analysis">
      <div className="prof-analysis-bar" role="tablist">
        {(
          [
            ["details", "详情"],
            ["callTree", "调用树"],
            ["bottomUp", "反向"],
            ["hotspots", "热点"],
            ["statistics", "统计"],
          ] as Array<[AnalysisTabKey, string]>
        ).map(([key, label]) => (
          <button
            key={key}
            id={`prof-tab-${key}`}
            type="button"
            role="tab"
            aria-selected={activeTab === key}
            className={`prof-tab-btn${activeTab === key ? " active" : ""}`}
            onClick={() => onChangeTab(key)}
          >
            {label}
          </button>
        ))}
      </div>

      {isAnalysisTab && (
        <div className="prof-sidebar-subbar">
          <span className="prof-pill" title="当前聚合统计覆盖的时间区间">
            {brushedRange
              ? `框选 ${fmtDurNs(Math.max(0, brushedRange[1] - brushedRange[0]))}`
              : analysis
              ? `可视 ${fmtDurNs(Math.max(0, analysis.rangeEndNs - analysis.rangeStartNs))}`
              : "按需统计"}
          </span>
          {brushedRange && (
            <button type="button" className="prof-btn" onClick={onClearBrush}>
              清除框选
            </button>
          )}
          <button
            id="prof-refresh-analysis"
            type="button"
            className={`prof-btn${analysisStale ? " primary" : ""}`}
            disabled={analysisLoading || !session || session.totalFrames === 0}
            onClick={onRefreshAnalysis}
          >
            {analysisLoading ? "计算中…" : analysisStale ? "刷新统计" : "刷新"}
          </button>
          {analysis?.hasGapsInRange && (
            <span className="prof-pill warn">⚠ {analysis.gapCountInRange} 缺口</span>
          )}
          {(activeTab === "statistics" || activeTab === "hotspots") && (
            <input
              type="search"
              className="prof-input"
              style={{ flex: "1 1 110px", minWidth: 90 }}
              placeholder="筛选名称 / 轨道..."
              value={statFilter}
              onChange={(ev) => setStatFilter(ev.target.value)}
            />
          )}
        </div>
      )}

      <div className="prof-analysis-body">
        {activeTab === "details" && (
          detailsLoading ? (
            <div className="empty-state" style={{ padding: 16 }}>
              正在按需加载详情…
            </div>
          ) : selectedScope ? (
            <div className="prof-sidebar-cards">
              <div className="prof-detail-card">
                <h4>Scope 基本信息</h4>
                <div className="prof-kv">
                  <span>名称</span>
                  <span title={selectedScope.name}>{selectedScope.name}</span>
                </div>
                <div className="prof-kv">
                  <span>类型</span>
                  <span>
                    {selectedScope.isGpu
                      ? (selectedScope.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0
                        ? `GPU Scope 组 (深度 ${selectedScope.depth})`
                        : `GPU (${gpuWorkLabel(selectedScope.workKind)}, 深度 ${selectedScope.depth})`
                      : `CPU (深度 ${selectedScope.depth})`}
                  </span>
                </div>
                {selectedScope.isGpu && selectedScope.group && (
                  <div className="prof-kv">
                    <span>Scope 路径</span>
                    <span title={selectedScope.group}>{selectedScope.group}</span>
                  </div>
                )}
                <div className="prof-kv">
                  <span>模块 / 轨道</span>
                  <span>
                    {moduleNameById.get(selectedScope.moduleId) ?? `#${selectedScope.moduleId}`} /{" "}
                    {trackNameById.get(selectedScope.trackId) ?? `#${selectedScope.trackId}`}
                  </span>
                </div>
                <div className="prof-kv">
                  <span>关联帧</span>
                  <span>{selectedScope.frameId >= 0 ? `#${selectedScope.frameId}` : "跨帧 / 无帧"}</span>
                </div>
                {selectedScope.isGpu && (
                  <div className="prof-kv">
                    <span>提交序号</span>
                    <span>#{selectedScope.submissionId}</span>
                  </div>
                )}
              </div>

              <div className="prof-detail-card">
                <h4>时间区间</h4>
                <div className="prof-kv">
                  <span>持续耗时</span>
                  <span>{fmtDurNs(selectedScope.endNs - selectedScope.startNs)}</span>
                </div>
                <div className="prof-kv">
                  <span>相对起点</span>
                  <span>{fmtDurNs(Math.max(0, selectedScope.startNs - originNs))}</span>
                </div>
                <div className="prof-kv">
                  <span>相对终点</span>
                  <span>{fmtDurNs(Math.max(0, selectedScope.endNs - originNs))}</span>
                </div>
                {selectedScope.isGpu &&
                  ((selectedScope.flags & GPU_SCOPE_FLAG.ApproxClock) !== 0 ||
                    !session?.gpuClockCalibrated) && (
                    <div className="export-risk-warning compact" style={{ marginTop: 6 }}>
                      GPU 时钟未校准，时间轴按关联帧近似对齐，仅反映该 Pass 实测执行时长，不可据此推断精确排队延迟。
                    </div>
                  )}
                {selectedScope.isGpu && (selectedScope.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0 && (
                  <div className="export-risk-warning compact" style={{ marginTop: 6 }}>
                    此区间为合并/逻辑组派生跨度。
                  </div>
                )}
              </div>

              {selectedScope.isGpu && selectedScope.memberPasses.length > 0 && (
                <div className="prof-detail-card">
                  <h4>RenderGraph 合并 Pass 成员 ({selectedScope.memberPasses.length})</h4>
                  <ol className="prof-member-list">
                    {selectedScope.memberPasses.map((m, idx) => (
                      <li key={`${m}-${idx}`}>{m}</li>
                    ))}
                  </ol>
                </div>
              )}

              {frameDetails && (
                <div id="prof-rendering-details-card" className="prof-detail-card">
                  <h4>
                    所属帧 Rendering 指标
                    {frameDetails.frame ? ` (#${frameDetails.frame.frameId})` : ""}
                  </h4>
                  <div className="prof-rendering-grid">
                    <div className="prof-rendering-tile">
                      <span className="k">Draw Calls</span>
                      <span id="prof-det-draw-calls" className="v">{fmtCount(frameDetails.rendering.drawCalls)}</span>
                    </div>
                    <div className="prof-rendering-tile">
                      <span className="k">Triangles</span>
                      <span id="prof-det-triangles" className="v">{fmtCount(frameDetails.rendering.triangles)}</span>
                    </div>
                    <div className="prof-rendering-tile">
                      <span className="k">Dispatch</span>
                      <span id="prof-det-dispatch" className="v">{fmtCount(frameDetails.rendering.dispatches)}</span>
                    </div>
                    <div className="prof-rendering-tile">
                      <span className="k">Render Passes</span>
                      <span id="prof-det-render-passes" className="v">{fmtCount(frameDetails.rendering.renderPasses)}</span>
                    </div>
                  </div>
                </div>
              )}
            </div>
          ) : frameDetails ? (
            <div className="prof-sidebar-cards">
              <div className="prof-detail-card">
                <h4>
                  {selection?.kind === "frame" && selection.source === "curve"
                    ? "Rendering 曲线与帧详情"
                    : "选中帧概览"}
                  {frameDetails.frame ? ` · #${frameDetails.frame.frameId}` : ""}
                </h4>
                {frameDetails.frame && (
                  <>
                    <div className="prof-kv">
                      <span>CPU 耗时</span>
                      <span>
                        {fmtDurNs(
                          frameDetails.frame.cpuNs > 0
                            ? frameDetails.frame.cpuNs
                            : frameDetails.frame.endNs - frameDetails.frame.startNs
                        )}
                      </span>
                    </div>
                    <div className="prof-kv">
                      <span>GPU 跨度</span>
                      <span>
                        {frameDetails.frame.hasGpu
                          ? `${fmtDurNs(frameDetails.frame.gpuEndNs - frameDetails.frame.gpuStartNs)}${
                              frameDetails.frame.gpuApproxAligned ? " (≈)" : ""
                            }`
                          : "N/A"}
                      </span>
                    </div>
                    <div className="prof-kv">
                      <span>相对时刻</span>
                      <span>{fmtDurNs(Math.max(0, frameDetails.timeNs - originNs))}</span>
                    </div>
                  </>
                )}
              </div>

              <div id="prof-rendering-details-card" className="prof-detail-card">
                <h4>Rendering 提交统计（当前帧）</h4>
                <div className="prof-rendering-grid">
                  <div className="prof-rendering-tile">
                    <span className="k">Draw Calls</span>
                    <span id="prof-det-draw-calls" className="v">{fmtCount(frameDetails.rendering.drawCalls)}</span>
                  </div>
                  <div className="prof-rendering-tile">
                    <span className="k">Triangles</span>
                    <span id="prof-det-triangles" className="v">{fmtCount(frameDetails.rendering.triangles)}</span>
                  </div>
                  <div className="prof-rendering-tile">
                    <span className="k">Dispatch</span>
                    <span id="prof-det-dispatch" className="v">{fmtCount(frameDetails.rendering.dispatches)}</span>
                  </div>
                  <div className="prof-rendering-tile">
                    <span className="k">Render Passes</span>
                    <span id="prof-det-render-passes" className="v">{fmtCount(frameDetails.rendering.renderPasses)}</span>
                  </div>
                </div>
              </div>

              {frameDetails.counters.length > 0 && (
                <div className="prof-detail-card">
                  <h4>Counter 指标与当前窗口统计</h4>
                  <div className="prof-table-scroll">
                    <table className="prof-table">
                      <thead>
                        <tr>
                          <th>指标</th>
                          <th className="num">当前帧</th>
                          <th className="num">Avg</th>
                          <th className="num">Max</th>
                        </tr>
                      </thead>
                      <tbody>
                        {frameDetails.counters.map((c) => (
                          <tr key={c.trackId}>
                            <td className="name-cell" title={`${c.moduleName} / ${c.name}`}>
                              <span
                                className="prof-cat-dot"
                                style={{ background: c.color, display: "inline-block", marginRight: 5 }}
                              />
                              {c.name}
                            </td>
                            <td className="num">{fmtMetric(c.value, c.unit)}</td>
                            <td className="num">{fmtMetric(c.windowAvg, c.unit)}</td>
                            <td className="num">{fmtMetric(c.windowMax, c.unit)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          ) : (
            <div className="prof-sidebar-cards">
              <div className="prof-detail-card">
                <h4>会话信息</h4>
                <div className="prof-kv">
                  <span>目标</span>
                  <span>{session?.targetName || "尚未采集"}</span>
                </div>
                <div className="prof-kv">
                  <span>平台</span>
                  <span>{session?.platformName || "—"}</span>
                </div>
                <div className="prof-kv">
                  <span>GPU 适配器</span>
                  <span>{session?.adapterName || "—"}</span>
                </div>
                <div className="prof-kv">
                  <span>GPU 时间戳</span>
                  <span>
                    {session
                      ? session.gpuTimestampsSupported
                        ? session.gpuClockCalibrated
                          ? "支持 (已校准)"
                          : "支持 (未校准 · 帧对齐)"
                        : "不支持"
                      : "—"}
                  </span>
                </div>
              </div>
              <div className="prof-detail-card">
                <h4>当前保留窗口</h4>
                <div className="prof-kv">
                  <span>已保留帧数</span>
                  <span>{session?.totalFrames ?? 0}</span>
                </div>
                <div className="prof-kv">
                  <span>环形已淘汰帧</span>
                  <span>{session?.evictedFrames ?? 0}</span>
                </div>
                <div className="prof-kv">
                  <span>背压丢弃</span>
                  <span>
                    {session?.totalDroppedBatches ?? 0} 批 / {session?.totalDroppedEvents ?? 0} 事件
                  </span>
                </div>
                <div style={{ marginTop: 6, color: "var(--text-muted)", fontSize: 10.5, lineHeight: 1.5 }}>
                  按需加载：点击时间轴色块、Rendering 合并曲线或帧概览查看单帧详情（含 Dispatch / Render Passes）；切换上方分析页签或 Shift 框选区间时按需聚合统计。
                </div>
              </div>
            </div>
          )
        )}

        {(activeTab === "callTree" || activeTab === "bottomUp") && (
          analysisLoading && !analysis ? (
            <div className="empty-state" style={{ padding: 16 }}>
              正在按需聚合调用树…
            </div>
          ) : (activeTab === "callTree" ? analysis?.callTree : analysis?.bottomUp)?.length ? (
            <>
              <div style={{ marginBottom: 4, fontSize: 10, color: "var(--text-muted)" }}>
                按线程/队列独立构树，Self Time 已扣除同轨直接子区间并集。
              </div>
              <div className="prof-table-scroll">
                <table className="prof-table">
                  <thead>
                    <tr>
                      <th>名称</th>
                      <th className="num">次</th>
                      <th className="num">总耗时</th>
                      <th className="num">Self</th>
                      <th className="num">均值</th>
                      <th className="num">最大</th>
                      <th>轨道</th>
                    </tr>
                  </thead>
                  <tbody>
                    <CallTreeRows
                      nodes={
                        (activeTab === "callTree"
                          ? analysis?.callTree
                          : analysis?.bottomUp) || []
                      }
                      depth={0}
                      expanded={expandedNodes}
                      onToggle={toggleNode}
                      onSelectName={onSearchScopeName}
                    />
                  </tbody>
                </table>
              </div>
            </>
          ) : (
            <div className="empty-state" style={{ padding: 14 }}>
              当前区间暂无 Scope 数据；点击「刷新」或框选时间区间加载。
            </div>
          )
        )}

        {(activeTab === "hotspots" || activeTab === "statistics") && (
          analysisLoading && !analysis ? (
            <div className="empty-state" style={{ padding: 16 }}>
              正在按需聚合统计…
            </div>
          ) : sortedStats.length > 0 ? (
            <div className="prof-table-scroll">
              <table className="prof-table">
                <thead>
                  <tr>
                    <th onClick={() => handleSort("name")}>
                      名称 {sortCol === "name" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th className="num" onClick={() => handleSort("count")}>
                      次 {sortCol === "count" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th className="num" onClick={() => handleSort("totalNs")}>
                      总耗时 {sortCol === "totalNs" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th className="num" onClick={() => handleSort("selfNs")}>
                      Self {sortCol === "selfNs" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th className="num" onClick={() => handleSort("avgNs")}>
                      均值 {sortCol === "avgNs" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th className="num" onClick={() => handleSort("maxNs")}>
                      最大 {sortCol === "maxNs" ? (sortAsc ? "▲" : "▼") : ""}
                    </th>
                    <th>轨道</th>
                  </tr>
                </thead>
                <tbody>
                  {sortedStats.map((row) => (
                    <tr
                      key={row.key}
                      onClick={() => onSearchScopeName(row.name)}
                      style={{ cursor: "pointer" }}
                    >
                      <td className="name-cell" title={`${row.name} (${row.trackName})`}>
                        <span>{row.name}</span>
                        {row.incomplete && <span className="prof-badge-gap">⚠</span>}
                      </td>
                      <td className="num">{row.count}</td>
                      <td className="num">{fmtDurNs(row.totalNs)}</td>
                      <td className="num">{fmtDurNs(row.selfNs)}</td>
                      <td className="num">{fmtDurNs(row.avgNs)}</td>
                      <td className="num">{fmtDurNs(row.maxNs)}</td>
                      <td>{row.trackName}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="empty-state" style={{ padding: 14 }}>
              当前区间暂无统计条目；点击「刷新」或框选时间区间加载。
            </div>
          )
        )}
      </div>
    </div>
  );
};
