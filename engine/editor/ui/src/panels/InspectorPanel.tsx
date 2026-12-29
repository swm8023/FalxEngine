import React, { useEffect, useState } from "react";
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

const PropCard: React.FC<{
  title: string;
  badge?: string;
  defaultCollapsed?: boolean;
  children: React.ReactNode;
}> = ({ title, badge, defaultCollapsed = false, children }) => {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  return (
    <div className={`prop-card${collapsed ? " collapsed" : ""}`}>
      <div className="prop-card-head" onClick={() => setCollapsed((v) => !v)}>
        <Icon name={collapsed ? "chevronRight" : "chevronDown"} size="sm" />
        <span className="prop-card-title">{title}</span>
        {badge && <span className="prop-card-badge">{badge}</span>}
      </div>
      {!collapsed && <div className="prop-card-body">{children}</div>}
    </div>
  );
};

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
      icon="move"
      accentColor="var(--accent-hover)"
      badge="局部姿态"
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
            labelExtra={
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
  const entity = entities.find((e) => e.id === selectedEntityId) || null;
  const asset = snapshot.assets.find((a) => a.uid === selectedAssetUid) || null;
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
    activeTab.kind === "material"
      ? "材质属性编辑器"
      : activeTab.kind === "model"
      ? "模型资产属性"
      : activeTab.kind === "texture"
      ? "贴图导入规则"
      : "属性检查器";

  const mapInspector = bridge?.maps && activeTab.kind === "scene" && (playLocked || !asset) ? bridge.maps : undefined;
  const showToolbar =
    (activeTab.kind === "scene" && !!(entity || mapInspector)) ||
    activeTab.kind === "material" ||
    activeTab.kind === "model" ||
    activeTab.kind === "texture";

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

      {showToolbar && (activeTab.kind === "scene" || activeTab.kind === "material") && (
        <div className="inspector-toolbar">
          <div className="search-wrap">
            <Icon name="search" size="sm" />
            <input
              id="inspector-search"
              type="search"
              aria-label="搜索组件或属性"
              placeholder={activeTab.kind === "material" ? "搜索材质参数、贴图或开关…" : "搜索组件或属性…"}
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
          <div id="inspector-play-lock" className="prop-diagnostic warn">
            <span>Play Mode 运行中（检查器只读锁定，点击 Stop 后恢复编辑）</span>
          </div>
        )}
        {mapInspector && <MapInspector maps={mapInspector} searchQuery={searchQuery}
          showDescriptions={inspectorShowDescriptions} TransformSection={TransformSection}/>}
        <div style={playLocked ? { pointerEvents: "none", opacity: 0.65, display: "flex", flexDirection: "column", gap: 7 } : { display: "flex", flexDirection: "column", gap: 7 }}>
          {mapInspector ? null : activeTab.kind === "material" ? (
            snapshot.assets.find((a) => a.uid === activeTab.uid)?.subName ? (
              <PropCard title="内嵌材质" badge="只读">
                <strong>{activeTab.packagePath}</strong>
                <div className="model-note">如需编辑，请在模型的“网格、材质与贴图”中提取材质。</div>
              </PropCard>
            ) : (
              <MaterialInspector2
                key={activeTab.uid}
                uid={activeTab.uid}
                searchQuery={searchQuery}
                showDescriptions={inspectorShowDescriptions}
              />
            )
          ) : activeTab.kind === "model" ? (
            <ModelInspectorSection key={modelUid} uid={modelUid} showDescriptions={inspectorShowDescriptions} />
          ) : activeTab.kind === "texture" ? (
            <TextureMetaInspectorSection key={activeTab.uid} uid={activeTab.uid} showDescriptions={inspectorShowDescriptions} />
          ) : activeTab.kind === "ui" ? (
            <PropCard title="UI 只读预览" badge="UiDocument">
              <div>{activeTab.packagePath}</div>
              <p>显示布局的初始状态。预览中不运行 Rust 行为，也不接收游戏输入。</p>
            </PropCard>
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
                    onClick={() => {
                      if (!bridge) return;
                      try {
                        if (!confirmRemoval(entities, entity.id)) return;
                        bridge.deleteEntity(entity.id);
                        selectEntity(null);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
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
                <PropCard
                  title={asset.subName ? "模型内嵌资源" : "资产信息"}
                  badge={KIND_STYLE[asset.kind]?.label || asset.kind}
                >
                  <div className="field-grid">
                    <span className="field-label">Package</span>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, wordBreak: "break-all" }}>
                      {asset.packagePath}
                    </span>
                  </div>
                  <div className="field-grid">
                    <span className="field-label">UID</span>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--text-muted)", wordBreak: "break-all" }}>
                      {asset.uid}
                    </span>
                  </div>
                  <div className="field-grid">
                    <span className="field-label">{asset.subName ? "所属模型" : "源文件"}</span>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--text-muted)", wordBreak: "break-all" }}>
                      {asset.sourceFile}
                    </span>
                  </div>
                  <div className="field-grid">
                    <span className="field-label">伴生 .meta</span>
                    <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                      {asset.subName ? "与所属模型共用" : asset.hasMeta ? "有" : asset.kind === "AnimationGraph" ? "无 (原生 JSON)" : "无 (原生 TOML)"}
                    </span>
                  </div>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 6 }}>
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
                            const next = window.prompt("输入新的工程相对路径 (assets/...)", asset.sourceFile);
                            if (!next || next === asset.sourceFile) return;
                            void (async () => {
                              try {
                                const newPkg = await bridge.moveAsset(asset.uid, next);
                                pushLog(`已移动资产至 ${newPkg}（UID 引用保持不断链）`, "info");
                                syncFromBridge();
                              } catch (err) {
                                pushLog((err as Error).message, "error");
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
                                  if (!window.confirm(`该资产被 ${refs.join(", ")} 引用，确认强制删除？`)) return;
                                  await bridge.deleteAsset(asset.uid, true);
                                }
                                selectAsset(null);
                                pushLog(`已删除资产 ${asset.packagePath}`, "info");
                                syncFromBridge();
                              } catch (err) {
                                pushLog((err as Error).message, "error");
                              }
                            })();
                          }}
                        >
                          删除资产
                        </button>
                      </>
                    )}
                  </div>
                </PropCard>
              </>
            )
          ) : (
            <div id="empty-selection" className="empty-state">
              在左侧场景层级中选择节点，或在底部资源浏览器中选择资产以查看与编辑属性
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
