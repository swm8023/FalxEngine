import type {
  RgDebugPass,
  RgDebugResource,
  RgSnapshot,
} from "@/core/renderGraphBinary";

export type ResourceSortMode = "lifetime" | "backing" | "size";

export interface TimelineRpSpan {
  key: string;
  span: number;
  aliveCount: number;
  skippedCulledCount: number;
  label: string;
  tooltip: string;
  merged: boolean;
  lowered: boolean;
  isCulled: boolean;
}

export interface TimelineLayoutOptions {
  showCulled: boolean;
  sortMode: ResourceSortMode;
  searchQuery: string;
}

export interface TimelineLayoutResult {
  passes: RgDebugPass[];
  rpHeaderSpans: TimelineRpSpan[];
  rpBoundaryPassIds: Set<number>;
  resources: RgDebugResource[];
  execOrderToCol: Map<number, number>;
  getResourceLifetimeCols: (
    res: RgDebugResource
  ) => { firstCol: number; lastCol: number } | null;
  isColumnInResourceLifetime: (res: RgDebugResource, colIdx: number) => boolean;
}

/**
 * Pure computation of TimelineMatrixView X-axis passes, merged RenderPass header spans,
 * Y-axis resource ordering, and column-based lifetime intervals.
 *
 * When `showCulled` is enabled:
 * - Culled passes stay in their original declaration position (`pass.id` order).
 * - Merged RenderPass spans bridge across inner culled passes continuously without
 *   swallowing culled passes that lie outside the group.
 * - Live resource lifetime bars span smoothly across intermediate culled columns.
 * - Culled resources under `lifetime` sort stay at their first referenced pass column.
 */
export function computeTimelineLayout(
  snapshot: RgSnapshot,
  opts: TimelineLayoutOptions
): TimelineLayoutResult {
  const query = opts.searchQuery.trim().toLowerCase();

  const passes = opts.showCulled
    ? [...snapshot.passes].sort((a, b) => a.id - b.id)
    : snapshot.passes
        .filter((p) => !p.isCulled)
        .sort((a, b) => (a.execOrder ?? 0) - (b.execOrder ?? 0) || a.id - b.id);

  const execOrderToCol = new Map<number, number>();
  const passIdToCol = new Map<number, number>();
  passes.forEach((p, idx) => {
    passIdToCol.set(p.id, idx);
    if (p.execOrder !== null) execOrderToCol.set(p.execOrder, idx);
  });

  const rpHeaderSpans: TimelineRpSpan[] = [];
  const rpBoundaryPassIds = new Set<number>();
  let i = 0;
  while (i < passes.length) {
    const p = passes[i];
    if (i > 0) rpBoundaryPassIds.add(p.id);
    if (p.rpGroupId === null) {
      rpHeaderSpans.push({
        key: `none-${p.id}`,
        span: 1,
        aliveCount: p.isCulled ? 0 : 1,
        skippedCulledCount: p.isCulled ? 1 : 0,
        label: p.isCulled ? "×" : p.kind === 1 ? "CS" : "CP",
        tooltip: p.isCulled
          ? `${p.name} (原 #${p.id} · 已裁剪)`
          : p.kind === 1
            ? "Compute Pass"
            : "Copy Pass",
        merged: false,
        lowered: false,
        isCulled: p.isCulled,
      });
      i += 1;
      continue;
    }

    const gid = p.rpGroupId;
    let j = i + 1;
    let end = i + 1;
    let aliveCount = 1;
    // Look ahead past inner culled passes, advancing `end` only when another pass
    // in the same RP group is encountered so outer culled passes stay independent.
    while (j < passes.length) {
      if (passes[j].rpGroupId === gid) {
        aliveCount += 1;
        end = j + 1;
        j += 1;
      } else if (passes[j].isCulled) {
        j += 1;
      } else {
        break;
      }
    }

    const span = end - i;
    const skippedCulledCount = span - aliveCount;
    const grp = snapshot.rpGroups[gid];
    const lowered = grp?.loweredFromSubpass ?? false;
    const skippedNote =
      skippedCulledCount > 0 ? `（跨过 ${skippedCulledCount} 个已裁剪 Pass）` : "";

    rpHeaderSpans.push({
      key: `rp-${gid}-${i}`,
      span,
      aliveCount,
      skippedCulledCount,
      label:
        aliveCount >= 3
          ? `RP#${gid} ×${aliveCount}`
          : aliveCount === 2
            ? `RP${gid}×2`
            : lowered
              ? `L${gid}`
              : `${gid}`,
      tooltip:
        aliveCount > 1
          ? `RP #${gid} · 合并 ${aliveCount} Pass${lowered ? " (Subpass Lowered)" : ""}${skippedNote}`
          : lowered
            ? `RP #${gid} (Subpass Lowered)`
            : `RP #${gid}`,
      merged: aliveCount > 1,
      lowered,
      isCulled: false,
    });
    i = end;
  }

  // First rendered column referencing each resource (fallback for culled resources)
  const firstAccessColByRes = new Map<number, number>();
  for (const acc of snapshot.accesses) {
    const col = passIdToCol.get(acc.passId);
    if (col === undefined) continue;
    const prev = firstAccessColByRes.get(acc.resourceId);
    if (prev === undefined || col < prev) {
      firstAccessColByRes.set(acc.resourceId, col);
    }
  }

  const getResourceSortCol = (res: RgDebugResource): number => {
    if (res.firstUse !== null) {
      return execOrderToCol.get(res.firstUse) ?? 9999;
    }
    return firstAccessColByRes.get(res.id) ?? 9999;
  };

  const filteredResources = snapshot.resources.filter((r) => {
    if (r.isCulled && !opts.showCulled) return false;
    if (query.length > 0) {
      const hit =
        r.name.toLowerCase().includes(query) ||
        r.format.toLowerCase().includes(query);
      if (!hit) return false;
    }
    return true;
  });

  const resources = [...filteredResources].sort((a, b) => {
    if (opts.sortMode === "size") return b.sizeBytes - a.sizeBytes || a.id - b.id;
    if (opts.sortMode === "backing") {
      return (
        a.backing - b.backing ||
        getResourceSortCol(a) - getResourceSortCol(b) ||
        a.id - b.id
      );
    }
    return getResourceSortCol(a) - getResourceSortCol(b) || a.id - b.id;
  });

  const getResourceLifetimeCols = (
    res: RgDebugResource
  ): { firstCol: number; lastCol: number } | null => {
    if (res.firstUse === null || res.lastUse === null) return null;
    const firstCol = execOrderToCol.get(res.firstUse);
    const lastCol = execOrderToCol.get(res.lastUse);
    if (firstCol === undefined || lastCol === undefined) return null;
    return { firstCol, lastCol };
  };

  const isColumnInResourceLifetime = (
    res: RgDebugResource,
    colIdx: number
  ): boolean => {
    const cols = getResourceLifetimeCols(res);
    if (!cols) return false;
    return colIdx >= cols.firstCol && colIdx <= cols.lastCol;
  };

  return {
    passes,
    rpHeaderSpans,
    rpBoundaryPassIds,
    resources,
    execOrderToCol,
    getResourceLifetimeCols,
    isColumnInResourceLifetime,
  };
}
