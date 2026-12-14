import React, { useMemo, useRef, useState } from "react";
import { formatDepKind, formatPassKind } from "@/core/renderGraphBinary";
import { computeDagLayout } from "./layout";
import type { RgPanelContextProps } from "./types";

export const DagGraphView: React.FC<RgPanelContextProps> = ({
  snapshot,
  selection,
  onSelect,
  showCulled,
  searchQuery,
}) => {
  const [collapsedScopes, setCollapsedScopes] = useState<Set<number>>(() => new Set());
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 16, y: 16 });
  const dragRef = useRef<{ x: number; y: number; panX: number; panY: number } | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);

  const layout = useMemo(
    () => computeDagLayout(snapshot, { showCulled, collapsedScopes, searchQuery }),
    [snapshot, showCulled, collapsedScopes, searchQuery]
  );

  // Highlighting map when a resource or pass is selected
  const { passRoleMap, highlightedEdgeIndices } = useMemo(() => {
    const roles = new Map<number, "selected" | "read" | "write" | "rw" | "neighbor">();
    const edges = new Set<number>();

    if (selection?.kind === "pass") {
      roles.set(selection.id, "selected");
      snapshot.edges.forEach((e, idx) => {
        if (e.fromPass === selection.id) {
          edges.add(idx);
          if (!roles.has(e.toPass)) roles.set(e.toPass, "neighbor");
        } else if (e.toPass === selection.id) {
          edges.add(idx);
          if (!roles.has(e.fromPass)) roles.set(e.fromPass, "neighbor");
        }
      });
    } else if (selection?.kind === "resource") {
      for (const acc of snapshot.accesses) {
        if (acc.resourceId !== selection.id) continue;
        const cur = roles.get(acc.passId);
        const next = acc.mode === 0 ? "read" : acc.mode === 1 ? "write" : "rw";
        if (!cur) roles.set(acc.passId, next);
        else if (cur !== next) roles.set(acc.passId, "rw");
      }
      snapshot.edges.forEach((e, idx) => {
        if (e.resourceId === selection.id) edges.add(idx);
      });
    } else if (selection?.kind === "edge") {
      const e = snapshot.edges[selection.index];
      if (e) {
        edges.add(selection.index);
        roles.set(e.fromPass, "write");
        roles.set(e.toPass, "read");
      }
    }
    return { passRoleMap: roles, highlightedEdgeIndices: edges };
  }, [snapshot, selection]);

  const toggleScope = (scopeId: number) => {
    setCollapsedScopes((prev) => {
      const next = new Set(prev);
      if (next.has(scopeId)) next.delete(scopeId);
      else next.add(scopeId);
      return next;
    });
  };

  const handleFit = () => {
    const el = containerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const sx = (rect.width - 24) / layout.width;
    const sy = (rect.height - 24) / layout.height;
    const nextZoom = Math.max(0.35, Math.min(1.15, Math.min(sx, sy)));
    setZoom(nextZoom);
    setPan({ x: 12, y: 12 });
  };

  const onWheel = (ev: React.WheelEvent) => {
    ev.preventDefault();
    const factor = ev.deltaY < 0 ? 1.1 : 0.9;
    setZoom((z) => Math.max(0.3, Math.min(2.2, Number((z * factor).toFixed(3)))));
  };

  const onPointerDown = (ev: React.PointerEvent) => {
    if (ev.button !== 0 && ev.button !== 1) return;
    if ((ev.target as HTMLElement).closest("[data-interactive='true']")) return;
    dragRef.current = { x: ev.clientX, y: ev.clientY, panX: pan.x, panY: pan.y };
    (ev.currentTarget as HTMLElement).setPointerCapture(ev.pointerId);
  };

  const onPointerMove = (ev: React.PointerEvent) => {
    if (!dragRef.current) return;
    setPan({
      x: dragRef.current.panX + (ev.clientX - dragRef.current.x),
      y: dragRef.current.panY + (ev.clientY - dragRef.current.y),
    });
  };

  const onPointerUp = () => {
    dragRef.current = null;
  };

  const hasSelection = selection !== null;

  return (
    <div
      ref={containerRef}
      className="rg-dag-stage"
      onWheel={onWheel}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
    >
      <div className="rg-dag-controls">
        <button className="rg-mini-btn" onClick={() => setZoom((z) => Math.min(2.2, z + 0.15))}>
          +
        </button>
        <span className="rg-zoom-readout">{Math.round(zoom * 100)}%</span>
        <button className="rg-mini-btn" onClick={() => setZoom((z) => Math.max(0.3, z - 0.15))}>
          -
        </button>
        <button className="rg-mini-btn" onClick={handleFit}>
          适应画布
        </button>
        {collapsedScopes.size > 0 && (
          <button className="rg-mini-btn" onClick={() => setCollapsedScopes(new Set())}>
            展开全部 Scope ({collapsedScopes.size})
          </button>
        )}
      </div>

      <svg className="rg-dag-svg" width="100%" height="100%">
        <defs>
          <marker id="rg-arrow-raw" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#38bdf8" />
          </marker>
          <marker id="rg-arrow-war" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#f59e0b" />
          </marker>
          <marker id="rg-arrow-waw" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#f43f5e" />
          </marker>
          <marker id="rg-arrow-culled" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#64748b" />
          </marker>
        </defs>

        <g transform={`translate(${pan.x}, ${pan.y}) scale(${zoom})`}>
          {/* Scope Group Containers */}
          {layout.scopeBoxes.map((sb) => (
            <g
              key={`scope-${sb.scopeId}`}
              className={`rg-scope-box ${sb.collapsed ? "collapsed" : ""}`}
            >
              <rect x={sb.x} y={sb.y} width={sb.w} height={sb.h} rx={8} />
              <g
                data-interactive="true"
                className="rg-scope-header"
                onClick={() => toggleScope(sb.scopeId)}
              >
                <rect x={sb.x + 8} y={sb.y + 6} width={Math.min(sb.w - 16, 180)} height={20} rx={4} />
                <text x={sb.x + 16} y={sb.y + 20}>
                  {sb.collapsed ? "▸" : "▾"} {sb.name} ({sb.passCount})
                </text>
              </g>
            </g>
          ))}

          {/* Merged RenderPassGroup Outlines */}
          {layout.rpBoxes.map((rb) => (
            <g
              key={`rp-${rb.rpGroupId}`}
              className={`rg-rp-box ${rb.loweredFromSubpass ? "lowered" : ""}`}
            >
              <rect x={rb.x} y={rb.y} width={rb.w} height={rb.h} rx={6} />
              <text x={rb.x + 8} y={rb.y + 13}>
                RP #{rb.rpGroupId} · {rb.passCount} Pass
                {rb.subpassCount > 1 ? ` · ${rb.subpassCount} SP` : ""}
                {rb.loweredFromSubpass ? " [Subpass Lowered]" : ""}
              </text>
            </g>
          ))}

          {/* Dependency Edges */}
          {layout.edges.map((el) => {
            const dx = Math.max(28, (el.x2 - el.x1) * 0.45);
            const path = `M ${el.x1} ${el.y1} C ${el.x1 + dx} ${el.y1}, ${el.x2 - dx} ${el.y2}, ${el.x2} ${el.y2}`;
            const isSelected = selection?.kind === "edge" && selection.index === el.index;
            const isHighlighted = highlightedEdgeIndices.has(el.index);
            const dimmed = hasSelection && !isHighlighted;
            const depClass =
              el.edge.depKind === 1 ? "war" : el.edge.depKind === 2 ? "waw" : "raw";
            const marker =
              el.isCulled && !isSelected && !isHighlighted
                ? "url(#rg-arrow-culled)"
                : el.edge.depKind === 1
                  ? "url(#rg-arrow-war)"
                  : el.edge.depKind === 2
                    ? "url(#rg-arrow-waw)"
                    : "url(#rg-arrow-raw)";
            const resName =
              snapshot.resources.find((r) => r.id === el.edge.resourceId)?.name ??
              `#${el.edge.resourceId}`;

            return (
              <g
                key={`edge-${el.index}`}
                data-interactive="true"
                className={`rg-dag-edge ${depClass} ${el.isCulled ? "culled" : ""} ${isSelected ? "selected" : ""} ${isHighlighted ? "hi" : ""} ${dimmed ? "dim" : ""}`}
                onClick={() => onSelect({ kind: "edge", index: el.index })}
              >
                <path className="rg-dag-edge-hit" d={path} />
                <path className="rg-dag-edge-line" d={path} markerEnd={marker} />
                <title>
                  {formatDepKind(el.edge.depKind)} · {resName}
                  {el.isCulled ? " (已裁剪关联)" : ""}
                </title>
              </g>
            );
          })}

          {/* Pass Nodes */}
          {layout.nodes.map((node) => {
            const p = node.pass;
            const role = passRoleMap.get(p.id);
            const dimmed = hasSelection && !role;
            return (
              <g
                key={`node-${p.id}`}
                data-interactive="true"
                transform={`translate(${node.x}, ${node.y})`}
                className={[
                  "rg-dag-node",
                  `kind-${p.kind}`,
                  p.isCulled ? "culled" : "",
                  role ? `role-${role}` : "",
                  node.matchesSearch ? "search-hit" : "",
                  dimmed ? "dim" : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
                onClick={() => onSelect({ kind: "pass", id: p.id })}
              >
                <rect width={node.w} height={node.h} rx={6} className="rg-node-bg" />
                <rect width={4} height={node.h} rx={2} className="rg-node-bar" />
                <text x={12} y={20} className="rg-node-title">
                  {p.name.length > 20 ? `${p.name.slice(0, 19)}…` : p.name}
                </text>
                <text x={12} y={37} className="rg-node-meta">
                  {formatPassKind(p.kind)}
                  {p.isCulled
                    ? ` · CULLED (原 #${p.id})`
                    : ` · #${p.execOrder}${p.barrierCount > 0 ? ` · ${p.barrierCount}B` : ""}`}
                </text>
                {p.gpuTimeMs !== null && (
                  <text x={node.w - 10} y={37} textAnchor="end" className="rg-node-time">
                    {p.gpuTimeMs.toFixed(2)}ms
                  </text>
                )}
              </g>
            );
          })}
        </g>
      </svg>
    </div>
  );
};
