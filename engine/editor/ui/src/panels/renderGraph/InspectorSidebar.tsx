import React from "react";
import {
  NONE_U16,
  formatAccessMode,
  formatAspect,
  formatBacking,
  formatBarrierKind,
  formatBytes,
  formatDepKind,
  formatLoadOp,
  formatPassKind,
  formatStateFlags,
  formatStoreOp,
  formatUsageFlags,
  type RgDebugAccess,
  type RgDebugBarrier,
  type RgSnapshot,
} from "@/core/renderGraphBinary";
import { getScopePath, type RgSelection } from "./types";

interface InspectorSidebarProps {
  snapshot: RgSnapshot;
  selection: RgSelection;
  onSelect: (sel: RgSelection) => void;
}

function formatSubresource(
  aspect: number,
  baseMip: number,
  mipCount: number,
  baseLayer: number,
  layerCount?: number
): string {
  const parts: string[] = [];
  if (aspect !== 0) parts.push(formatAspect(aspect));
  if (mipCount !== NONE_U16) parts.push(`Mip ${baseMip}..${baseMip + mipCount}`);
  else if (baseMip > 0) parts.push(`Mip ${baseMip}+`);
  if (layerCount !== undefined && layerCount !== NONE_U16) {
    parts.push(`Layer ${baseLayer}..${baseLayer + layerCount}`);
  } else if (baseLayer > 0) {
    parts.push(`Layer ${baseLayer}+`);
  }
  return parts.length > 0 ? parts.join(" · ") : "Whole";
}

