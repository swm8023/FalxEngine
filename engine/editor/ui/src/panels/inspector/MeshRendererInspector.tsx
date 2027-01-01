import React, { useMemo, useState } from "react";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Badge, Banner, Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { toast } from "@/core/toastStore";
import type { MapClient } from "@/core/mapClient";
import type { MeshProjection } from "@/core/types";
import { assignSlot, bindingState, usedSlots } from "./meshSlots";
import { MeshDefinitionEditor } from "./MeshDefinitionEditor";
import { MaterialInspector2 } from "../MaterialInspector2";
import "./meshRenderer.css";

const sources: Record<string, string> = {
  GameplayLod: "玩法单档",
  Gameplay: "玩法共享",
  InstanceLod: "实例单档",
  Instance: "实例共享",
  ModelLod: "模型单档",
  Model: "模型默认",
  Fallback: "引擎回退",
};
const lodLabel = (lod: number | null) => (lod == null ? "—" : "LOD" + lod);
const reportError = (e: unknown) => useConsoleStore.getState().push(String(e), "error");

// Opening a document or a preview is the only action here which needs asset data.
async function openAsset(uid: string) {
  const state = useEditorStore.getState();
  const bridge = state.bridge;
  if (!bridge || state.playStatus !== "editing") return;
  try {
    if (!state.snapshot.assets.some((a) => a.uid === uid)) {
      await bridge.queryAssets?.("", uid);
      if (bridge !== useEditorStore.getState().bridge) return;
      state.syncFromBridge();
    }
    const latest = useEditorStore.getState();
    const asset = latest.snapshot.assets.find((a) => a.uid === uid);
    if (!asset) throw new Error("找不到资产 " + uid);
    if (latest.playStatus === "editing") await latest.openAssetTab(asset);
  } catch (e) {
    reportError(e);
  }
}

