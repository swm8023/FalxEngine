import React, { useMemo, useState } from "react";
import { GPU_SCOPE_FLAG, GPU_WORK_KIND } from "./profilerBinary.ts";
import type {
  CallTreeNode,
  RangeAnalysisResult,
  ScopeStatRow,
  StoredScope,
  ViewportQueryResult,
} from "./profilerStoreCore.ts";

export type AnalysisTabKey = "details" | "callTree" | "bottomUp" | "hotspots" | "statistics";
type SortCol = "name" | "count" | "totalNs" | "avgNs" | "maxNs" | "selfNs";

interface ProfilerAnalysisTabsProps {
  activeTab: AnalysisTabKey;
  onChangeTab: (tab: AnalysisTabKey) => void;
  viewport: ViewportQueryResult | null;
  selectedScope: StoredScope | null;
  analysis: RangeAnalysisResult | null;
  brushedRange: [number, number] | null;
  onClearBrush: () => void;
  onSearchScopeName: (name: string) => void;
}

function fmtDurNs(ns: number): string {
  if (!Number.isFinite(ns) || ns < 0) return "—";
  if (ns >= 1_000_000) return `${(ns / 1_000_000).toFixed(3)} ms`;
  if (ns >= 1_000) return `${(ns / 1_000).toFixed(1)} µs`;
  return `${Math.round(ns)} ns`;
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
              <td className="name-cell" style={{ paddingLeft: 7 + depth * 14 }}>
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
                {node.incomplete && <span className="prof-badge-gap">⚠ 缺口</span>}
              </td>
              <td>{node.trackName}</td>
              <td className="num">{node.count}</td>
              <td className="num">{fmtDurNs(node.totalNs)}</td>
              <td className="num">{fmtDurNs(node.avgNs)}</td>
              <td className="num">{fmtDurNs(node.maxNs)}</td>
              <td className="num">{fmtDurNs(node.selfNs)}</td>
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
  viewport,
  selectedScope,
  analysis,
  brushedRange,
  onClearBrush,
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
    for (const t of viewport?.tracks ?? []) map.set(t.id, t.name);
    return map;
  }, [viewport]);

  const moduleNameById = useMemo(() => {
    const map = new Map<number, string>();
    for (const m of viewport?.modules ?? []) map.set(m.id, m.name);
    return map;
  }, [viewport]);

  const originNs = viewport && Number.isFinite(viewport.minTimeNs) ? viewport.minTimeNs : 0;

  return (
    <div className="prof-analysis">
      <div className="prof-analysis-bar" role="tablist">
        {(
          [
            ["details", "详情"],
            ["callTree", "调用树"],
            ["bottomUp", "反向调用树"],
            ["hotspots", "热点"],
            ["statistics", "区间统计"],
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

        <div className="prof-spacer" />

        {analysis && (
          <span className="prof-pill" title="当前聚合统计覆盖的时间区间">
            {brushedRange ? "框选区间" : "可视区间"}:{" "}
            {fmtDurNs(Math.max(0, analysis.rangeEndNs - analysis.rangeStartNs))}
          </span>
        )}
        {brushedRange && (
          <button type="button" className="prof-btn" onClick={onClearBrush}>
            清除框选
          </button>
        )}
        {analysis?.hasGapsInRange && (
          <span className="prof-pill warn">
            ⚠ 区间含 {analysis.gapCountInRange} 处缺口
          </span>
        )}
        {(activeTab === "statistics" || activeTab === "hotspots") && (
          <input
            type="search"
            className="prof-input search"
            placeholder="筛选名称 / 轨道..."
            value={statFilter}
            onChange={(ev) => setStatFilter(ev.target.value)}
          />
        )}
      </div>

      <div className="prof-analysis-body">
        {activeTab === "details" && (
          selectedScope ? (
            <div className="prof-details-grid">
              <div className="prof-detail-card">
                <h4>Scope 基本信息</h4>
                <div className="prof-kv">
                  <span>名称</span>
                  <span>{selectedScope.name}</span>
                </div>
                <div className="prof-kv">
                  <span>类型</span>
                  <span>
                    {selectedScope.isGpu
                      ? `GPU (${gpuWorkLabel(selectedScope.workKind)})`
                      : `CPU (深度 ${selectedScope.depth})`}
                  </span>
                </div>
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
                    !viewport?.gpuClockCalibrated) && (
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
                  <h4>
                    RenderGraph 合并 Pass 成员 ({selectedScope.memberPasses.length})
                  </h4>
                  <ol className="prof-member-list">
                    {selectedScope.memberPasses.map((m, idx) => (
                      <li key={`${m}-${idx}`}>{m}</li>
                    ))}
                  </ol>
                </div>
              )}
            </div>
          ) : (
            <div className="prof-details-grid">
              <div className="prof-detail-card">
                <h4>会话信息</h4>
                <div className="prof-kv">
                  <span>目标</span>
                  <span>{viewport?.targetName || "尚未采集"}</span>
                </div>
                <div className="prof-kv">
                  <span>平台</span>
                  <span>{viewport?.platformName || "—"}</span>
                </div>
                <div className="prof-kv">
                  <span>GPU 适配器</span>
                  <span>{viewport?.adapterName || "—"}</span>
                </div>
                <div className="prof-kv">
                  <span>GPU 时间戳</span>
                  <span>
                    {viewport
                      ? viewport.gpuTimestampsSupported
                        ? viewport.gpuClockCalibrated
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
                  <span>{viewport?.totalFrames ?? 0}</span>
                </div>
                <div className="prof-kv">
                  <span>环形已淘汰帧</span>
                  <span>{viewport?.evictedFrames ?? 0}</span>
                </div>
                <div className="prof-kv">
                  <span>背压丢弃批次 / 事件</span>
                  <span>
                    {viewport?.totalDroppedBatches ?? 0} / {viewport?.totalDroppedEvents ?? 0}
                  </span>
                </div>
                <div style={{ marginTop: 6, color: "var(--text-muted)", fontSize: 10.5 }}>
                  提示：单击火焰图色块查看详情，双击缩放聚焦，按住 Shift 拖动框选区间聚合统计。
                </div>
              </div>
            </div>
          )
        )}

        {(activeTab === "callTree" || activeTab === "bottomUp") && (
          <>
            <div style={{ marginBottom: 4, fontSize: 10.5, color: "var(--text-muted)" }}>
              按线程/队列与嵌套路径独立构树；跨线程总耗时不可简单相加视作单帧墙钟耗时。Self Time 已扣除同轨直接子区间并集。
            </div>
            {(activeTab === "callTree" ? analysis?.callTree : analysis?.bottomUp)?.length ? (
              <table className="prof-table">
                <thead>
                  <tr>
                    <th>函数 / Pass 名称</th>
                    <th>线程 / 队列</th>
                    <th className="num">次数</th>
                    <th className="num">总耗时</th>
                    <th className="num">均值</th>
                    <th className="num">最大</th>
                    <th className="num">Self Time</th>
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
            ) : (
              <div className="empty-state" style={{ padding: 14 }}>
                当前区间暂无 Scope 数据。开始采集或调整时间窗口后自动更新。
              </div>
            )}
          </>
        )}

        {(activeTab === "hotspots" || activeTab === "statistics") && (
          sortedStats.length > 0 ? (
            <table className="prof-table">
              <thead>
                <tr>
                  <th onClick={() => handleSort("name")}>
                    名称 {sortCol === "name" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                  <th>线程 / 队列</th>
                  <th className="num" onClick={() => handleSort("count")}>
                    次数 {sortCol === "count" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                  <th className="num" onClick={() => handleSort("totalNs")}>
                    总耗时 {sortCol === "totalNs" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                  <th className="num" onClick={() => handleSort("avgNs")}>
                    均值 {sortCol === "avgNs" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                  <th className="num" onClick={() => handleSort("maxNs")}>
                    最大 {sortCol === "maxNs" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                  <th className="num" onClick={() => handleSort("selfNs")}>
                    Self Time {sortCol === "selfNs" ? (sortAsc ? "▲" : "▼") : ""}
                  </th>
                </tr>
              </thead>
              <tbody>
                {sortedStats.map((row) => (
                  <tr
                    key={row.key}
                    onClick={() => onSearchScopeName(row.name)}
                    style={{ cursor: "pointer" }}
                  >
                    <td className="name-cell">
                      <span>{row.name}</span>
                      {row.incomplete && <span className="prof-badge-gap">⚠ 缺口</span>}
                    </td>
                    <td>{row.trackName}</td>
                    <td className="num">{row.count}</td>
                    <td className="num">{fmtDurNs(row.totalNs)}</td>
                    <td className="num">{fmtDurNs(row.avgNs)}</td>
                    <td className="num">{fmtDurNs(row.maxNs)}</td>
                    <td className="num">{fmtDurNs(row.selfNs)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <div className="empty-state" style={{ padding: 14 }}>
              当前区间暂无统计条目。
            </div>
          )
        )}
      </div>
    </div>
  );
};