export const InspectorSidebar: React.FC<InspectorSidebarProps> = ({
  snapshot,
  selection,
  onSelect,
}) => {
  if (!selection) {
    const alivePasses = snapshot.passes.filter((p) => !p.isCulled).length;
    const culledPasses = snapshot.passes.length - alivePasses;
    const memorylessCount = snapshot.resources.filter((r) => r.isMemoryless).length;
    const savedPct =
      snapshot.logicalMemoryBytes > 0
        ? Math.max(
            0,
            Math.round((1 - snapshot.physicalMemoryBytes / snapshot.logicalMemoryBytes) * 100)
          )
        : 0;
    return (
      <aside className="rg-inspector">
        <div className="rg-insp-header">
          <span className="rg-insp-title">帧诊断概览</span>
          <span className="rg-pill">Frame #{snapshot.frameIndex}</span>
        </div>
        <div className="rg-insp-body">
          <div className="rg-kv-grid">
            <span className="rg-kv-k">执行 Pass</span>
            <span className="rg-kv-v">
              {alivePasses} 活跃 / {culledPasses} 裁剪
            </span>
            <span className="rg-kv-k">物理 RenderPass</span>
            <span className="rg-kv-v">
              {snapshot.rpGroups.length} 组 ({snapshot.subpasses.length} Subpass)
            </span>
            <span className="rg-kv-k">显存池压缩</span>
            <span className="rg-kv-v">
              {formatBytes(snapshot.physicalMemoryBytes)} /{" "}
              {formatBytes(snapshot.logicalMemoryBytes)} (省 {savedPct}%)
            </span>
            <span className="rg-kv-k">Memoryless 附件</span>
            <span className="rg-kv-v">{memorylessCount} 个 (0 RAM)</span>
            <span className="rg-kv-k">同步 Barrier</span>
            <span className="rg-kv-v">{snapshot.barriers.length} 条</span>
          </div>

          <div className="rg-insp-section">
            <div className="rg-insp-sec-title">设备能力标志</div>
            <div className="rg-tag-row">
              <span className={`rg-chip ${snapshot.transientAttachments ? "ok" : "muted"}`}>
                TRANSIENT {snapshot.transientAttachments ? "ON" : "OFF"}
              </span>
              <span className={`rg-chip ${snapshot.nativeSubpasses ? "ok" : "warn"}`}>
                Subpass {snapshot.nativeSubpasses ? "Native" : "Lowered"}
              </span>
              <span className={`rg-chip ${snapshot.framebufferFetch ? "ok" : "muted"}`}>
                Fetch {snapshot.framebufferFetch ? "HW" : "Ping-Pong"}
              </span>
              {snapshot.immediateMode && <span className="rg-chip danger">ImmediateMode</span>}
            </div>
          </div>

          <div className="rg-insp-hint">
            点击任意 Pass 节点、依赖边、资源行或池槽位查看详细读写列表、Load/Store 推导、Memoryless 资格与 Pre-Barriers。
          </div>
        </div>
      </aside>
    );
  }

  if (selection.kind === "pass") {
    const pass = snapshot.passes.find((p) => p.id === selection.id);
    if (!pass) return null;
    const accesses = snapshot.accesses.slice(
      pass.accessStart,
      pass.accessStart + pass.accessCount
    );
    const barriers = snapshot.barriers.slice(
      pass.barrierStart,
      pass.barrierStart + pass.barrierCount
    );
    const reads = accesses.filter((a) => a.mode === 0);
    const writes = accesses.filter((a) => a.mode !== 0);
    const rpGroup = pass.rpGroupId !== null ? snapshot.rpGroups[pass.rpGroupId] : null;

    return (
      <aside className="rg-inspector">
        <div className="rg-insp-header">
          <div>
            <div className="rg-insp-title">{pass.name}</div>
            <div className="rg-insp-sub">{getScopePath(snapshot, pass.scopeId)}</div>
          </div>
          <button className="rg-btn-ghost" onClick={() => onSelect(null)}>
            清除
          </button>
        </div>

        <div className="rg-insp-body">
          <div className="rg-tag-row">
            <span className={`rg-chip kind-${pass.kind}`}>{formatPassKind(pass.kind)}</span>
            {pass.isCulled ? (
              <span className="rg-chip danger">CULLED</span>
            ) : (
              <span className="rg-chip">Order #{pass.execOrder}</span>
            )}
            {rpGroup && (
              <span className={`rg-chip ${rpGroup.loweredFromSubpass ? "warn" : "accent"}`}>
                RP #{pass.rpGroupId} · SP {pass.subpassIndex}
                {rpGroup.loweredFromSubpass ? " (Lowered)" : ""}
              </span>
            )}
            <span className="rg-chip muted">
              GPU: {pass.gpuTimeMs !== null ? `${pass.gpuTimeMs.toFixed(2)} ms` : "未采集"}
            </span>
          </div>

          <div className="rg-insp-section">
            <div className="rg-insp-sec-title">写入 / 附件输出 ({writes.length})</div>
            {writes.length === 0 ? (
              <div className="rg-empty-mini">无写入资源</div>
            ) : (
              writes.map((acc, idx) => (
                <AccessRow
                  key={`w-${idx}`}
                  snapshot={snapshot}
                  access={acc}
                  onJump={() => onSelect({ kind: "resource", id: acc.resourceId })}
                />
              ))
            )}
          </div>

          <div className="rg-insp-section">
            <div className="rg-insp-sec-title">读取输入 ({reads.length})</div>
            {reads.length === 0 ? (
              <div className="rg-empty-mini">无输入资源</div>
            ) : (
              reads.map((acc, idx) => (
                <AccessRow
                  key={`r-${idx}`}
                  snapshot={snapshot}
                  access={acc}
                  onJump={() => onSelect({ kind: "resource", id: acc.resourceId })}
                />
              ))
            )}
          </div>

          <div className="rg-insp-section">
            <div className="rg-insp-sec-title">Pre-Barriers ({barriers.length})</div>
            {barriers.length === 0 ? (
              <div className="rg-empty-mini">无需额外同步屏障</div>
            ) : (
              barriers.map((b, idx) => (
                <BarrierCard
                  key={`b-${idx}`}
                  snapshot={snapshot}
                  barrier={b}
                  onSelectResource={(id) => onSelect({ kind: "resource", id })}
                />
              ))
            )}
          </div>
        </div>
      </aside>
    );
  }

  if (selection.kind === "resource") {
    const res = snapshot.resources.find((r) => r.id === selection.id);
    if (!res) return null;
    const accesses = snapshot.accesses.filter((a) => a.resourceId === res.id);
    const barriers = snapshot.barriers.filter((b) => b.resourceId === res.id);
    const aliasedNeighbors =
      res.poolSlotId !== null
        ? snapshot.resources.filter((r) => r.poolSlotId === res.poolSlotId && r.id !== res.id)
        : [];
    const pingPongSource =
      res.pingPongSource !== null
        ? snapshot.resources.find((r) => r.id === res.pingPongSource)
        : null;

    return (
      <aside className="rg-inspector">
        <div className="rg-insp-header">
          <div>
            <div className="rg-insp-title">{res.name}</div>
            <div className="rg-insp-sub">
              {res.kind === 1
                ? `Buffer · ${formatBytes(res.sizeBytes)}`
                : `${res.width}×${res.height}${res.depthOrLayers > 1 ? `×${res.depthOrLayers}` : ""} · ${res.format}${res.samples > 1 ? ` · ${res.samples}x MSAA` : ""}`}
            </div>
          </div>
          <button className="rg-btn-ghost" onClick={() => onSelect(null)}>
            清除
          </button>
        </div>

        <div className="rg-insp-body">
          <div className="rg-tag-row">
            <span className="rg-chip">{formatBacking(res.backing)}</span>
            {res.isCulled && <span className="rg-chip danger">CULLED</span>}
            {res.isMemoryless ? (
              <span className="rg-chip ok">Memoryless · 0 RAM</span>
            ) : res.memorylessEligible ? (
              <span className="rg-chip warn">Memoryless 候选 (设备未支持)</span>
            ) : null}
            {res.poolSlotId !== null && (
              <span className="rg-chip accent">
                Slot #{res.poolSlotId}
                {res.kind === 1 ? ` (+${formatBytes(res.poolOffset)})` : ""}
              </span>
            )}
          </div>

          <div className="rg-kv-grid">
            <span className="rg-kv-k">生命周期</span>
            <span className="rg-kv-v">
              {res.firstUse !== null && res.lastUse !== null
                ? `Pass #${res.firstUse} → #${res.lastUse}`
                : "未使用"}
            </span>
            <span className="rg-kv-k">估算大小</span>
            <span className="rg-kv-v">{formatBytes(res.sizeBytes)}</span>
            <span className="rg-kv-k">推导 Usage</span>
            <span className="rg-kv-v mono">{formatUsageFlags(res.deducedUsage, res.kind === 1)}</span>
          </div>

          {pingPongSource && (
            <div className="rg-insp-section">
              <div className="rg-insp-sec-title">Fetch Ping-Pong 来源</div>
              <button
                className="rg-jump-row"
                onClick={() => onSelect({ kind: "resource", id: pingPongSource.id })}
              >
                <span>{pingPongSource.name}</span>
                <span className="rg-muted">跳转 →</span>
              </button>
            </div>
          )}

          {aliasedNeighbors.length > 0 && (
            <div className="rg-insp-section">
              <div className="rg-insp-sec-title">
                同槽位物理复用资源 ({aliasedNeighbors.length})
              </div>
              {aliasedNeighbors.map((n) => (
                <button
                  key={n.id}
                  className="rg-jump-row"
                  onClick={() => onSelect({ kind: "resource", id: n.id })}
                >
                  <span>{n.name}</span>
                  <span className="rg-muted">
                    #{n.firstUse ?? "-"}..{n.lastUse ?? "-"}
                  </span>
                </button>
              ))}
            </div>
          )}

          <div className="rg-insp-section">
            <div className="rg-insp-sec-title">读写 Pass 时间线 ({accesses.length})</div>
            {accesses.map((acc, idx) => {
              const p = snapshot.passes.find((x) => x.id === acc.passId);
              return (
                <button
                  key={`ra-${idx}`}
                  className="rg-jump-row"
                  onClick={() => onSelect({ kind: "pass", id: acc.passId })}
                >
                  <span className={`rg-mode-badge mode-${acc.mode}`}>
                    {formatAccessMode(acc.mode)}
                  </span>
                  <span className="rg-jump-name">{p?.name ?? `Pass #${acc.passId}`}</span>
                  <span className="rg-muted mono">{formatStateFlags(acc.stateFlags)}</span>
                </button>
              );
            })}
          </div>

          {barriers.length > 0 && (
            <div className="rg-insp-section">
              <div className="rg-insp-sec-title">关联 Barrier ({barriers.length})</div>
              {barriers.map((b, idx) => (
                <BarrierCard
                  key={`rb-${idx}`}
                  snapshot={snapshot}
                  barrier={b}
                  onSelectResource={(id) => onSelect({ kind: "resource", id })}
                />
              ))}
            </div>
          )}
        </div>
      </aside>
    );
  }

  // Edge selection
  const edge = snapshot.edges[selection.index];
  if (!edge) return null;
  const fromPass = snapshot.passes.find((p) => p.id === edge.fromPass);
  const toPass = snapshot.passes.find((p) => p.id === edge.toPass);
  const res = snapshot.resources.find((r) => r.id === edge.resourceId);

  return (
    <aside className="rg-inspector">
      <div className="rg-insp-header">
        <span className="rg-insp-title">依赖边 · {formatDepKind(edge.depKind)}</span>
        <button className="rg-btn-ghost" onClick={() => onSelect(null)}>
          清除
        </button>
      </div>
      <div className="rg-insp-body">
        <div className="rg-insp-section">
          <div className="rg-insp-sec-title">上游 Pass</div>
          <button
            className="rg-jump-row"
            onClick={() => onSelect({ kind: "pass", id: edge.fromPass })}
          >
            <span>{fromPass?.name ?? `Pass #${edge.fromPass}`}</span>
            <span className="rg-muted">跳转 →</span>
          </button>
        </div>
        <div className="rg-insp-section">
          <div className="rg-insp-sec-title">下游 Pass</div>
          <button
            className="rg-jump-row"
            onClick={() => onSelect({ kind: "pass", id: edge.toPass })}
          >
            <span>{toPass?.name ?? `Pass #${edge.toPass}`}</span>
            <span className="rg-muted">跳转 →</span>
          </button>
        </div>
        <div className="rg-insp-section">
          <div className="rg-insp-sec-title">关联资源</div>
          <button
            className="rg-jump-row"
            onClick={() => onSelect({ kind: "resource", id: edge.resourceId })}
          >
            <span>{res?.name ?? `Res #${edge.resourceId}`}</span>
            <span className="rg-muted">{res ? formatBytes(res.sizeBytes) : ""}</span>
          </button>
        </div>
      </div>
    </aside>
  );
};

