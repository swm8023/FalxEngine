import React, { useMemo } from "react";
import { formatBytes, type RgDebugResource } from "@/core/renderGraphBinary";
import type { RgPanelContextProps } from "./types";

export const ResourcePoolView: React.FC<RgPanelContextProps> = ({
  snapshot,
  selection,
  onSelect,
  searchQuery,
}) => {
  const query = searchQuery.trim().toLowerCase();
  const alivePassCount = useMemo(
    () => Math.max(1, snapshot.passes.filter((p) => !p.isCulled).length),
    [snapshot.passes]
  );

  const slotGroups = useMemo(() => {
    const bySlot = new Map<number, RgDebugResource[]>();
    for (const r of snapshot.resources) {
      if (r.poolSlotId === null || r.isCulled) continue;
      const list = bySlot.get(r.poolSlotId) ?? [];
      list.push(r);
      bySlot.set(r.poolSlotId, list);
    }
    return snapshot.poolSlots
      .map((slot) => ({
        slot,
        members: (bySlot.get(slot.slotId) ?? []).sort(
          (a, b) => (a.firstUse ?? 0) - (b.firstUse ?? 0)
        ),
      }))
      .filter(({ slot, members }) => {
        if (query.length === 0) return true;
        if (slot.descSummary.toLowerCase().includes(query)) return true;
        return members.some((m) => m.name.toLowerCase().includes(query));
      });
  }, [snapshot.poolSlots, snapshot.resources, query]);

  const savedBytes = Math.max(0, snapshot.logicalMemoryBytes - snapshot.physicalMemoryBytes);
  const ratioPct =
    snapshot.logicalMemoryBytes > 0
      ? Math.min(100, Math.round((snapshot.physicalMemoryBytes / snapshot.logicalMemoryBytes) * 100))
      : 0;
  const savedPct = Math.max(0, 100 - ratioPct);
  const memorylessCount = snapshot.poolSlots.filter((s) => s.isMemoryless).length;

  return (
    <div className="rg-pool-wrap">
      <div className="rg-pool-summary">
        <div className="rg-pool-stats">
          <div>
            <span className="rg-muted">物理显存池</span>{" "}
            <strong>{formatBytes(snapshot.physicalMemoryBytes)}</strong>
          </div>
          <div>
            <span className="rg-muted">逻辑峰值需求</span>{" "}
            <strong>{formatBytes(snapshot.logicalMemoryBytes)}</strong>
          </div>
          <div>
            <span className="rg-muted">节省显存</span>{" "}
            <strong className="rg-ok-text">
              {formatBytes(savedBytes)} ({savedPct}%)
            </strong>
          </div>
          <div>
            <span className="rg-muted">Memoryless 槽位</span>{" "}
            <strong className="rg-ok-text">{memorylessCount} 个 (0 RAM)</strong>
          </div>
        </div>
        <div className="rg-meter-track" title={`物理占用 ${ratioPct}% · 节省 ${savedPct}%`}>
          <div className="rg-meter-fill" style={{ width: `${ratioPct}%` }} />
        </div>
      </div>

      <div className="rg-pool-list">
        {slotGroups.length === 0 ? (
          <div className="rg-empty-state">当前帧没有活跃的瞬态池槽位。</div>
        ) : (
          slotGroups.map(({ slot, members }) => (
            <div
              key={slot.slotId}
              className={`rg-slot-row ${slot.isMemoryless ? "memoryless" : ""}`}
            >
              <div
                className="rg-slot-meta"
                title={`Slot #${slot.slotId} (${slot.isBuffer ? "BUF" : "TEX"}) · ${slot.descSummary} · ${
                  slot.isMemoryless ? "On-Chip Tile · 0 RAM" : formatBytes(slot.capacityBytes)
                } · ${members.length} 逻辑资源`}
              >
                <div className="rg-slot-title">
                  <span className="rg-slot-id">Slot #{slot.slotId}</span>
                  <span className={`rg-tiny-badge ${slot.isBuffer ? "buf" : "tex"}`}>
                    {slot.isBuffer ? "BUF" : "TEX"}
                  </span>
                  {slot.isMemoryless && <span className="rg-tiny-badge ok">ML</span>}
                  <span className="rg-slot-cap">
                    {slot.isMemoryless ? "0 RAM" : formatBytes(slot.capacityBytes)}
                  </span>
                </div>
                <div className="rg-slot-desc">
                  {slot.descSummary} · {members.length} 资源
                </div>
              </div>

              <div className="rg-slot-timeline">
                {members.map((res) => {
                  const first = res.firstUse ?? 0;
                  const last = res.lastUse ?? first;
                  const leftPct = (first / alivePassCount) * 100;
                  const widthPct = Math.max(6, ((last - first + 1) / alivePassCount) * 100);
                  const isSel = selection?.kind === "resource" && selection.id === res.id;
                  return (
                    <button
                      key={res.id}
                      className={`rg-slot-block ${isSel ? "selected" : ""} ${res.isMemoryless ? "ml" : ""}`}
                      style={{ left: `${leftPct}%`, width: `${Math.min(100 - leftPct, widthPct)}%` }}
                      onClick={() => onSelect({ kind: "resource", id: res.id })}
                      title={`${res.name} · Pass #${first}..#${last} · ${formatBytes(res.sizeBytes)}${res.kind === 1 ? ` · offset +${formatBytes(res.poolOffset)}` : ""}`}
                    >
                      <span className="rg-slot-block-name">{res.name}</span>
                      <span className="rg-slot-block-range">
                        #{first}..{last}
                        {res.kind === 1 ? ` @${formatBytes(res.poolOffset)}` : ""}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
};
