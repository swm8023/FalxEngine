import React, { useEffect, useState } from "react";
import { Banner, Button, EmptyState } from "@/components/ui";
import { Icon } from "@/components/Icon";
import { AssetRefInput } from "@/components/properties/AssetRefInput";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { VectorInput } from "@/components/properties/VectorInput";
import { confirmRemoval } from "@/core/entityReferences";
import { MapInspector } from "./inspector/MapInspector";
import { MeshDefinitionEditor } from "./inspector/MeshDefinitionEditor";
import { ComponentInspector } from "./ComponentInspector";
import { useMotion } from "@/core/motion";
import { MotionInspector } from "./MotionPreview";
import { MaterialInspector2 } from "./MaterialInspector2";
import { ShaderInspector } from "./ShaderInspector";
import { useEditorStore } from "@/core/editorStore";
import { useViewportTools } from "@/core/viewportTools";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { confirmDialog, promptDialog } from "@/core/dialogStore";
import { toast } from "@/core/toastStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import { asCustom, readCompression, texturePlatforms, textureSettings, textureTypes } from "@/core/textureSettings";
import { KIND_STYLE, type ModelInspection, type SceneEntity, type TextureMetaData, type TextureMetaPlatform, type TexturePlatform, type TextureType } from "@/core/types";
import { useTextureEditorStore } from "./TextureEditorView";

const TEXTURE_FORMATS = [
  "bc7_rgba_unorm_srgb",
  "bc7_rgba_unorm",
  "bc3_rgba_unorm_srgb",
  "bc3_rgba_unorm",
  "bc1_rgba_unorm_srgb",
  "bc1_rgba_unorm",
  "bc5_rg_unorm",
  "bc4_r_unorm",
  "astc4x4_unorm_srgb",
  "astc4x4_unorm",
  "astc6x6_unorm_srgb",
  "astc6x6_unorm",
  "rgba8_unorm_srgb",
  "rgba8_unorm",
];

const deg = (r: number) => Number(((r * 180) / Math.PI).toFixed(2));
const rad = (d: number) => (d * Math.PI) / 180;

const ModelInspectorSection: React.FC<{ uid: string; showDescriptions?: boolean }> = ({
  uid,
  showDescriptions = false,
}) => {
  const { bridge, stateVersion, syncFromBridge } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [info, setInfo] = useState<ModelInspection | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!bridge) return;
    let active = true;
    setError("");
    void bridge
      .inspectModel(uid)
      .then((insp) => {
        if (active) setInfo(insp);
      })
      .catch((err) => {
        if (active) {
          setError((err as Error).message);
          pushLog((err as Error).message, "error");
        }
      });
    return () => {
      active = false;
    };
  }, [bridge, uid, stateVersion, pushLog]);

  if (error) return <div className="empty-state" role="alert">{error}</div>;
  if (!info || info.uid !== uid) return <div className="empty-state">正在读取模型信息…</div>;

  const skins = info.info?.skins ?? [];
  const clips = info.info?.animations ?? [];
  const assets = info.sub_assets.filter((a) => a.kind !== "AnimationClip");

  return (
    <>
      <div className="ins-hero">
        <div className="ins-hero-icon" style={{ color: "var(--kind-mesh)" }}>
          <Icon name="cube" />
        </div>
        <div className="ins-hero-main">
          <strong>{info.package_path.split("/").at(-1)}</strong>
          <span className="ins-hero-sub">
            顶点 {info.vertex_count} · 三角面 {info.triangle_count}
          </span>
        </div>
      </div>

      {(skins.length > 0 || clips.length > 0 || assets.filter((a) => a.kind === "Mesh").length > 1) && (
        <MotionInspector model={info} />
      )}

      <ComponentCard
        title="材质槽重定向 (.meta)"
        icon="circle"
        accentColor="var(--kind-material)"
        badge={`${info.material_slots.length} slots`}
        description="修改模型资产的默认材质绑定，写入 .meta 并影响所有未覆写该槽的场景实体。"
        showDescription={showDescriptions}
      >
        {!!info.info?.variants?.length && (
          <PropertyRow
            label="材质变体"
            description="变体作用于整个模型，单独指定的槽位优先。"
            showDescription={showDescriptions}
          >
            <select
              id="me-variant"
              style={{ width: "100%", height: 24 }}
              value={info.active_variant ?? -1}
              onChange={async (e) => {
                if (!bridge) return;
                try {
                  await bridge.setModelVariant(uid, Number(e.target.value));
                  syncFromBridge();
                } catch (err) {
                  pushLog((err as Error).message, "error");
                }
              }}
            >
              <option value={-1}>原始材质</option>
              {info.info.variants.map((name, i) => (
                <option key={i} value={i}>
                  {name}
                </option>
              ))}
            </select>
          </PropertyRow>
        )}
        {info.material_slots.filter((slot, i, slots) =>
          slots.findIndex((s) => s.slot_key === slot.slot_key) === i
        ).map((slot, idx) => (
          <PropertyRow
            key={slot.slot_key}
            label={`槽位 ${idx}`}
            fieldKey={slot.slot_key}
            description={`子网格 ${slot.submesh_name || slot.mesh_name} 的模型级默认材质槽位。`}
            showDescription={showDescriptions}
          >
            <AssetRefInput
              id={idx === 0 ? "me-slot-mat" : undefined}
              label={`槽位 ${idx} (${slot.submesh_name || slot.mesh_name})`}
              value={slot.current_material || null}
              assetKind="Material"
              nullable
              emptyLabel="恢复模型原绑定"
              ownerSourceFile={info.source_file}
              onChange={(nextUid) => {
                if (!bridge) return;
                void (async () => {
                  try {
                    await bridge.overrideModelSlot(uid, slot.slot_key, nextUid ?? "");
                    pushLog("已重定向模型材质槽并触发后端重压热更新", "info");
                    syncFromBridge();
                  } catch (err) {
                    pushLog((err as Error).message, "error");
                  }
                })();
              }}
            />
          </PropertyRow>
        ))}
      </ComponentCard>

      <ComponentCard
        title="网格、材质与贴图"
        icon="layers"
        accentColor="var(--kind-mesh)"
        badge={String(assets.length)}
      >
        {assets.length === 0 ? (
          <div style={{ color: "var(--text-muted)", fontSize: 11 }}>无内嵌子资产</div>
        ) : (
          assets.map((sub) => (
            <div
              key={sub.uid}
              style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, fontSize: 11 }}
            >
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {sub.sub_name} ({sub.kind})
              </span>
              {(sub.kind === "Material" || sub.kind === "Texture") && (
                <button
                  type="button"
                  className="btn xs"
                  onClick={() => {
                    if (!bridge) return;
                    void (async () => {
                      try {
                        await bridge.extractModelSub(uid, sub.sub_name, "assets/extracted");
                        pushLog(`已提取子资产 ${sub.sub_name} 到 assets/extracted/`, "info");
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    })();
                  }}
                >
                  提取
                </button>
              )}
            </div>
          ))
        )}
      </ComponentCard>
    </>
  );
};