const AccessRow: React.FC<{
  snapshot: RgSnapshot;
  access: RgDebugAccess;
  onJump: () => void;
}> = ({ snapshot, access, onJump }) => {
  const res = snapshot.resources.find((r) => r.id === access.resourceId);
  return (
    <button className="rg-access-card" onClick={onJump}>
      <div className="rg-access-top">
        <span className={`rg-mode-badge mode-${access.mode}`}>
          {formatAccessMode(access.mode)}
        </span>
        <span className="rg-jump-name">{res?.name ?? `Res #${access.resourceId}`}</span>
        <span className="rg-muted mono">{formatStateFlags(access.stateFlags)}</span>
      </div>
      {access.isAttachment && (
        <div className="rg-access-ops">
          <span className={`rg-op-chip ${access.loadOptDontCare ? "opt" : ""}`}>
            Load: {formatLoadOp(access.loadOp)}
            {access.loadOptDontCare ? " ✓" : ""}
          </span>
          <span className={`rg-op-chip ${access.storeOptDiscard ? "opt" : ""}`}>
            Store: {formatStoreOp(access.storeOp)}
            {access.storeOptDiscard ? " ✓" : ""}
          </span>
          {res?.isMemoryless && <span className="rg-op-chip opt">Memoryless</span>}
        </div>
      )}
    </button>
  );
};

