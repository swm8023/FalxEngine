import React, { useMemo, useState } from "react";
import {
  formatAccessMode,
  formatBacking,
  formatBarrierKind,
  formatBytes,
  formatLoadOp,
  formatStateFlags,
  formatStoreOp,
  type RgDebugAccess,
  type RgDebugBarrier,
} from "@/core/renderGraphBinary";
import { computeTimelineLayout, type ResourceSortMode } from "./timelineLayout";
import type { RgPanelContextProps } from "./types";

function formatCompactBytes(bytes: number): string {
  if (bytes <= 0) return "0B";
  if (bytes < 1024) return `${bytes}B`;
  const kib = bytes / 1024;
  if (kib < 1024) return `${kib >= 100 ? kib.toFixed(0) : kib.toFixed(1)}K`;
  const mib = kib / 1024;
  return `${mib >= 100 ? mib.toFixed(0) : mib.toFixed(1)}M`;
}

export const TimelineMatrixView: React.FC<RgPanelContextProps> = ({
  snapshot,
  selection,
  onSelect,
  showCulled,
  searchQuery,
}) => {
  const [sortMode, setSortMode] = useState<ResourceSortMode>("lifetime");
  const query = searchQuery.trim().toLowerCase();

  const {
    passes,
    rpHeaderSpans,
    rpBoundaryPassIds,
    resources,
    getResourceLifetimeCols,
  } = useMemo(
    () =>
      computeTimelineLayout(snapshot, {
        showCulled,
        sortMode,
        searchQuery,
      }),
    [snapshot, showCulled, sortMode, searchQuery]
  );

  // Index accesses & barriers by `${resourceId}:${passId}` for O(1) matrix lookup
  const { accessCellMap, barrierCellMap } = useMemo(() => {
    const aMap = new Map<string, RgDebugAccess[]>();
    for (const acc of snapshot.accesses) {
      const key = `${acc.resourceId}:${acc.passId}`;
      const list = aMap.get(key) ?? [];
      list.push(acc);
      aMap.set(key, list);
    }
    const bMap = new Map<string, RgDebugBarrier[]>();
    for (const b of snapshot.barriers) {
      if (b.passId === null) continue;
      const key = `${b.resourceId}:${b.passId}`;
      const list = bMap.get(key) ?? [];
      list.push(b);
      bMap.set(key, list);
    }
    return { accessCellMap: aMap, barrierCellMap: bMap };
  }, [snapshot.accesses, snapshot.barriers]);

  // Bidirectional click highlight sets:
  // - Selecting a Resource highlights every Pass column that reads (read) or writes (write/rw) it
  // - Selecting a Pass highlights every Resource row that it reads (read) or writes (write/rw)
  const { highlightedCols, highlightedRows } = useMemo(() => {
    const cols = new Map<number, "read" | "write" | "rw" | "selected">();
    const rows = new Map<number, "read" | "write" | "rw" | "selected">();
    if (selection?.kind === "resource") {
      rows.set(selection.id, "selected");
      for (const acc of snapshot.accesses) {
        if (acc.resourceId !== selection.id) continue;
        const next = acc.mode === 0 ? "read" : acc.mode === 1 ? "write" : "rw";
        const cur = cols.get(acc.passId);
        if (!cur) cols.set(acc.passId, next);
        else if (cur !== next) cols.set(acc.passId, "rw");
      }
    } else if (selection?.kind === "pass") {
      cols.set(selection.id, "selected");
      for (const acc of snapshot.accesses) {
        if (acc.passId !== selection.id) continue;
        const next = acc.mode === 0 ? "read" : acc.mode === 1 ? "write" : "rw";
        const cur = rows.get(acc.resourceId);
        if (!cur) rows.set(acc.resourceId, next);
        else if (cur !== next) rows.set(acc.resourceId, "rw");
      }
    }
    return { highlightedCols: cols, highlightedRows: rows };
  }, [snapshot.accesses, selection]);

  const selectedResourceId = selection?.kind === "resource" ? selection.id : null;
  const selectedPassId = selection?.kind === "pass" ? selection.id : null;

  return (
    <div className="rg-matrix-wrap">
      <div className="rg-matrix-subbar">
        <div className="rg-legend">
          <span className="rg-legend-item">
            <i className="rg-swatch sw-w" /> 写 (W)
          </span>
          <span className="rg-legend-item">
            <i className="rg-swatch sw-r" /> 读 (R)
          </span>
          <span className="rg-legend-item">
            <i className="rg-swatch sw-rw" /> 读写 (RW)
          </span>
          <span className="rg-legend-item">
            <i className="rg-swatch sw-bar" /> Pre-Barrier
          </span>
          <span className="rg-legend-item">
            <i className="rg-swatch sw-ml" /> Memoryless
          </span>
        </div>
        <label className="rg-sort-picker">
          <span>资源排序</span>
          <select
            value={sortMode}
            onChange={(e) => setSortMode(e.target.value as ResourceSortMode)}
          >
            <option value="lifetime">按首次使用顺序</option>
            <option value="backing">按 Backing 分组</option>
            <option value="size">按显存降序</option>
          </select>
        </label>
      </div>

      <div className="rg-matrix-scroll">
        <table className="rg-matrix-table">
          <colgroup>
            <col className="rg-col-res" />
            {passes.map((p) => (
              <col key={p.id} className="rg-col-pass" />
            ))}
            <col className="rg-col-tail" />
          </colgroup>
          <thead>
            {/* Row 1: Unity-style -45° slanted Pass Column Headers */}
            <tr className="rg-pass-header-row">
              <th className="rg-corner-cell rg-sticky-col" rowSpan={2}>
                <div className="rg-corner-title">资源 (Y) × Pass (X)</div>
                <div className="rg-corner-sub">
                  {resources.length} 资源 · {passes.length} Pass
                </div>
              </th>
              {passes.map((p) => {
                const colRole = highlightedCols.get(p.id);
                const dimmed = selectedResourceId !== null && !colRole;
                const searchHit =
                  query.length > 0 && p.name.toLowerCase().includes(query);
                const roleLabel =
                  colRole === "read"
                    ? " · [读]"
                    : colRole === "write"
                      ? " · [写]"
                      : colRole === "rw"
                        ? " · [读写]"
                        : "";
                return (
                  <th
                    key={p.id}
                    className={[
                      "rg-pass-th",
                      rpBoundaryPassIds.has(p.id) ? "rp-boundary" : "",
                      p.isCulled ? "culled" : "",
                      colRole ? `hi-${colRole}` : "",
                      dimmed ? "dim" : "",
                      searchHit ? "search-hit" : "",
                    ]
                      .filter(Boolean)
                      .join(" ")}
                  >
                    <div
                      className="rg-pass-slant"
                      onClick={() =>
                        onSelect(selectedPassId === p.id ? null : { kind: "pass", id: p.id })
                      }
                      title={`${p.name}${p.execOrder !== null ? ` (Order #${p.execOrder})` : ` (原 #${p.id} · 已裁剪)`}${roleLabel}`}
                    >
                      <span className="rg-pass-order">
                        {p.execOrder !== null ? `#${p.execOrder}` : "×"}
                      </span>
                      <span className="rg-pass-name">{p.name}</span>
                    </div>
                  </th>
                );
              })}
              <th className="rg-pass-tail-spacer" rowSpan={2} aria-hidden="true" />
            </tr>

            {/* Row 2: Compact Merged RenderPassGroup Bracket Bar */}
            <tr className="rg-rp-header-row">
              {rpHeaderSpans.map((sp) => (
                <th
                  key={sp.key}
                  colSpan={sp.span}
                  title={sp.tooltip}
                  className={[
                    "rg-rp-span",
                    sp.merged ? "merged" : "",
                    sp.lowered ? "lowered" : "",
                    sp.isCulled ? "culled" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  {sp.label}
                </th>
              ))}
            </tr>
          </thead>

          <tbody>
            {resources.map((res) => {
              const rowRole = highlightedRows.get(res.id);
              const dimmedRow = selectedPassId !== null && !rowRole;
              const resSpec =
                res.kind === 1
                  ? `Buffer · ${formatBytes(res.sizeBytes)}`
                  : `${res.width}×${res.height} ${res.format} · ${formatBytes(res.sizeBytes)}`;
              const resFlags = [
                formatBacking(res.backing),
                res.isMemoryless ? "Memoryless (0 RAM)" : null,
                res.pingPongSource !== null ? "Ping-Pong Lowered" : null,
                res.isCulled ? "CULLED" : null,
              ]
                .filter(Boolean)
                .join(" · ");
              const resTooltip = `${res.name}\n${resSpec}\n${resFlags}`;

              return (
                <tr
                  key={res.id}
                  className={[
                    "rg-res-tr",
                    res.isCulled ? "culled" : "",
                    rowRole ? `hi-${rowRole}` : "",
                    dimmedRow ? "dim" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  <th
                    className="rg-res-th rg-sticky-col"
                    title={resTooltip}
                    onClick={() =>
                      onSelect(
                        selectedResourceId === res.id ? null : { kind: "resource", id: res.id }
                      )
                    }
                  >
                    <div className="rg-res-row-inner">
                      <span className={`rg-tiny-badge back-${res.backing}`}>
                        {formatBacking(res.backing)[0]}
                      </span>
                      <span className="rg-res-name">{res.name}</span>
                      {res.isMemoryless && <span className="rg-tiny-badge ok">ML</span>}
                      {res.pingPongSource !== null && (
                        <span className="rg-tiny-badge warn">PP</span>
                      )}
                      <span className="rg-res-size">{formatCompactBytes(res.sizeBytes)}</span>
                    </div>
                  </th>

                  {passes.map((p, colIdx) => {
                    const key = `${res.id}:${p.id}`;
                    const cellAccesses = accessCellMap.get(key);
                    const cellBarriers = barrierCellMap.get(key);
                    const lifeCols = getResourceLifetimeCols(res);
                    const aliveSpan =
                      lifeCols !== null &&
                      colIdx >= lifeCols.firstCol &&
                      colIdx <= lifeCols.lastCol;
                    const isStart = lifeCols !== null && colIdx === lifeCols.firstCol;
                    const isEnd = lifeCols !== null && colIdx === lifeCols.lastCol;
                    const colRole = highlightedCols.get(p.id);
                    const dimmedCell =
                      (selectedResourceId !== null && !colRole && selectedResourceId !== res.id) ||
                      (selectedPassId !== null && selectedPassId !== p.id && !rowRole);

                    // Collapse multiple accesses of the same resource in one pass (e.g. RO depth + SRV)
                    let cellMode: number | null = null;
                    let optTip = "";
                    if (cellAccesses && cellAccesses.length > 0) {
                      for (const a of cellAccesses) {
                        if (cellMode === null) cellMode = a.mode;
                        else if (cellMode !== a.mode) cellMode = 2;
                      }
                      optTip = cellAccesses
                        .map(
                          (a) =>
                            `${formatAccessMode(a.mode)} ${formatStateFlags(a.stateFlags)}${
                              a.isAttachment
                                ? ` [Load:${formatLoadOp(a.loadOp)} Store:${formatStoreOp(a.storeOp)}]`
                                : ""
                            }${p.isCulled ? " (已裁剪 · 未执行)" : ""}`
                        )
                        .join("\n");
                    }
                    const barrierTip = cellBarriers
                      ?.map(
                        (b) =>
                          `Barrier(${formatBarrierKind(b.kind)}): ${formatStateFlags(b.oldState)} → ${formatStateFlags(b.newState)}`
                      )
                      .join("\n");

                    const fullTip = [optTip, barrierTip].filter(Boolean).join("\n");

                    return (
                      <td
                        key={p.id}
                        className={[
                          "rg-cell",
                          rpBoundaryPassIds.has(p.id) ? "rp-boundary" : "",
                          p.isCulled ? "culled-col" : "",
                          colRole ? `col-${colRole}` : "",
                          dimmedCell ? "dim" : "",
                        ]
                          .filter(Boolean)
                          .join(" ")}
                        title={fullTip || undefined}
                        onClick={() => {
                          if (cellAccesses && cellAccesses.length > 0) {
                            onSelect({ kind: "pass", id: p.id });
                          } else {
                            onSelect({ kind: "resource", id: res.id });
                          }
                        }}
                      >
                        {aliveSpan && (
                          <div
                            className={`rg-life-track ${res.isMemoryless ? "ml" : ""} ${isStart ? "start" : ""} ${isEnd ? "end" : ""}`}
                          />
                        )}
                        {cellBarriers && cellBarriers.length > 0 && (
                          <span className="rg-barrier-dot" />
                        )}
                        {cellMode !== null && (
                          <span className={`rg-cell-badge mode-${cellMode}`}>
                            {formatAccessMode(cellMode)}
                          </span>
                        )}
                      </td>
                    );
                  })}
                  <td className="rg-cell-tail-spacer" aria-hidden="true" />
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
};