const TextureMetaInspectorSection: React.FC<{ uid: string; showDescriptions?: boolean }> = ({
  uid,
  showDescriptions = false,
}) => {
  const { bridge, isReadOnly: projectReadOnly, syncFromBridge, snapshot } = useEditorStore();
  const embedded = !!snapshot.assets.find((a) => a.uid === uid)?.subName;
  const isReadOnly = projectReadOnly || embedded;
  const pushLog = useConsoleStore((s) => s.push);
  const { inspection, platform, error, bumpRevision } = useTextureEditorStore();
  const [draft, setDraft] = useState<TextureMetaData | null>(null);
  const project = React.useMemo(() => readCompression(bridge), [bridge, inspection]);
  if (error) return <div className="empty-state">贴图加载失败，请在预览区重试</div>;
  if (!inspection || inspection.uid !== uid) return <div className="empty-state">加载贴图设置…</div>;

  const meta = draft ?? inspection.meta;
  const custom = meta.texture_type === "custom";
  const { defaults, defaultSpace, space, defaultFormat, format, align, sizeRule } = textureSettings(meta, project);
  const effectiveSize = textureSettings(inspection.meta, project).sizeRule(platform);
  const dimensions = inspection.width + "×" + inspection.height;
  const update = (patch: Partial<TextureMetaData>) => setDraft({ ...meta, ...patch });
  const changeType = (type: TextureType) => {
    if (type === "custom") setDraft(asCustom(meta, project));
    else if (custom) setDraft({ texture_type: type, sampler: meta.sampler });
    else update({ texture_type: type });
  };
  const changePlatform = (p: TexturePlatform, patch: TextureMetaPlatform) => {
    const platforms = { ...meta.platforms };
    const rule = { ...platforms[p], ...patch };
    if (rule.format == null) delete rule.format;
    if (rule.max_size == null) delete rule.max_size;
    if (!rule.auto_size) delete rule.auto_size;
    if (Object.keys(rule).length) platforms[p] = rule;
    else delete platforms[p];
    update({ platforms: Object.keys(platforms).length ? platforms : undefined });
  };
  const validFormat = (f: string) => !(/^bc[45]_/.test(f) && (space === "srgb" || meta.detail_from_height));
  const incompatible = texturePlatforms.some((p) => !validFormat(format(p)));
  const invalidSize = [meta.max_size, ...texturePlatforms.map((p) => meta.platforms?.[p]?.max_size)].some(
    (size) => size != null && (!Number.isInteger(size) || size < 0 || size > 0xffffffff),
  );
  const sizeInput = (p?: TexturePlatform) => {
    const rule = p ? meta.platforms?.[p] : undefined;
    const actual = p === platform || (!p && meta.platforms?.[platform]?.max_size == null && !meta.platforms?.[platform]?.auto_size);
    const autoLabel = !draft && actual && effectiveSize.auto ? "Auto · " + dimensions : p ? "Auto ≤ " + sizeRule(p).limit : "Auto";
    const placeholder = p && !rule?.auto_size && meta.max_size != null
      ? "继承 " + (meta.max_size || "不限") : autoLabel;
    return (
      <div style={{ display: "flex", gap: 4, width: "100%" }}>
        <input
          id={p ? "tm-" + p + "-max" : "tm-max"}
          aria-label={(p?.toUpperCase() ?? "通用") + " 最大尺寸"}
          title="输入最长边像素数可固定上限，填 0 不限。清空恢复继承。"
          type="number"
          min={0}
          step={1}
          style={{ flex: 1, minWidth: 0, height: 24 }}
          disabled={isReadOnly}
          value={(p ? rule?.max_size : meta.max_size) ?? ""}
          placeholder={placeholder}
          onChange={(e) => {
            const max_size = e.target.value === "" ? undefined : Number(e.target.value);
            if (p) changePlatform(p, { max_size, auto_size: undefined });
            else update({ max_size });
          }}
        />
        {p && (meta.max_size != null || rule?.auto_size) && (
          <button type="button" className="btn xs" id={"tm-" + p + "-auto"} disabled={isReadOnly}
            onClick={() => changePlatform(p, { max_size: undefined, auto_size: rule?.auto_size ? undefined : true })}>
            {rule?.auto_size ? "继承" : "Auto"}
          </button>
        )}
      </div>
    );
  };
  const applyMeta = async () => {
    if (!bridge || isReadOnly) return;
    const nextMeta: TextureMetaData = { ...meta };
    if (meta.platforms) {
      nextMeta.platforms = { ...meta.platforms };
      for (const p of texturePlatforms) {
        const rule = meta.platforms[p];
        if (rule?.format) nextMeta.platforms[p] = { ...rule, format: format(p) };
      }
    }
    try {
      await bridge.updateTextureMeta(uid, platform, nextMeta);
      setDraft(null);
      pushLog(`已更新贴图 .meta 并触发 ${platform} 平台 Lazy Re-cook`, "info");
      bumpRevision();
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  return (
    <div id="tex-meta-form" style={{ display: "flex", flexDirection: "column", gap: 7 }}>
      <ComponentCard
        title="当前生效设置"
        icon="grid"
        accentColor="var(--kind-texture)"
        badge={inspection.is_override ? "显式覆写" : "平台默认"}
      >
        <PropertyRow label="查看平台">
          <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{platform.toUpperCase()}</span>
        </PropertyRow>
        <PropertyRow label="生效格式">
          <span id="tm-effective-format" style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ok)" }}>
            {inspection.effective_format || inspection.cooked_format}
          </span>
        </PropertyRow>
        <PropertyRow label="维度 / 层数">
          <span id="tm-dimension" style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
            {(inspection.dimension ?? "d2").toUpperCase()}
            {(inspection.layers ?? 1) > 1 ? ` · ${inspection.layers} 层` : ""}
          </span>
        </PropertyRow>
        <PropertyRow label="最大尺寸">
          <span id="tm-effective-max">{effectiveSize.auto ? "Auto · " + dimensions : effectiveSize.limit ? effectiveSize.limit + " px" : "不限"}</span>
        </PropertyRow>
        {effectiveSize.auto && (
          <PropertyRow label="自动选档">
            <span id="tm-auto-target">≤ {effectiveSize.limit} px · ≥ {effectiveSize.db} dB</span>
          </PropertyRow>
        )}
        <PropertyRow label="平台设置">
          <span id="tm-rule-source" style={{ fontSize: 11, color: inspection.is_override ? "#fbbf24" : "#93c5fd" }}>
            {inspection.is_override ? "显式覆写 (.meta)" : "平台默认（继承导入设置）"}
          </span>
        </PropertyRow>
      </ComponentCard>

      <ComponentCard
        title="贴图导入设置"
        icon="sliders"
        accentColor="var(--kind-texture)"
        badge={embedded ? "内嵌 · 只读" : ".meta"}
      >
        <PropertyRow
          label="贴图类型"
          fieldKey="texture_type"
          description="决定默认色彩空间、Mipmap 与各平台推荐块压缩格式。"
          showDescription={showDescriptions}
        >
          <select id="tm-type" style={{ width: "100%", height: 24 }} disabled={isReadOnly} value={meta.texture_type} onChange={(e) => changeType(e.target.value as TextureType)}>
            {Object.entries(textureTypes).map(([k, label]) => (
              <option key={k} value={k}>
                {label}
              </option>
            ))}
          </select>
        </PropertyRow>
        <PropertyRow
          label="色彩空间"
          fieldKey="color_space"
          description="反照率/颜色图通常为 sRGB，法线/金属粗糙度/遮罩须使用 Linear。"
          showDescription={showDescriptions}
        >
          <select
            id="tm-cs"
            style={{ width: "100%", height: 24 }}
            disabled={isReadOnly || meta.detail_from_height}
            value={meta.color_space ?? ""}
            onChange={(e) => update({ color_space: (e.target.value || undefined) as TextureMetaData["color_space"] })}
          >
            {!custom && <option value="">Default ({defaultSpace === "srgb" ? "sRGB" : "Linear"})</option>}
            <option value="srgb">sRGB</option>
            <option value="linear">Linear</option>
          </select>
        </PropertyRow>
        <PropertyRow
          label="生成 Mipmap"
          fieldKey="generate_mips"
          description="3D 贴图开启 Mipmap 可减少远处摩尔纹并提升缓存命中率。"
          showDescription={showDescriptions}
        >
          <select
            id="tm-mips"
            style={{ width: "100%", height: 24 }}
            disabled={isReadOnly}
            value={meta.generate_mips?.toString() ?? ""}
            onChange={(e) => update({ generate_mips: e.target.value ? e.target.value === "true" : undefined })}
          >
            {!custom && <option value="">Default ({defaults.generate_mips ? "开" : "关"})</option>}
            <option value="true">开</option>
            <option value="false">关</option>
          </select>
        </PropertyRow>
        <PropertyRow
          label="最大尺寸"
          fieldKey="max_size"
          unit="px"
          description="Auto 根据项目设置中的平台上限和 PSNR 选择尺寸。填入数字可手动覆盖，填 0 不限。"
          showDescription={showDescriptions}
        >
          {sizeInput()}
        </PropertyRow>
        <PropertyRow
          label="数组切片层数"
          fieldKey="array_layers"
          description="留空或 1 为普通 2D 贴图；填 ≥2 将纵向条带图片等分切为 Texture2DArray（需满足高度被层数整除）。"
          showDescription={showDescriptions}
        >
          <input
            id="tm-array-layers"
            type="number"
            min={1}
            max={2048}
            step={1}
            placeholder="1 (普通 2D)"
            disabled={isReadOnly || meta.detail_from_height}
            style={{ width: "100%", height: 24 }}
            value={meta.array_layers ?? ""}
            onChange={(e) => {
              const raw = e.target.value.trim();
              if (!raw) {
                update({ array_layers: undefined });
                return;
              }
              const n = Number.parseInt(raw, 10);
              if (Number.isFinite(n)) {
                update({ array_layers: n >= 2 ? Math.min(n, 2048) : undefined });
              }
            }}
          />
        </PropertyRow>
        <PropertyRow
          label="高度转细节"
          fieldKey="detail_from_height"
          description="将灰度高度图离线打包为线性 RGB 细节贴图（自动切换线性空间）。"
          showDescription={showDescriptions}
        >
          <ToggleSwitch
            id="tm-detail"
            label="高度转细节"
            disabled={isReadOnly}
            checked={!!meta.detail_from_height}
            onChange={(checked) =>
              update({
                detail_from_height: checked,
                color_space: checked && (custom || meta.color_space) ? "linear" : meta.color_space,
              })
            }
          />
        </PropertyRow>
      </ComponentCard>

      <ComponentCard
        title="平台格式与最大尺寸"
        icon="layers"
        accentColor="var(--kind-texture)"
        badge={custom ? "Custom" : "Default 可继承"}
      >
        {texturePlatforms.map((p) => {
          const rule = meta.platforms?.[p];
          const platformName = p === "pc" ? "PC" : p === "web" ? "Web" : "Android";
          const allowed = TEXTURE_FORMATS.filter((f) => f === align(f) && validFormat(f));
          return (
            <React.Fragment key={p}>
              <PropertyRow
                label={platformName + " 格式"}
                fieldKey={`platforms.${p}.format`}
                description={`目标 ${p.toUpperCase()} 平台的 GPU 块压缩格式覆写。`}
                showDescription={showDescriptions}
              >
                <select
                  id={"tm-" + p}
                  style={{ width: "100%", height: 24 }}
                  disabled={isReadOnly}
                  value={rule?.format ? format(p) : ""}
                  title={format(p)}
                  onChange={(e) => changePlatform(p, { format: e.target.value || undefined })}
                >
                  {!custom && <option value="">Default ({defaultFormat(p).split("_")[0].toUpperCase()})</option>}
                  {rule?.format && !validFormat(format(p)) && (
                    <option disabled value={format(p)}>
                      {format(p)} · 不兼容
                    </option>
                  )}
                  {allowed.map((f) => (
                    <option key={f} value={f}>
                      {f}
                    </option>
                  ))}
                </select>
              </PropertyRow>
              <PropertyRow
                label={platformName + " 上限"}
                fieldKey={`platforms.${p}.max_size`}
                unit="px"
                description="按最长边等比缩小。留空继承通用最大尺寸，填 0 取消该平台的尺寸上限。"
                showDescription={showDescriptions}
              >
                {sizeInput(p)}
              </PropertyRow>
            </React.Fragment>
          );
        })}
        {incompatible && (
          <div role="alert" className="prop-diagnostic warn">
            <span>BC4 / BC5 仅支持线性数据，不能用于 sRGB 或高度转细节，请更换格式。</span>
          </div>
        )}
        <div style={{ display: "flex", gap: 6, marginTop: 4 }}>
          <button
            type="button"
            className="btn"
            id="tm-reset"
            disabled={isReadOnly}
            title="清除覆盖并恢复类型默认值，Custom 恢复为 Color"
            onClick={() => setDraft({ texture_type: custom ? "color" : meta.texture_type, sampler: meta.sampler })}
          >
            恢复默认
          </button>
          <button
            id="tm-apply"
            type="button"
            className="btn primary"
            style={{ flex: 1 }}
            disabled={isReadOnly || incompatible || invalidSize}
            onClick={() => void applyMeta()}
          >
            应用
          </button>
        </div>
      </ComponentCard>
    </div>
  );
};

const transformRows = [
  ["position", "p", "位置", 0.05, 0.1, "m", "局部空间平移坐标 (X, Y, Z)", false],
  ["rotation", "r", "旋转", 0.5, 2.0, "°", "局部空间欧拉角旋转（界面以角度 ° 显示）", false],
  ["scale", "s", "缩放", 0.05, 0.05, "", "局部空间各轴缩放倍数，点击锁图标可等比联动", true],
] as const;

function TransformSection({
  entity,
  searchQuery,
  showDescriptions,
  disabled,
}: {
  entity: SceneEntity;
  searchQuery: string;
  showDescriptions: boolean;
  disabled: boolean;
}) {
  const preview = useViewportTools((s) => s.preview);
  const pose = preview?.id === entity.id ? preview : entity;
  const { projectEpoch, snapshot: { activeScene } } = useEditorStore.getState();
  const [scaleLocked, setScaleLocked] = useState(false);

  const q = searchQuery.trim().toLowerCase();
  const titleMatch = !q || "transform 变换".includes(q);
  const visibleRows = titleMatch
    ? transformRows
    : transformRows.filter(([key, , label, , , , desc]) =>
        `${key} ${label} ${desc}`.toLowerCase().includes(q)
      );
  if (visibleRows.length === 0) return null;

  const isRowModified = (key: (typeof transformRows)[number][0]) =>
    key === "scale"
      ? pose[key].some((v) => Math.abs(v - 1) > 1e-4)
      : pose[key].some((v) => Math.abs(v) > 1e-4);
  const anyRowModified = !disabled && visibleRows.some(([key]) => isRowModified(key));

  const applyVec = (
    key: (typeof transformRows)[number][0],
    nextVec: number[] | null,
    commit: boolean
  ) => {
    const st = useEditorStore.getState();
    if (st.projectEpoch !== projectEpoch || st.snapshot.activeScene !== activeScene) return;
    const { bridge } = st;
    const current = bridge?.maps ? bridge.maps.selectedEntity : st.snapshot.scene?.entities.find((e) => e.id === entity.id);
    if (current?.id !== entity.id) return;
    if (bridge?.maps && nextVec === null) {
      bridge.maps.command("cancel");
      bridge.maps.refresh();
      return;
    }
    if (!bridge || !current) return;
    const next = {
      position: [...current.position] as [number, number, number],
      rotation: [...current.rotation] as [number, number, number],
      scale: [...current.scale] as [number, number, number],
    };
    if (nextVec !== null) {
      next[key] = [
        key === "rotation" ? rad(nextVec[0]) : nextVec[0],
        key === "rotation" ? rad(nextVec[1]) : nextVec[1],
        key === "rotation" ? rad(nextVec[2]) : nextVec[2],
      ];
    }
    try {
      if (!commit) {
        if (key !== "scale" || next.scale.every((v) => Math.abs(v) > 0.0001)) {
          bridge.previewTransform?.(entity.id, next.position, next.rotation, next.scale);
        }
        return;
      }
      if (next.scale.some((v) => Math.abs(v) <= 0.0001)) {
        throw new Error("缩放绝对值必须大于 0.0001");
      }
      bridge.setTransform(entity.id, next.position, next.rotation, next.scale);
      st.syncFromBridge();
    } catch (err) {
      useConsoleStore.getState().push((err as Error).message, "error");
      if (commit) {
        bridge.previewTransform?.(current.id, current.position, current.rotation, current.scale);
      }
    }
  };

  return (
    <ComponentCard
      dataComponentKey="falx.transform"
      title="Transform"
      subtitle="局部姿态"
      icon="move"
      accentColor="var(--accent-hover)"
      description="控制实体的局部空间平移、欧拉旋转与缩放，支持拖拽轴标签微调。"
      showDescription={showDescriptions}
      forceExpanded={Boolean(q)}
    >
      {visibleRows.map(([key, prefix, label, step, speed, unit, desc, lockable]) => {
        const displayVec =
          key === "rotation" ? pose[key].map(deg) : [...pose[key]];
        const isModified = isRowModified(key);
        return (
          <PropertyRow
            key={key}
            label={label}
            compactLabel
            rowClass="vec3-row"
            showLabelUnit
            tailExtra={
              lockable ? (
                <button
                  type="button"
                  className={`prop-inline-lock-btn${scaleLocked ? " active" : ""}`}
                  title={scaleLocked ? "已锁定等比缩放（点击解锁）" : "锁定各轴等比缩放"}
                  aria-label={scaleLocked ? "解锁等比缩放" : "锁定等比缩放"}
                  aria-pressed={scaleLocked}
                  disabled={disabled}
                  onClick={() => setScaleLocked((v) => !v)}
                >
                  <Icon name={scaleLocked ? "lock" : "unlock"} size="sm" />
                </button>
              ) : undefined
            }
            fieldKey={key}
            typeLabel="vec3"
            description={desc}
            unit={unit || undefined}
            shortcutHint="拖动 X/Y/Z 微调 · Shift 0.1× · Alt 10× · Esc 取消"
            showDescription={showDescriptions}
            overridden={isModified}
            onReset={
              !disabled
                ? () => applyVec(key, key === "scale" ? [1, 1, 1] : [0, 0, 0], true)
                : undefined
            }
            reserveResetSlot={anyRowModified}
            resetLabel={`重置${label}`}
          >
            <VectorInput
              idPrefix={prefix}
              idJoiner=""
              label={label}
              value={displayVec}
              step={step}
              speed={speed}
              disabled={disabled}
              uniformLocked={lockable ? scaleLocked : undefined}
              onPreview={(v) => applyVec(key, v, false)}
              onCommit={(v) => applyVec(key, v, true)}
              onCancel={() => applyVec(key, null, false)}
            />
          </PropertyRow>
        );
      })}
    </ComponentCard>
  );
}

export const InspectorPanel: React.FC = () => {
  const {
    bridge,
    snapshot,
    projectEpoch,
    selectedEntityId,
    selectedAssetUid,
    tabs,
    activeTabId,
    playStatus,
    inspectorShowDescriptions,
    selectEntity,
    selectAsset,
    openAssetTab,
    syncFromBridge,
    setInspectorShowDescriptions,
  } = useEditorStore();
  const playLocked = playStatus !== "editing";
  const setRegionOpen = useWorkbenchStore((s) => s.setRegionOpen);
  const pushLog = useConsoleStore((s) => s.push);

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  const modelUid = useMotion((s) => s.solo) || activeTab.uid;
  const entities = snapshot.scene?.entities || [];

  // Optional Pin target freezes the inspected entity or asset while navigating elsewhere.
  const [pinnedTarget, setPinnedTarget] = useState<
    | { kind: "entity"; id: number }
    | { kind: "asset"; uid: string }
    | null
  >(null);
  useEffect(() => setPinnedTarget(null), [projectEpoch]);

  const effectiveEntityId =
    pinnedTarget?.kind === "entity" ? pinnedTarget.id : selectedEntityId;
  const effectiveAssetUid =
    pinnedTarget?.kind === "asset"
      ? pinnedTarget.uid
      : pinnedTarget?.kind === "entity"
      ? null
      : selectedAssetUid;

  const entity = entities.find((e) => e.id === effectiveEntityId) || null;
  const asset = snapshot.assets.find((a) => a.uid === effectiveAssetUid) || null;

  useEffect(() => {
    if (pinnedTarget?.kind === "entity" && !entity) setPinnedTarget(null);
    if (pinnedTarget?.kind === "asset" && !asset) setPinnedTarget(null);
  }, [pinnedTarget, entity, asset]);

  const [assetPreviewUrl, setAssetPreviewUrl] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");

  useEffect(() => {
    if (!asset || !bridge) {
      setAssetPreviewUrl(null);
      return;
    }
    const request = new AbortController();
    setAssetPreviewUrl(null);
    void thumbnailPipeline.resolve(asset, bridge, request.signal).then((res) => {
      if (res && !request.signal.aborted) setAssetPreviewUrl(res.url);
    });
    return () => request.abort();
  }, [asset?.uid, asset?.contentHash, bridge]);

  const headerTitle =
    activeTab.kind === "material" && !pinnedTarget
      ? "材质属性编辑器"
      : activeTab.kind === "model" && !pinnedTarget
      ? "模型资产属性"
      : activeTab.kind === "texture" && !pinnedTarget
      ? "贴图导入规则"
      : "属性检查器";

  const mapInspector =
    !pinnedTarget && bridge?.maps && activeTab.kind === "scene" && (playLocked || !asset)
      ? bridge.maps
      : undefined;
  const showToolbar =
    (activeTab.kind === "scene" && !!(entity || mapInspector)) ||
    activeTab.kind === "material" ||
    activeTab.kind === "model" ||
    activeTab.kind === "texture" ||
    Boolean(pinnedTarget);

  const canPin = Boolean(entity || asset) && (activeTab.kind === "scene" || Boolean(pinnedTarget));
  const togglePin = () => {
    if (pinnedTarget) {
      setPinnedTarget(null);
    } else if (entity) {
      setPinnedTarget({ kind: "entity", id: entity.id });
    } else if (asset) {
      setPinnedTarget({ kind: "asset", uid: asset.uid });
    }
  };

  const contextLabel = pinnedTarget
    ? pinnedTarget.kind === "entity"
      ? `已锁定实体 › ${entity?.name ?? `#${pinnedTarget.id}`}`
      : `已锁定资产 › ${asset?.packagePath ?? pinnedTarget.uid}`
    : activeTab.kind === "material"
    ? `材质标签 › ${activeTab.packagePath || activeTab.label}`
    : activeTab.kind === "model"
    ? `模型标签 › ${activeTab.packagePath || activeTab.label}`
    : activeTab.kind === "texture"
    ? `贴图标签 › ${activeTab.packagePath || activeTab.label}`
    : activeTab.kind === "ui"
    ? `UI 预览 › ${activeTab.packagePath || activeTab.label}`
    : entity
    ? `主场景 › ${entity.name} (#${entity.id})`
    : asset
    ? `资源浏览器 › ${asset.packagePath}`
    : mapInspector?.tree.selected
    ? `主场景 › ${mapInspector.tree.selected.name}`
    : "未选择目标";

  return (
    <div className="inspector-root">
      <div className="panel-header">
        <div className="panel-title">{headerTitle}</div>
        <div className="panel-header-spacer" />
        <button
          id="inspector-toggle-descriptions"
          type="button"
          className={`btn ghost xs${inspectorShowDescriptions ? " active" : ""}`}
          title={inspectorShowDescriptions ? "收起内联属性说明" : "在属性行下展开全部字段说明"}
          aria-pressed={inspectorShowDescriptions}
          onClick={() => setInspectorShowDescriptions(!inspectorShowDescriptions)}
        >
          <Icon name="info" size="sm" />
          <span>说明</span>
        </button>
        <button
          type="button"
          className="btn ghost xs icon-only"
          title="收起右侧面板"
          onClick={() => setRegionOpen("right", false)}
        >
          <Icon name="chevronRight" size="sm" />
        </button>
      </div>

      <div className={`inspector-context-bar${pinnedTarget ? " is-pinned" : ""}`}>
        <Icon name={pinnedTarget ? "pin" : entity ? "cube" : asset ? "folder" : "sliders"} size="sm" />
        <span className="inspector-context-path" title={contextLabel}>
          {contextLabel}
        </span>
        {(canPin || pinnedTarget) && (
          <Button
            id="inspector-pin"
            size="micro"
            variant="ghost"
            active={Boolean(pinnedTarget)}
            aria-pressed={Boolean(pinnedTarget)}
            title={pinnedTarget ? "取消锁定检查器（恢复跟随选中变化）" : "锁定当前检查器对象（切换资源浏览不跳转）"}
            aria-label={pinnedTarget ? "解锁检查器" : "锁定检查器"}
            onClick={togglePin}
          >
            <Icon name="pin" size="sm" />
          </Button>
        )}
      </div>

      {showToolbar && (activeTab.kind === "scene" || activeTab.kind === "material" || Boolean(pinnedTarget)) && (
        <div className="inspector-toolbar">
          <div className="search-wrap">
            <Icon name="search" size="sm" />
            <input
              id="inspector-search"
              type="search"
              aria-label="搜索组件或属性"
              placeholder={activeTab.kind === "material" && !pinnedTarget ? "搜索材质参数、贴图或开关…" : "搜索组件或属性…"}
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
            {searchQuery && (
              <button
                type="button"
                className="inspector-search-clear"
                aria-label="清除搜索"
                onClick={() => setSearchQuery("")}
              >
                <Icon name="close" size="sm" />
              </button>
            )}
          </div>
        </div>
      )}

      <div id="inspector-body" className="inspector-scroll">
        {playLocked && (
          <Banner id="inspector-play-lock" tone="warn">
            Play Mode 运行中（检查器只读锁定，点击 Stop 后恢复编辑）
          </Banner>
        )}
        {mapInspector && (
          <MapInspector
            maps={mapInspector}
            searchQuery={searchQuery}
            showDescriptions={inspectorShowDescriptions}
            TransformSection={TransformSection}
          />
        )}
        <div className={`inspector-stack${playLocked ? " is-locked" : ""}`}>
          {mapInspector ? null : !pinnedTarget && activeTab.kind === "material" ? (
            snapshot.assets.find((a) => a.uid === activeTab.uid)?.subName ? (
              <ComponentCard title="内嵌材质" icon="circle" accentColor="var(--kind-material)" badge="只读">
                <div className="ins-kv-mono">{activeTab.packagePath}</div>
                <div className="model-note">如需编辑，请在模型的“网格、材质与贴图”中提取材质。</div>
              </ComponentCard>
            ) : (
              <MaterialInspector2
                key={activeTab.uid}
                uid={activeTab.uid}
                searchQuery={searchQuery}
                showDescriptions={inspectorShowDescriptions}
              />
            )
          ) : !pinnedTarget && activeTab.kind === "model" ? (
            <ModelInspectorSection key={modelUid} uid={modelUid} showDescriptions={inspectorShowDescriptions} />
          ) : !pinnedTarget && activeTab.kind === "texture" ? (
            <TextureMetaInspectorSection key={activeTab.uid} uid={activeTab.uid} showDescriptions={inspectorShowDescriptions} />
          ) : !pinnedTarget && activeTab.kind === "ui" ? (
            <ComponentCard title="UI 只读预览" icon="layout" accentColor="var(--kind-texture)" badge="UiDocument">
              <div className="ins-kv-mono">{activeTab.packagePath}</div>
              <div className="model-note">显示布局的初始状态。预览中不运行 Rust 行为，也不接收游戏输入。</div>
            </ComponentCard>
          ) : entity ? (
            <>
              <div className="ins-hero">
                <div className="ins-hero-icon" style={{ color: "var(--kind-mesh)" }}>
                  <Icon
                    name={
                      entity.light
                        ? "light"
                        : entity.camera
                        ? "camera"
                        : entity.environment
                        ? "globe"
                        : entity.mesh_renderer
                        ? "cube"
                        : "folder"
                    }
                  />
                </div>
                <div className="ins-hero-main">
                  <input
                    id="ins-name"
                    type="text"
                    defaultValue={entity.name}
                    key={`name-${entity.id}-${entity.name}`}
                    style={{ fontWeight: 600, height: 22 }}
                    onBlur={(ev) => {
                      const next = ev.target.value.trim();
                      if (!bridge || !next || next === entity.name) return;
                      try {
                        bridge.renameEntity(entity.id, next);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter") ev.currentTarget.blur();
                    }}
                  />
                  <span className="ins-hero-sub">
                    Entity #{entity.id} · {entity.parent ? `Parent #${entity.parent}` : "Root"}
                  </span>
                </div>
                <div className="ins-hero-actions">
                  <button
                    type="button"
                    className={`btn ghost xs icon-only${!entity.visible ? " active" : ""}`}
                    title={entity.visible ? "隐藏实体" : "显示实体"}
                    aria-label={entity.visible ? "隐藏实体" : "显示实体"}
                    onClick={() => {
                      if (!bridge) return;
                      try {
                        bridge.setVisibility(entity.id, !entity.visible);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  >
                    <Icon name={entity.visible ? "eye" : "eyeOff"} size="sm" />
                  </button>
                  <button
                    id="delete-object"
                    type="button"
                    className="btn danger xs icon-only"
                    title="删除节点"
                    onClick={async () => {
                      if (!bridge) return;
                      try {
                        if (!(await confirmRemoval(entities, entity.id))) return;
                        bridge.deleteEntity(entity.id);
                        selectEntity(null);
                        syncFromBridge();
                      } catch (err) {
                        const msg = (err as Error).message;
                        pushLog(msg, "error");
                        toast.error(msg);
                      }
                    }}
                  >
                    <Icon name="trash" size="sm" />
                  </button>
                </div>
              </div>

              <TransformSection
                key={`tr-${snapshot.activeScene}-${entity.id}`}
                entity={entity}
                searchQuery={searchQuery}
                showDescriptions={inspectorShowDescriptions}
                disabled={playLocked}
              />

              <ComponentInspector
                key={entity.id}
                entity={entity}
                searchQuery={searchQuery}
                showDescriptions={inspectorShowDescriptions}
                disabled={playLocked}
              />
            </>
          ) : asset ? (
            asset.kind === "ShaderLibrary" ? (
              <ShaderInspector key={asset.uid} uid={asset.uid} />
            ) : (
              <>
                {asset.kind === "Mesh" && <MeshDefinitionEditor key={asset.uid} uid={asset.uid}/>}
                {assetPreviewUrl && (
                  <div className="ins-asset-preview">
                    <img src={assetPreviewUrl} alt={asset.packagePath} />
                  </div>
                )}
                <ComponentCard
                  title={asset.subName ? "模型内嵌资源" : "资产信息"}
                  icon="folder"
                  accentColor={KIND_STYLE[asset.kind]?.color || "var(--accent-hover)"}
                  badge={KIND_STYLE[asset.kind]?.label || asset.kind}
                >
                  <PropertyRow label="Package">
                    <span className="ins-kv-mono">{asset.packagePath}</span>
                  </PropertyRow>
                  <PropertyRow label="UID">
                    <span className="ins-kv-muted">{asset.uid}</span>
                  </PropertyRow>
                  <PropertyRow label={asset.subName ? "所属模型" : "源文件"}>
                    <span className="ins-kv-muted">{asset.sourceFile}</span>
                  </PropertyRow>
                  <PropertyRow label="伴生 .meta">
                    <span className="ins-kv-muted">
                      {asset.subName ? "与所属模型共用" : asset.hasMeta ? "有" : asset.kind === "AnimationGraph" ? "无 (原生 JSON)" : "无 (原生 TOML)"}
                    </span>
                  </PropertyRow>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 4 }}>
                    <button id="ins-open-asset" type="button" className="btn primary" onClick={() => openAssetTab(asset)}>
                      打开编辑器
                    </button>
                    {asset.kind === "Mesh" && (
                      <button
                        id="ins-place-mesh"
                        type="button"
                        className="btn"
                        onClick={async () => {
                          if (!bridge) return;
                          try {
                            await bridge.readAssetDocument?.(asset.uid);
                            bridge.addEntity("mesh", 0, asset.uid);
                            syncFromBridge();
                          } catch (err) {
                            pushLog((err as Error).message, "error");
                          }
                        }}
                      >
                        放入场景
                      </button>
                    )}
                    {!asset.builtin && !asset.subName && (
                      <>
                        <button
                          id="ins-move-asset"
                          type="button"
                          className="btn"
                          onClick={() => {
                            if (!bridge) return;
                            void (async () => {
                              const next = await promptDialog({
                                title: "移动 / 重命名资产",
                                label: "输入新的工程相对路径 (assets/...)",
                                defaultValue: asset.sourceFile,
                                validate: (v) => (v.trim() ? null : "路径不能为空"),
                              });
                              if (!next || next === asset.sourceFile) return;
                              try {
                                const newPkg = await bridge.moveAsset(asset.uid, next.trim());
                                pushLog(`已移动资产至 ${newPkg}（UID 引用保持不断链）`, "info");
                                toast.ok(`已移动资产至 ${newPkg}`);
                                syncFromBridge();
                              } catch (err) {
                                const msg = (err as Error).message;
                                pushLog(msg, "error");
                                toast.error(msg);
                              }
                            })();
                          }}
                        >
                          移动/重命名
                        </button>
                        <button
                          id="ins-del-asset"
                          type="button"
                          className="btn danger"
                          onClick={() => {
                            if (!bridge) return;
                            void (async () => {
                              try {
                                const refs = await bridge.deleteAsset(asset.uid, false);
                                if (refs.length > 0) {
                                  const ok = await confirmDialog({
                                    title: "强制删除被引用资产",
                                    message: "该资产仍被以下对象引用，确认强制删除？",
                                    details: refs,
                                    confirmLabel: "强制删除",
                                    cancelLabel: "取消",
                                    danger: true,
                                  });
                                  if (!ok) return;
                                  await bridge.deleteAsset(asset.uid, true);
                                }
                                selectAsset(null);
                                pushLog(`已删除资产 ${asset.packagePath}`, "info");
                                toast.ok(`已删除资产 ${asset.packagePath}`);
                                syncFromBridge();
                              } catch (err) {
                                const msg = (err as Error).message;
                                pushLog(msg, "error");
                                toast.error(msg);
                              }
                            })();
                          }}
                        >
                          删除资产
                        </button>
                      </>
                    )}
                  </div>
                </ComponentCard>
              </>
            )
          ) : (
            <EmptyState
              id="empty-selection"
              icon="sliders"
              title="未选择检查目标"
              description="在左侧场景层级中选择节点，或在底部资源浏览器中选择资产以查看与编辑属性。"
            />
          )}
        </div>
      </div>
    </div>
  );
};