function Override({
  maps,
  view,
  slot,
  lod,
  disabled,
}: {
  maps: MapClient;
  view: MeshProjection;
  slot: string;
  lod?: number;
  disabled: boolean;
}) {
  const [inline, setInline] = useState(false);
  const [creatingChild, setCreatingChild] = useState(false);
  const bridge = useEditorStore((s) => s.bridge);
  const assets = useEditorStore((s) => s.snapshot.assets);
  const syncFromBridge = useEditorStore((s) => s.syncFromBridge);
  const current = view.component.material_overrides?.find(
    (item) => item.slot === slot && item.lod === lod
  );
  const effectiveUid =
    current?.material ??
    (lod === undefined
      ? view.model.slots.find((s) => s.id === slot)?.default_material ?? null
      : null);
  const material = assets.find((a) => a.uid === effectiveUid);
  const label = lod === undefined ? "实例共享" : "单档例外";

  const change = (uid: string | null) => {
    if (disabled || (!uid && !current) || current?.material === uid) return;
    try {
      maps.edit("falx.mesh_renderer", assignSlot(view.component, slot, lod, uid));
      useEditorStore.getState().syncFromBridge();
      if (!uid) setInline(false);
    } catch (e) {
      reportError(e);
    }
  };

  const handleDeriveChild = () => {
    if (!bridge || !material || disabled || creatingChild) return;
    setCreatingChild(true);
    try {
      const baseName = material.packagePath.split("/").at(-1) || "mat";
      const folder = material.sourceFile.includes("/")
        ? material.sourceFile.slice(0, material.sourceFile.lastIndexOf("/"))
        : "assets/materials";
      const existingPaths = new Set(assets.map((a) => a.packagePath));
      let idx = 1;
      let candidate = `${baseName}_${slot}_inst`;
      while (existingPaths.has(`/${folder}/${candidate}`)) {
        idx += 1;
        candidate = `${baseName}_${slot}_inst_${idx}`;
      }
      const childUid = bridge.createMaterialInstance(folder, candidate, material.uid);
      maps.edit("falx.mesh_renderer", assignSlot(view.component, slot, lod, childUid));
      syncFromBridge();
      toast.ok(`已派生子材质实例 ${candidate} 并挂载至槽位 ${slot}`);
    } catch (e) {
      reportError(e);
      toast.error(String(e));
    } finally {
      setCreatingChild(false);
    }
  };

  return (
    <div
      className="mesh-override-box"
      data-override={lod ?? "shared"}
      data-slot={slot}
      data-material-uid={current?.material ?? ""}
    >
      <div className="mesh-line">
        <span className="mesh-slot-role">{label}</span>
        <div className="mesh-line-actions">
          {material && !material.builtin && !material.subName && !disabled && (
            <Button
              size="sm"
              variant="ghost"
              aria-expanded={inline}
              onClick={() => setInline((v) => !v)}
            >
              {inline ? "收起" : "调参"}
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            disabled={disabled || !current}
            onClick={() => change(null)}
          >
            恢复继承
          </Button>
        </div>
      </div>

      <AssetRefInput
        label={`${label} ${slot}`}
        assetKind="Material"
        nullable
        disabled={disabled}
        value={current?.material ?? null}
        emptyLabel={lod === undefined ? "继承模型默认" : "继承共享槽"}
        onChange={change}
      />

      {inline && material && !disabled && (
        <div className="mat-inline-embed" data-inline-material={effectiveUid}>
          <Banner tone="warn">
            <div style={{ display: "flex", flexDirection: "column", gap: 6, width: "100%" }}>
              <span>
                正在直接编辑共享材质 <strong>{material.packagePath.split("/").at(-1)}</strong>，修改将影响场景中所有使用该材质的实体。
              </span>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                <Button
                  size="sm"
                  variant="primary"
                  disabled={creatingChild}
                  onClick={handleDeriveChild}
                >
                  {creatingChild ? "派生中…" : "为当前实体创建子材质实例"}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => openAsset(material.uid)}>
                  独立标签编辑
                </Button>
              </div>
            </div>
          </Banner>
          <MaterialInspector2 key={material.uid} uid={material.uid} embedded />
        </div>
      )}
    </div>
  );
}

export function MeshRendererInspector({
  maps,
  view,
  disabled,
}: {
  maps: MapClient;
  view: MeshProjection;
  disabled: boolean;
}) {
  const [filter, setFilter] = useState("all");
  const play = useEditorStore((s) => s.playStatus !== "editing");
  const assets = useEditorStore((s) => s.snapshot.assets);
  const paths = useMemo(() => new Map(assets.map((a) => [a.uid, a.packagePath])), [assets]);

  function refChip(uid: string | null, empty = "引擎回退") {
    if (!uid) return <span className="mesh-empty">{empty}</span>;
    const path = paths.get(uid);
    const shortName = path ? path.split("/").at(-1) || path : `${uid.slice(0, 8)}…`;
    return (
      <span className="mesh-ref" title={path ? `${path}\n${uid}` : uid}>
        <span className="mesh-path">{shortName}</span>
        {path && <span className="ins-kv-muted">{path}</span>}
      </span>
    );
  }

  const { model, tiers } = view;
  const percent = (value: number) => Number((value * 100).toFixed(2)) + "%";
  const unit = model.lod.metric.toLowerCase().includes("screen") ? "" : " m";

  return (
    <section className="mesh-inspector">
      <ComponentCard
        dataComponentKey="falx.mesh_renderer"
        title="MeshRenderer"
        subtitle="逻辑 Mesh 与材质槽"
        icon="cube"
        accentColor="var(--kind-mesh)"
        badge={`${model.slots.length} 槽`}
      >
        <PropertyRow label="逻辑 Mesh" rowClass="stack-xs">
          <div data-mesh={model.uid}>{refChip(model.uid)}</div>
        </PropertyRow>
        <PropertyRow label="LOD 策略">
          <span className="ins-kv-mono">
            {model.lod.metric} · 范围 {model.lod.lod_range ?? "不限"} · 入口 {lodLabel(model.lod.entry_lod)}
          </span>
        </PropertyRow>
        <PropertyRow label="生效范围">
          <span className="ins-kv-mono">
            {view.range == null ? "不限" : `${view.range} m`} · 倍率 ×{view.multiplier ?? 1}
          </span>
        </PropertyRow>
        <PropertyRow label="滞回 / 预取">
          <span className="ins-kv-mono">
            {percent(model.lod.hysteresis_ratio)} / {percent(model.lod.preload_margin_ratio)}
          </span>
        </PropertyRow>

        <MeshDefinitionEditor key={model.uid} uid={model.uid} disabled={disabled} />

        <div className="mat-slots-list">
          {model.slots.map((s) => (
            <div key={s.id} className="mat-slot-item">
              <div className="mat-slot-head">
                <span className="mat-slot-title">{s.display_name || "材质槽"}</span>
                <Badge>{s.id}</Badge>
              </div>
              <PropertyRow label="模型默认" compactLabel>
                {refChip(s.default_material)}
              </PropertyRow>
              <Override maps={maps} slot={s.id} view={view} disabled={disabled} />
            </div>
          ))}
        </div>
      </ComponentCard>

      <ComponentCard
        title="已提交绑定"
        icon="link"
        accentColor="var(--info-text)"
        badge={bindingState(view)}
        defaultCollapsed
        persistKey="falx.mesh_renderer.binding"
      >
        <div data-binding={view.bound_geometry ?? ""}>
          <PropertyRow label="LOD 状态">
            <div className="mesh-flags">
              <Badge tone="ok">当前 {lodLabel(view.active_lod)}</Badge>
              <Badge tone="accent">目标 {lodLabel(view.target_lod)}</Badge>
              <Badge>预取 {lodLabel(view.prefetch_lod)}</Badge>
            </div>
          </PropertyRow>
          <PropertyRow label="已绑定几何">
            {refChip(view.bound_geometry, "暂无几何")}
          </PropertyRow>
          {view.bound_materials?.map((m, i) => (
            <PropertyRow key={i} label={`段 ${i} 材质`}>
              {refChip(m)}
            </PropertyRow>
          ))}
        </div>
      </ComponentCard>

      <ComponentCard
        title="逐档 LOD 解析"
        icon="layers"
        accentColor="var(--kind-mesh)"
        badge={`${tiers.length} 档`}
        defaultCollapsed
        persistKey="falx.mesh_renderer.tiers"
        headerActions={
          <select
            aria-label="查看 LOD"
            value={filter}
            style={{ height: 20, fontSize: 10.5 }}
            onChange={(e) => setFilter(e.target.value)}
          >
            <option value="all">全部档位</option>
            {tiers.map((t) => (
              <option key={t.lod} value={t.lod}>
                LOD{t.lod}
              </option>
            ))}
          </select>
        }
      >
        {tiers
          .filter((t) => filter === "all" || String(t.lod) === filter)
          .map((t) => (
            <div key={t.lod} className="struct-subbox" data-tier={t.lod}>
              <div className="subbox-head">
                <span className="subbox-title">
                  LOD{t.lod} · 阈值 {t.threshold == null ? "—" : t.threshold + unit}
                </span>
                <div className="mesh-flags">
                  {t.lod === view.active_lod && <Badge tone="ok">当前</Badge>}
                  {t.lod === view.target_lod && <Badge tone="accent">目标</Badge>}
                  {t.lod === view.prefetch_lod && <Badge>预取</Badge>}
                </div>
                <Button size="sm" disabled={play} onClick={() => openAsset(t.geometry)}>
                  预览几何
                </Button>
              </div>
              <div className="subbox-body">
                <PropertyRow label="几何">{refChip(t.geometry)}</PropertyRow>
                <PropertyRow label="模型阈值">
                  <span className="ins-kv-mono">
                    {model.lod.thresholds[t.lod] == null || model.lod.thresholds[t.lod] > 1e30
                      ? "—"
                      : model.lod.thresholds[t.lod] + unit}
                  </span>
                </PropertyRow>
                {usedSlots(t).map(({ slot, draws }) => {
                  const source = model.levels[t.lod]?.exceptions?.find((s) => s.id === slot);
                  return (
                    <div className="mat-slot-item" key={slot}>
                      <div className="mat-slot-head">
                        <span className="mat-slot-title">槽 {slot}</span>
                      </div>
                      {source && (
                        <PropertyRow label="单档默认" compactLabel>
                          {refChip(source.default_material)}
                        </PropertyRow>
                      )}
                      {draws.map((i) => {
                        const range = t.ranges[i];
                        return (
                          <div key={i} data-source={range.source} data-material={range.material ?? ""}>
                            <div className="mesh-line">
                              <span className="ins-kv-muted">
                                段 {i} · {sources[range.source] ?? range.source}
                              </span>
                              {range.material && (
                                <Button
                                  size="sm"
                                  variant="ghost"
                                  disabled={disabled}
                                  onClick={() => openAsset(range.material!)}
                                >
                                  编辑材质资产
                                </Button>
                              )}
                            </div>
                            {refChip(range.material)}
                          </div>
                        );
                      })}
                      <Override maps={maps} slot={slot} lod={t.lod} view={view} disabled={disabled} />
                    </div>
                  );
                })}
              </div>
            </div>
          ))}
      </ComponentCard>
    </section>
  );
}
