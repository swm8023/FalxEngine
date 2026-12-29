import React, { useEffect, useState } from "react";
import { Icon } from "@/components/Icon";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { SliderInput } from "@/components/properties/SliderInput";
import { VectorInput } from "@/components/properties/VectorInput";
import { SegmentedControl, ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { customizationRegistry } from "@/core/propertyRegistry";
import { useEditorStore } from "@/core/editorStore";
import { useStreamingStore } from "@/core/streamingStore";
import { useConsoleStore } from "@/core/consoleStore";
import { MaterialInspector2 } from "@/panels/MaterialInspector2";
import type { CameraData, EnvironmentData, LightData, MeshRendererData } from "@/core/types";
import { assignSlot, materialRows } from "./meshSlots";
import { MeshRendererInspector } from "./MeshRendererInspector";

const RAD_TO_DEG = 180 / Math.PI;
const DEG_TO_RAD = Math.PI / 180;

const LIGHT_KIND_CHOICES = [
  { value: "directional", label: "方向光" },
  { value: "point", label: "点光源" },
  { value: "spot", label: "聚光灯" },
  { value: "rect", label: "矩形光" },
];

const LIGHT_KIND_LABELS: Record<string, string> = {
  directional: "方向光",
  point: "点光源",
  spot: "聚光灯",
  rect: "矩形光",
};

const PLANE_AXES: Array<{ value: string; label: string; normal: [number, number, number] }> = [
  { value: "0", label: "+Y", normal: [0, 1, 0] },
  { value: "1", label: "−Y", normal: [0, -1, 0] },
  { value: "2", label: "+Z", normal: [0, 0, 1] },
  { value: "3", label: "−Z", normal: [0, 0, -1] },
  { value: "4", label: "+X", normal: [1, 0, 0] },
  { value: "5", label: "−X", normal: [-1, 0, 0] },
];

const MaterialSlotsDrawer: React.FC<{
  entityId: number;
  component: MeshRendererData;
  disabled?: boolean;
  showDescriptions?: boolean;
}> = ({ entityId, component, disabled, showDescriptions }) => {
  const { bridge, snapshot, syncFromBridge, openAssetTab } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [expandedSlots, setExpandedSlots] = useState<Record<string, boolean>>({});
  const [scope, setScope] = useState<number | undefined>();
  const components = snapshot.scene?.entities.find(e => e.id === entityId)?.components;
  const mode = String(components?.["falx.load_mode"]?.mode ?? "auto");
  const model = snapshot.scene?.models?.[component.mesh];
  const tierCount = model?.levels.length ?? 0;
  const tracksLod = !bridge?.maps && (tierCount > 1 || !!components?.["falx.lod"]);
  const refreshStreaming = useStreamingStore((s) => s.refresh);
  const status = useStreamingStore((s) => s.snapshot?.mesh_lods?.[entityId]);
  useEffect(() => {
    if (!tracksLod) return;
    refreshStreaming();
    const timer = window.setInterval(refreshStreaming, 650);
    return () => window.clearInterval(timer);
  }, [tracksLod, refreshStreaming, entityId]);
  const maps = bridge?.maps;
  if (maps?.selected?.mesh_renderer) {
    return <MeshRendererInspector maps={maps} view={maps.selected.mesh_renderer} disabled={!!disabled}/>;
  }
  if (!model) return <span className="prop-diagnostic">缺少模型定义 · {component.mesh}</span>;
  const lod = scope != null && scope < tierCount ? scope : undefined;
  const meshUid = model.levels[lod ?? 0].geometry;
  const meshAsset = snapshot.assets.find(a => a.uid === meshUid);
  const rows = materialRows(model, component, lod);
  const setSlot = (slot: string, material: string | null) => {
    if (!bridge || disabled) return;
    try {
      const next = assignSlot(component, slot, lod, material);
      bridge.editComponentField(entityId, "falx.mesh_renderer", ["material_overrides"], next.material_overrides ?? []);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  return (
    <div className="mat-slots-list">
      <span className="mat-slot-title">
        软引用 · {mode === "always_resident" ? "常驻" : mode === "on_demand" ? "手动请求" : "自动"}
      </span>
      {tracksLod && status && (
        <span className="mat-slot-title">
          目标 {status[0] == null ? "无" : `LOD${status[0]}`} · 当前 {status[1] == null ? "未显示" : `LOD${status[1]}`}
        </span>
      )}
      <select
        aria-label="材质覆盖范围"
        value={lod ?? "shared"}
        onChange={(e) => setScope(e.target.value === "shared" ? undefined : Number(e.target.value))}
      >
        <option value="shared">跨 LOD 共享</option>
        {Array.from({ length: tierCount }, (_, i) => <option key={i} value={i}>仅 LOD{i}</option>)}
      </select>
      {lod != null && (
        <AssetRefInput
          label={`LOD${lod} 几何`}
          value={meshUid}
          assetKind="Mesh"
          disabled
          onChange={() => {}}
        />
      )}
      {rows.map(({ slot: slotInfo, source, material: effectiveUid, overridden: isOverridden }, idx) => {
        const slot = slotInfo.id;
        const effectiveAsset = effectiveUid
          ? snapshot.assets.find((a) => a.uid === effectiveUid) ?? null
          : null;
        const canInlineEdit =
          Boolean(effectiveAsset) && !effectiveAsset!.subName && !effectiveAsset!.builtin;
        const isExpanded = Boolean(expandedSlots[slot]) && canInlineEdit;
        const title = slotInfo.display_name ? `${slotInfo.display_name} · ${slot}` : slot;
        return (
          <div key={slot} className={`mat-slot-item${isOverridden ? " overridden" : ""}`}>
            <div className="mat-slot-head">
              <span className="mat-slot-title" title={slot}>
                {title}
              </span>
              <span className={`mat-slot-pill ${isOverridden ? "override" : "default"}`}>
                {source}
              </span>
              {isOverridden && !disabled && (
                <button
                  type="button"
                  className="prop-reset-btn"
                  title="清除覆盖，恢复继承"
                  aria-label={`恢复槽位 ${idx} 默认材质`}
                  onClick={() => setSlot(slot, null)}
                >
                  ↺
                </button>
              )}
              {canInlineEdit && (
                <button
                  type="button"
                  className={`btn ghost xs${isExpanded ? " active" : ""}`}
                  style={{ height: 19, padding: "0 5px", fontSize: 10 }}
                  aria-expanded={isExpanded}
                  title={isExpanded ? "收起就地材质编辑" : "在当前场景下就地展开材质 2.0 编辑"}
                  onClick={() =>
                    setExpandedSlots((prev) => ({ ...prev, [slot]: !prev[slot] }))
                  }
                >
                  <Icon name={isExpanded ? "chevronDown" : "chevronRight"} size="sm" />
                  {isExpanded ? "收起" : "调参"}
                </button>
              )}
            </div>

            <AssetRefInput
              id={idx === 0 ? "ins-mat0" : `ins-mat${idx}`}
              label={title}
              value={effectiveUid}
              assetKind="Material"
              nullable={isOverridden}
              disabled={disabled}
              emptyLabel="使用模型默认材质"
              ownerSourceFile={meshAsset?.sourceFile}
              onChange={(nextUid) => setSlot(slot, nextUid)}
            />

            {effectiveAsset?.subName && !disabled && meshAsset && !meshAsset.builtin && (
              <div className="prop-diagnostic info">
                <span>当前为模型内嵌只读材质，提取后可自由编辑参数</span>
                <button
                  type="button"
                  className="btn xs"
                  onClick={() => {
                    if (!bridge) return;
                    void bridge
                      .extractModelSub(meshUid, effectiveAsset.subName!, "assets/extracted")
                      .then((newUid) => {
                        if (newUid) setSlot(slot, newUid);
                        pushLog(`已提取内嵌材质 ${effectiveAsset.subName} 并绑定到槽位 ${idx}`, "info");
                        syncFromBridge();
                      })
                      .catch((err) => pushLog((err as Error).message, "error"));
                  }}
                >
                  提取并编辑
                </button>
              </div>
            )}

            {isExpanded && effectiveAsset && (
              <div className="mat-inline-embed" data-inline-material={effectiveAsset.uid}>
                <div className="mat-inline-banner">
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    正在编辑共享材质：{effectiveAsset.packagePath.split("/").at(-1)}
                  </span>
                  <button
                    type="button"
                    className="btn ghost xs"
                    style={{ height: 19, padding: "0 5px", fontSize: 10 }}
                    onClick={() => openAssetTab(effectiveAsset)}
                  >
                    <Icon name="externalLink" size="sm" />
                    独立预览
                  </button>
                </div>
                <MaterialInspector2
                  key={effectiveAsset.uid}
                  uid={effectiveAsset.uid}
                  embedded
                  showDescriptions={showDescriptions}
                />
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
};

const PlanarReflectionDrawer: React.FC<{
  entityId: number;
  plane: [number, number, number, number] | null | undefined;
  disabled?: boolean;
}> = ({ entityId, plane, disabled }) => {
  const { bridge, syncFromBridge } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);

  const commit = (next: [number, number, number, number] | null) => {
    if (!bridge) return;
    try {
      bridge.setReflectionPlane(entityId, next);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const axisIdx = PLANE_AXES.findIndex(
    (a) => plane && a.normal.every((v, i) => Math.abs(v - plane[i]) < 1e-6)
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
      <PropertyRow
        label="启用平面反射"
        description="在此网格的指定局部平面上绘制实时镜面倒影，表面越粗糙倒影越模糊。"
      >
        <ToggleSwitch
          id="ins-planar"
          label="启用平面反射"
          checked={Boolean(plane)}
          disabled={disabled}
          onChange={(on) => commit(on ? [0, 1, 0, 0] : null)}
        />
      </PropertyRow>
      {plane && (
        <>
          <PropertyRow label="局部法线">
            <SegmentedControl
              id="ins-planar-axis"
              label="局部法线"
              value={axisIdx >= 0 ? String(axisIdx) : "-1"}
              choices={PLANE_AXES.map((a) => ({ value: a.value, label: a.label }))}
              disabled={disabled}
              onChange={(val) => {
                const chosen = PLANE_AXES[Number(val)];
                if (chosen) commit([...chosen.normal, plane[3]]);
              }}
            />
          </PropertyRow>
          <PropertyRow label="平面距离" unit="m" description="沿局部法线方向、从网格原点量起的有符号距离。">
            <DragNumberInput
              id="ins-planar-distance"
              label="平面距离"
              value={-plane[3]}
              step={0.005}
              speed={0.01}
              unit="m"
              disabled={disabled}
              onCommit={(d) => commit([plane[0], plane[1], plane[2], -d])}
            />
          </PropertyRow>
        </>
      )}
    </div>
  );
};

const ProbeDrawer: React.FC<{
  entityId: number;
  env: EnvironmentData;
  disabled?: boolean;
}> = ({ entityId, env, disabled }) => {
  const { bridge, syncFromBridge } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const box = env.probe;

  const commit = (next: EnvironmentData) => {
    if (!bridge) return;
    try {
      bridge.setEntityEnvironment(entityId, next);
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
      <PropertyRow
        label="局部反射探针"
        description="使用房间的世界坐标包围盒校正 HDR 反射视差，室外背景改用环境色。"
      >
        <ToggleSwitch
          id="ins-probe"
          label="局部反射探针"
          checked={Boolean(box)}
          disabled={disabled}
          onChange={(on) =>
            commit({
              ...env,
              probe: on
                ? { position: [0, 1.5, 0], min: [-5, 0, -5], max: [5, 3, 5] }
                : undefined,
            })
          }
        />
      </PropertyRow>
      {box &&
        (
          [
            ["position", "采集位置"],
            ["min", "最小边界"],
            ["max", "最大边界"],
          ] as const
        ).map(([key, title]) => (
          <PropertyRow key={key} label={title} unit="m">
            <VectorInput
              idPrefix={`ins-probe-${key}`}
              label={title}
              value={box[key]}
              step={0.02}
              speed={0.05}
              disabled={disabled}
              onCommit={(vec) => {
                const next = { ...box, [key]: [vec[0], vec[1], vec[2]] as [number, number, number] };
                const valid = [0, 1, 2].every(
                  (i) => next.min[i] < next.position[i] && next.position[i] < next.max[i]
                );
                if (valid) commit({ ...env, probe: next });
                else pushLog("反射探针需满足 最小边界 < 采集位置 < 最大边界", "warn");
              }}
            />
          </PropertyRow>
        ))}
    </div>
  );
};

function commitCameraPatch(entityId: number, patch: Partial<CameraData>): void {
  const st = useEditorStore.getState();
  const current = (st.bridge?.maps?.selectedEntity ?? st.snapshot.scene?.entities.find((e) => e.id === entityId))?.camera;
  if (!current || !st.bridge?.setEntityCamera) return;
  const next = { ...current, ...patch };
  try {
    if (next.near >= next.far) throw new Error("近裁剪面必须小于远裁剪面");
    const [dx, dy, dz] = next.look_at.map((n, i) => n - next.eye[i]);
    if (dx * dx + dy * dy + dz * dz <= 1e-5) throw new Error("相机位置与目标点距离过近");
    st.bridge.setEntityCamera(entityId, next);
    st.syncFromBridge();
  } catch (err) {
    useConsoleStore.getState().push((err as Error).message, "error");
  }
}

function commitLightPatch(entityId: number, patch: Partial<LightData>): void {
  const st = useEditorStore.getState();
  const current = (st.bridge?.maps?.selectedEntity ?? st.snapshot.scene?.entities.find((e) => e.id === entityId))?.light;
  if (!current || !st.bridge) return;
  try {
    st.bridge.setEntityLight(entityId, { ...current, ...patch });
    st.syncFromBridge();
  } catch (err) {
    useConsoleStore.getState().push((err as Error).message, "error");
  }
}

let builtinsRegistered = false;

export function registerBuiltinCustomizations(): void {
  if (builtinsRegistered) return;
  builtinsRegistered = true;

  customizationRegistry.registerCustomization("component", "falx.lod", {
    fullWidthFields: ["levels"],
    fieldDrawers: {
      levels: ({ value, allValues, onCommit, disabled }) => {
        const levels = Array.isArray(value) ? value as Array<{ threshold: number }> : [];
        const screen = allValues.metric === "screen_size";
        const range = Number(allValues.lod_range ?? 128);
        const model = useEditorStore.getState().bridge?.maps?.selected?.mesh_renderer?.model;
        const add = () => {
          if (model) {
            const thresholds = model.lod.thresholds;
            onCommit(model.levels.map((_, i) => ({
              threshold: thresholds[i] ?? (screen ? 0 : range),
            })));
            return;
          }
          if (!levels.length) {
            onCommit(screen ? [{ threshold: 0.5 }, { threshold: 0 }] :
              [{ threshold: range / 2 }, { threshold: range }]);
            return;
          }
          const last = levels[levels.length - 1];
          const before = levels[levels.length - 2]?.threshold ?? (screen ? 1 : 0);
          // Split the last interval, preserving all earlier tier indices.
          onCommit([...levels.slice(0, -1), { ...last, threshold: (before + last.threshold) / 2 },
            { threshold: last.threshold }]);
        };
        return (
          <div className="mat-slots-list">
            {levels.map((level, i) => (
              <PropertyRow key={i} label={`LOD${i}`}>
                <DragNumberInput
                  value={level.threshold} min={0} unit={screen ? undefined : "m"}
                  speed={screen ? 0.005 : 0.1} disabled={disabled}
                  onCommit={(threshold) => onCommit(levels.map((l, j) => j === i ? { ...l, threshold } : l))}
                />
              </PropertyRow>
            ))}
            <div className="mat-slot-head">
              <button type="button" className="btn xs" disabled={disabled || (model ? !!levels.length : levels.length >= 256)} onClick={add}>
                {model ? "覆盖模型阈值" : "添加档位"}
              </button>
              <button type="button" className="btn xs"
                disabled={disabled || (model ? !levels.length : levels.length <= Number(allValues.entry_lod ?? 0) + 1)}
                onClick={() => onCommit(model || levels.length <= 2 ? [] : levels.slice(0, -1))}>
                {model ? "继承模型阈值" : "移除末档"}
              </button>
            </div>
          </div>
        );
      },
    },
  });

  // 1. MeshRenderer: multi-material slots + inline Material 2.0 + lightmap badge + planar reflection
  customizationRegistry.registerCustomization("component", "falx.mesh_renderer", {
    headerBadge: (ctx) => (ctx.data.lightmap ? "PBR + GI" : "PBR"),
    fullWidthFields: ["material_overrides", "reflection_plane"],
    fieldDrawers: {
      material_overrides: ({ customizationCtx, disabled, showDescriptions }) => {
        const entityId = customizationCtx.entityId ?? 0;
        const component = customizationCtx.data as unknown as MeshRendererData;
        return (
          <MaterialSlotsDrawer
            key={`${entityId}-${component.mesh}`}
            entityId={entityId}
            component={component}
            disabled={disabled}
            showDescriptions={showDescriptions}
          />
        );
      },
      lightmap: ({ value, disabled, onCommit }) => {
        const lm = value as MeshRendererData["lightmap"] | null;
        if (!lm?.texture) {
          return (
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>未烘焙（使用实时环境光）</span>
          );
        }
        return (
          <span
            title={`${lm.texture} · UV1 · 双态灯图的左半页为开灯，右半页为关灯。两页共用 UV、亮度比例和 AO。`}
            style={{
              display: "inline-flex",
              alignItems: "center",
              flexWrap: "wrap",
              gap: 6,
              fontFamily: "var(--font-mono)",
              fontSize: 11,
              color: "var(--ok)",
            }}
          >
            <span>{lm.texture.slice(0, 10)}…</span>
            <span className="prop-meta-badge">UV1 · 双态</span>
            <ToggleSwitch
              id="ins-lightmap-dual-state"
              label="双态静态光照图"
              checked={lm.dual_state === true}
              disabled={disabled}
              onChange={(on) => onCommit({ ...lm, dual_state: on || undefined })}
            />
          </span>
        );
      },
      reflection_plane: ({ value, customizationCtx, disabled }) => (
        <PlanarReflectionDrawer
          entityId={customizationCtx.entityId ?? 0}
          plane={value as [number, number, number, number] | null | undefined}
          disabled={disabled}
        />
      ),
    },
  });

  customizationRegistry.registerCustomization("component", "falx.baked_light_occluder", {
    fullWidthFields: ["half_extents", "feather_min", "feather_max"],
  });

  // 2. Light: kind switch reset + directional angular diameter + coupled spot inner/outer cones
  customizationRegistry.registerCustomization("component", "falx.light", {
    headerBadge: (ctx) => LIGHT_KIND_LABELS[String(ctx.data.kind ?? "point")] ?? "Light",
    fieldDrawers: {
      kind: ({ value, customizationCtx, disabled }) => (
        <SegmentedControl
          id="ins-light-kind"
          label="光源类型"
          value={String(value ?? "point")}
          choices={LIGHT_KIND_CHOICES}
          disabled={disabled}
          onChange={(nextKind) => {
            const kind = String(nextKind) as LightData["kind"];
            commitLightPatch(customizationCtx.entityId ?? 0, {
              kind,
              source_radius: 0,
              cast_shadow: kind === "directional",
            });
          }}
        />
      ),
      source_radius: ({ value, allValues, disabled, onPreview, onCommit, onCancel }) => {
        const kind = String(allValues.kind ?? "point");
        const raw = Number(value ?? 0);
        if (kind === "directional") {
          const degVal = Number(((Math.atan(raw) * 360) / Math.PI).toFixed(3));
          return (
            <SliderInput
              id="ins-radius"
              label="光源角直径"
              value={degVal}
              min={0}
              max={15}
              step={0.05}
              unit="°"
              disabled={disabled}
              onPreview={onPreview ? (d) => onPreview(Math.tan((d * Math.PI) / 360)) : undefined}
              onCommit={(d) => onCommit(Math.tan((d * Math.PI) / 360))}
              onCancel={onCancel}
            />
          );
        }
        return (
          <DragNumberInput
            id="ins-radius"
            label={kind === "rect" ? "边缘柔化" : "光源半径"}
            value={raw}
            min={0}
            max={1000}
            step={0.01}
            speed={0.01}
            unit="m"
            disabled={disabled}
            onPreview={onPreview}
            onCommit={onCommit}
            onCancel={onCancel}
          />
        );
      },
      inner_cone: ({ value, allValues, customizationCtx, disabled }) => {
        const degVal = Number((Number(value ?? 0.4) * RAD_TO_DEG).toFixed(2));
        const outer = Number(allValues.outer_cone ?? 0.6);
        return (
          <SliderInput
            id="ins-inner_cone"
            label="内锥半角"
            value={degVal}
            min={0}
            max={90}
            step={0.5}
            unit="°"
            disabled={disabled}
            onCommit={(deg) => {
              const angle = deg * DEG_TO_RAD;
              commitLightPatch(customizationCtx.entityId ?? 0, {
                inner_cone: angle,
                outer_cone: Math.max(angle, outer),
              });
            }}
          />
        );
      },
      outer_cone: ({ value, allValues, customizationCtx, disabled }) => {
        const degVal = Number((Number(value ?? 0.6) * RAD_TO_DEG).toFixed(2));
        const inner = Number(allValues.inner_cone ?? 0.4);
        return (
          <SliderInput
            id="ins-outer_cone"
            label="外锥半角"
            value={degVal}
            min={0}
            max={90}
            step={0.5}
            unit="°"
            disabled={disabled}
            onCommit={(deg) => {
              const angle = deg * DEG_TO_RAD;
              commitLightPatch(customizationCtx.entityId ?? 0, {
                inner_cone: Math.min(angle, inner),
                outer_cone: angle,
              });
            }}
          />
        );
      },
    },
  });

  // 3. Camera: world-space eye sync + near/far & eye/look_at validation
  customizationRegistry.registerCustomization("component", "falx.camera", {
    headerBadge: (ctx) => (ctx.data.is_main ? "主相机" : "辅助相机"),
    fieldDrawers: {
      eye: ({ value, customizationCtx, disabled }) => (
        <VectorInput
          idPrefix="ins-camera-eye"
          label="眼位"
          value={Array.isArray(value) ? value.map(Number) : [0, 0, 0]}
          step={0.05}
          speed={0.1}
          disabled={disabled}
          onCommit={(vec) =>
            commitCameraPatch(customizationCtx.entityId ?? 0, {
              eye: [vec[0], vec[1], vec[2]],
            })
          }
        />
      ),
      look_at: ({ value, customizationCtx, disabled }) => (
        <VectorInput
          idPrefix="ins-camera-look_at"
          label="目标点"
          value={Array.isArray(value) ? value.map(Number) : [0, 0, -1]}
          step={0.05}
          speed={0.1}
          disabled={disabled}
          onCommit={(vec) =>
            commitCameraPatch(customizationCtx.entityId ?? 0, {
              look_at: [vec[0], vec[1], vec[2]],
            })
          }
        />
      ),
      fov_y: ({ value, customizationCtx, disabled }) => (
        <SliderInput
          id="ins-camera-fov_y"
          label="垂直视野"
          value={Number((Number(value ?? 0.7854) * RAD_TO_DEG).toFixed(1))}
          min={5}
          max={160}
          step={0.5}
          unit="°"
          disabled={disabled}
          onCommit={(deg) =>
            commitCameraPatch(customizationCtx.entityId ?? 0, { fov_y: deg * DEG_TO_RAD })
          }
        />
      ),
      near: ({ value, allValues, customizationCtx, disabled }) => (
        <DragNumberInput
          id="ins-camera-near"
          label="近裁剪面"
          value={Number(value ?? 0.1)}
          min={0.001}
          max={Math.max(0.01, Number(allValues.far ?? 200) - 0.001)}
          step={0.01}
          speed={0.01}
          unit="m"
          disabled={disabled}
          onCommit={(near) => commitCameraPatch(customizationCtx.entityId ?? 0, { near })}
        />
      ),
      far: ({ value, allValues, customizationCtx, disabled }) => (
        <DragNumberInput
          id="ins-camera-far"
          label="远裁剪面"
          value={Number(value ?? 200)}
          min={Number(allValues.near ?? 0.1) + 0.01}
          step={0.1}
          speed={0.5}
          unit="m"
          disabled={disabled}
          onCommit={(far) => commitCameraPatch(customizationCtx.entityId ?? 0, { far })}
        />
      ),
      exposure: ({ value, customizationCtx, disabled }) => (
        <DragNumberInput
          id="ins-camera-exposure"
          label="曝光"
          value={Number(value ?? 1)}
          min={0.001}
          step={0.05}
          speed={0.05}
          disabled={disabled}
          onCommit={(exposure) => commitCameraPatch(customizationCtx.entityId ?? 0, { exposure })}
        />
      ),
    },
  });

  // 4. Environment: optional reflection probe box invariant
  customizationRegistry.registerCustomization("component", "falx.environment", {
    headerBadge: (ctx) => (ctx.data.ibl ? "HDRI + IBL" : "环境光"),
    fullWidthFields: ["probe"],
    fieldDrawers: {
      probe: ({ customizationCtx, disabled }) => (
        <ProbeDrawer
          entityId={customizationCtx.entityId ?? 0}
          env={customizationCtx.data as unknown as EnvironmentData}
          disabled={disabled}
        />
      ),
    },
  });

  // 5. UiDocument: header quick preview action
  customizationRegistry.registerCustomization("component", "falx.ui_document", {
    headerActions: (ctx) => {
      const uid = String(ctx.data.asset ?? "");
      const { snapshot, openAssetTab } = useEditorStore.getState();
      const uiAsset = snapshot.assets.find((a) => a.uid === uid);
      if (!uiAsset) return null;
      return (
        <button
          type="button"
          className="btn ghost xs"
          style={{ height: 20, padding: "0 6px", fontSize: 10.5 }}
          onClick={() => openAssetTab(uiAsset)}
        >
          只读预览
        </button>
      );
    },
  });
}