const BarrierCard: React.FC<{
  snapshot: RgSnapshot;
  barrier: RgDebugBarrier;
  onSelectResource: (id: number) => void;
}> = ({ snapshot, barrier, onSelectResource }) => {
  const res = snapshot.resources.find((r) => r.id === barrier.resourceId);
  const prev =
    barrier.aliasPrevResource !== null
      ? snapshot.resources.find((r) => r.id === barrier.aliasPrevResource)
      : null;
  return (
    <div
      className="rg-barrier-card"
      onClick={() => onSelectResource(barrier.resourceId)}
      role="button"
      tabIndex={0}
    >
      <div className="rg-barrier-top">
        <span className={`rg-chip bkind-${barrier.kind}`}>
          {formatBarrierKind(barrier.kind)}
        </span>
        <span className="rg-jump-name">{res?.name ?? `Res #${barrier.resourceId}`}</span>
        <span className="rg-muted">
          {formatSubresource(
            barrier.aspect,
            barrier.baseMip,
            barrier.mipCount,
            barrier.baseLayer,
            barrier.layerCount
          )}
        </span>
      </div>
      <div className="rg-barrier-states mono">
        {formatStateFlags(barrier.oldState)} → {formatStateFlags(barrier.newState)}
      </div>
      {prev && (
        <div className="rg-barrier-alias">
          物理槽位复用自: <strong>{prev.name}</strong>
        </div>
      )}
    </div>
  );
};
