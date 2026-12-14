import type { RgDebugEdge, RgDebugPass, RgSnapshot } from "@/core/renderGraphBinary";

export interface DagNodeLayout {
  pass: RgDebugPass;
  x: number;
  y: number;
  w: number;
  h: number;
  layer: number;
  matchesSearch: boolean;
}

export interface DagEdgeLayout {
  index: number;
  edge: RgDebugEdge;
  isCulled: boolean;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

export interface DagRpGroupBox {
  rpGroupId: number;
  x: number;
  y: number;
  w: number;
  h: number;
  passCount: number;
  subpassCount: number;
  loweredFromSubpass: boolean;
}

export interface DagScopeBox {
  scopeId: number;
  name: string;
  x: number;
  y: number;
  w: number;
  h: number;
  passCount: number;
  collapsed: boolean;
}

export interface DagLayoutResult {
  nodes: DagNodeLayout[];
  edges: DagEdgeLayout[];
  rpBoxes: DagRpGroupBox[];
  scopeBoxes: DagScopeBox[];
  width: number;
  height: number;
}

const NODE_W = 176;
const NODE_H = 54;
const COL_GAP = 72;
const ROW_GAP = 26;
const PAD_X = 48;
const PAD_Y = 56;

export interface DagLayoutOptions {
  showCulled: boolean;
  collapsedScopes: ReadonlySet<number>;
  searchQuery: string;
}

function isDescendantOfCollapsed(
  snapshot: RgSnapshot,
  scopeId: number,
  collapsedScopes: ReadonlySet<number>
): number | null {
  let cur: number | null = scopeId;
  let guard = 0;
  let collapsedAncestor: number | null = null;
  while (cur !== null && cur < snapshot.scopes.length && guard < 16) {
    if (collapsedScopes.has(cur)) collapsedAncestor = cur;
    cur = snapshot.scopes[cur].parent;
    guard += 1;
  }
  return collapsedAncestor;
}

/**
 * Pure TypeScript Sugiyama-style topological layered DAG layout with Barycenter
 * crossing reduction, Scope grouping, and merged RenderPassGroup bounding boxes.
 */
export function computeDagLayout(
  snapshot: RgSnapshot,
  opts: DagLayoutOptions
): DagLayoutResult {
  const query = opts.searchQuery.trim().toLowerCase();

  // Filter visible passes (respecting showCulled & collapsed scopes).
  const visiblePasses: RgDebugPass[] = [];
  const collapsedCounts = new Map<number, number>();
  for (const p of snapshot.passes) {
    if (p.isCulled && !opts.showCulled) continue;
    const collapsed = isDescendantOfCollapsed(snapshot, p.scopeId, opts.collapsedScopes);
    if (collapsed !== null) {
      collapsedCounts.set(collapsed, (collapsedCounts.get(collapsed) ?? 0) + 1);
      continue;
    }
    visiblePasses.push(p);
  }

  const visibleById = new Map<number, RgDebugPass>();
  for (const p of visiblePasses) visibleById.set(p.id, p);

  // Build adjacency for visible edges.
  const incoming = new Map<number, number[]>();
  const outgoing = new Map<number, number[]>();
  for (const p of visiblePasses) {
    incoming.set(p.id, []);
    outgoing.set(p.id, []);
  }
  const visibleEdges: Array<{ index: number; edge: RgDebugEdge }> = [];
  for (let i = 0; i < snapshot.edges.length; i++) {
    const e = snapshot.edges[i];
    if (visibleById.has(e.fromPass) && visibleById.has(e.toPass) && e.fromPass !== e.toPass) {
      visibleEdges.push({ index: i, edge: e });
      incoming.get(e.toPass)!.push(e.fromPass);
      outgoing.get(e.fromPass)!.push(e.toPass);
    }
  }

  // Step 1: Longest-path topological layering (keeps DAG strictly left-to-right).
  // Declaration order (`pass.id`) is a valid topological order for both alive and culled passes.
  const layerOf = new Map<number, number>();
  const sorted = [...visiblePasses].sort((a, b) => a.id - b.id);

  for (const p of sorted) {
    const preds = incoming.get(p.id) ?? [];
    let best = 0;
    for (const pred of preds) {
      best = Math.max(best, (layerOf.get(pred) ?? 0) + 1);
    }
    // Keep same-RP merged passes in contiguous columns if they have no explicit edge separation.
    if (p.rpGroupId !== null && preds.length === 0) {
      const grp = snapshot.rpGroups[p.rpGroupId];
      if (grp && p.execOrder !== null && p.execOrder > grp.firstPass) {
        best = Math.max(best, p.execOrder - grp.firstPass);
      }
    }
    layerOf.set(p.id, best);
  }

  // Group into columns
  let maxLayer = 0;
  for (const l of layerOf.values()) if (l > maxLayer) maxLayer = l;
  const columns: RgDebugPass[][] = Array.from({ length: maxLayer + 1 }, () => []);
  for (const p of sorted) {
    columns[layerOf.get(p.id) ?? 0].push(p);
  }

  // Step 2: Barycenter heuristic (2 forward + 1 backward sweeps) grouped by scopeId to minimize crossings.
  const orderIndex = new Map<number, number>();
  const refreshIndices = () => {
    for (const col of columns) {
      col.forEach((p, idx) => orderIndex.set(p.id, idx));
    }
  };
  refreshIndices();

  for (let sweep = 0; sweep < 2; sweep++) {
    for (let c = 1; c < columns.length; c++) {
      columns[c].sort((a, b) => {
        const aPreds = incoming.get(a.id) ?? [];
        const bPreds = incoming.get(b.id) ?? [];
        const aScore =
          aPreds.length > 0
            ? aPreds.reduce((acc, id) => acc + (orderIndex.get(id) ?? 0), 0) / aPreds.length
            : a.scopeId * 10 + (orderIndex.get(a.id) ?? 0);
        const bScore =
          bPreds.length > 0
            ? bPreds.reduce((acc, id) => acc + (orderIndex.get(id) ?? 0), 0) / bPreds.length
            : b.scopeId * 10 + (orderIndex.get(b.id) ?? 0);
        if (Math.abs(aScore - bScore) > 0.01) return aScore - bScore;
        return a.scopeId - b.scopeId || a.id - b.id;
      });
      refreshIndices();
    }
    for (let c = columns.length - 2; c >= 0; c--) {
      columns[c].sort((a, b) => {
        const aSuccs = outgoing.get(a.id) ?? [];
        const bSuccs = outgoing.get(b.id) ?? [];
        const aScore =
          aSuccs.length > 0
            ? aSuccs.reduce((acc, id) => acc + (orderIndex.get(id) ?? 0), 0) / aSuccs.length
            : orderIndex.get(a.id) ?? 0;
        const bScore =
          bSuccs.length > 0
            ? bSuccs.reduce((acc, id) => acc + (orderIndex.get(id) ?? 0), 0) / bSuccs.length
            : orderIndex.get(b.id) ?? 0;
        if (Math.abs(aScore - bScore) > 0.01) return aScore - bScore;
        return a.scopeId - b.scopeId || a.id - b.id;
      });
      refreshIndices();
    }
  }

  // Step 3: Assign pixel coordinates
  const nodeMap = new Map<number, DagNodeLayout>();
  const nodes: DagNodeLayout[] = [];
  let maxX = PAD_X + NODE_W;
  let maxY = PAD_Y + NODE_H;

  for (let c = 0; c < columns.length; c++) {
    const col = columns[c];
    for (let r = 0; r < col.length; r++) {
      const p = col[r];
      const x = PAD_X + c * (NODE_W + COL_GAP);
      const y = PAD_Y + r * (NODE_H + ROW_GAP);
      const matchesSearch =
        query.length > 0 &&
        (p.name.toLowerCase().includes(query) ||
          (snapshot.scopes[p.scopeId]?.name.toLowerCase().includes(query) ?? false));
      const layout: DagNodeLayout = {
        pass: p,
        x,
        y,
        w: NODE_W,
        h: NODE_H,
        layer: c,
        matchesSearch,
      };
      nodeMap.set(p.id, layout);
      nodes.push(layout);
      if (x + NODE_W > maxX) maxX = x + NODE_W;
      if (y + NODE_H > maxY) maxY = y + NODE_H;
    }
  }

  // Step 4: Route edges
  const edges: DagEdgeLayout[] = [];
  for (const { index, edge } of visibleEdges) {
    const src = nodeMap.get(edge.fromPass);
    const dst = nodeMap.get(edge.toPass);
    if (!src || !dst) continue;
    edges.push({
      index,
      edge,
      isCulled: src.pass.isCulled || dst.pass.isCulled,
      x1: src.x + src.w,
      y1: src.y + src.h * 0.5,
      x2: dst.x,
      y2: dst.y + dst.h * 0.5,
    });
  }

  // Step 5: Compute merged RenderPassGroup boxes
  const rpMembers = new Map<number, DagNodeLayout[]>();
  for (const n of nodes) {
    if (n.pass.rpGroupId !== null) {
      const grp = snapshot.rpGroups[n.pass.rpGroupId];
      if (grp && (grp.passCount > 1 || grp.subpassCount > 1 || grp.loweredFromSubpass)) {
        const list = rpMembers.get(n.pass.rpGroupId) ?? [];
        list.push(n);
        rpMembers.set(n.pass.rpGroupId, list);
      }
    }
  }
  const rpBoxes: DagRpGroupBox[] = [];
  for (const [rpGroupId, members] of rpMembers) {
    const grp = snapshot.rpGroups[rpGroupId];
    let minX = Infinity,
      minY = Infinity,
      boxMaxX = -Infinity,
      boxMaxY = -Infinity;
    for (const m of members) {
      minX = Math.min(minX, m.x);
      minY = Math.min(minY, m.y);
      boxMaxX = Math.max(boxMaxX, m.x + m.w);
      boxMaxY = Math.max(boxMaxY, m.y + m.h);
    }
    rpBoxes.push({
      rpGroupId,
      x: minX - 10,
      y: minY - 22,
      w: boxMaxX - minX + 20,
      h: boxMaxY - minY + 32,
      passCount: grp.passCount,
      subpassCount: grp.subpassCount,
      loweredFromSubpass: grp.loweredFromSubpass,
    });
  }

  // Step 6: Compute Scope boxes (skipping root scope 0)
  const scopeMembers = new Map<number, DagNodeLayout[]>();
  for (const n of nodes) {
    if (n.pass.scopeId === 0) continue;
    const list = scopeMembers.get(n.pass.scopeId) ?? [];
    list.push(n);
    scopeMembers.set(n.pass.scopeId, list);
  }
  const scopeBoxes: DagScopeBox[] = [];
  for (const [scopeId, members] of scopeMembers) {
    const scope = snapshot.scopes[scopeId];
    if (!scope) continue;
    let minX = Infinity,
      minY = Infinity,
      boxMaxX = -Infinity,
      boxMaxY = -Infinity;
    for (const m of members) {
      minX = Math.min(minX, m.x);
      minY = Math.min(minY, m.y);
      boxMaxX = Math.max(boxMaxX, m.x + m.w);
      boxMaxY = Math.max(boxMaxY, m.y + m.h);
    }
    scopeBoxes.push({
      scopeId,
      name: scope.name,
      x: minX - 18,
      y: minY - 38,
      w: boxMaxX - minX + 36,
      h: boxMaxY - minY + 52,
      passCount: members.length,
      collapsed: false,
    });
  }
  // Place collapsed scope pill cards at bottom row so users can re-expand them with 1 click
  let collapsedX = PAD_X;
  for (const [scopeId, count] of collapsedCounts) {
    const scope = snapshot.scopes[scopeId];
    if (!scope) continue;
    const y = maxY + 36;
    scopeBoxes.push({
      scopeId,
      name: scope.name,
      x: collapsedX,
      y,
      w: 196,
      h: 34,
      passCount: count,
      collapsed: true,
    });
    collapsedX += 212;
    maxX = Math.max(maxX, collapsedX);
  }
  if (collapsedCounts.size > 0) maxY += 86;

  return {
    nodes,
    edges,
    rpBoxes,
    scopeBoxes,
    width: Math.max(680, maxX + PAD_X),
    height: Math.max(300, maxY + PAD_Y),
  };
}
