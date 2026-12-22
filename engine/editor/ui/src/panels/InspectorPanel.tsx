import { useMotion } from "@/core/motion";
import { MotionInspector } from "./MotionPreview";
import { PbrControls, defaultPbr } from "./PbrControls";
import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { EmitterControls, PlaneControls, ProbeControls, ScalarInput, SurfaceControls } from "./SurfaceControls";
import { ScrubberInput } from "@/components/ScrubberInput";
import { useEditorStore } from "@/core/editorStore";
import { useViewportTools } from "@/core/viewportTools";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import { asCustom, texturePlatforms, textureSettings, textureTypes } from "@/core/textureSettings";
import type { TexturePlatform, TextureType } from "@/core/types";
import { useTextureEditorStore } from "./TextureEditorView";
import { KIND_STYLE, type CameraData, type MaterialData, type ModelInspection, type SceneEntity, type TextureMetaData } from "@/core/types";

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

const deg = (r: number) => Number(((r * 180) / Math.PI).toFixed(1));
const rad = (d: number) => (d * Math.PI) / 180;
const rgbToHex = (rgb: number[]) =>
  "#" +
  rgb
    .slice(0, 3)
    .map((v) => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, "0"))
    .join("");
const hexToRgb = (hex: string): [number, number, number] => [
  parseInt(hex.slice(1, 3), 16) / 255,
  parseInt(hex.slice(3, 5), 16) / 255,
  parseInt(hex.slice(5, 7), 16) / 255,
];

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

const MaterialInspectorSection: React.FC<{ uid: string }> = ({ uid }) => {
  const { bridge, snapshot, syncFromBridge } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [mat, setMat] = useState<MaterialData | null>(null);

  useEffect(() => {
    if (!bridge) return;
    try {
      setMat(bridge.getMaterial(uid));
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  }, [bridge, uid, pushLog]);

  const pendingMatRef = useRef<MaterialData | null>(null);
  const rafRef = useRef<number>(0);
  const syncTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      if (syncTimerRef.current) window.clearTimeout(syncTimerRef.current);
    };
  }, [uid]);

  if (!mat) return <div className="empty-state">无法加载材质数据</div>;

  const emission = Math.max(1, ...mat.emissive_factor);
  const textures = snapshot.assets.filter((a) => a.kind === "Texture");
  const shaders = snapshot.assets.filter(
    (a) => a.kind === "ShaderLibrary" && (!a.builtin || a.packagePath === "/engine/shaders/lit")
  );
  const asset = snapshot.assets.find((a) => a.uid === uid);

  const builtinLit = shaders.some(s => s.uid === mat.shader && s.builtin);
  const applyMaterial = (next: MaterialData, syncNow: boolean) => {
    if (!bridge) return;
    try {
      bridge.updateMaterial(uid, next);
      if (syncNow) {
        if (syncTimerRef.current) {
          window.clearTimeout(syncTimerRef.current);
          syncTimerRef.current = 0;
        }
        syncFromBridge();
      } else {
        if (syncTimerRef.current) window.clearTimeout(syncTimerRef.current);
        syncTimerRef.current = window.setTimeout(() => {
          syncTimerRef.current = 0;
          syncFromBridge();
        }, 150);
      }
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const commit = (next: MaterialData) => {
    setMat(next);
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    pendingMatRef.current = null;
    applyMaterial(next, true);
  };

  const commitCoalesced = (next: MaterialData) => {
    setMat(next);
    pendingMatRef.current = next;
    if (!rafRef.current) {
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const latest = pendingMatRef.current;
        pendingMatRef.current = null;
        if (latest) applyMaterial(latest, false);
      });
    }
  };

  return (
    <>
      <div className="ins-hero">
        <div className="ins-hero-icon" style={{ color: "var(--kind-material)" }}>
          <Icon name="circle" />
        </div>
        <div className="ins-hero-main">
          <strong>{asset?.packagePath.split("/").at(-1) || "材质"}</strong>
          <span className="ins-hero-sub">{asset?.sourceFile || uid}</span>
        </div>
      </div>

      <PropCard title="PBR 表面参数" badge="Hot-Swap">
        <div className="field-grid">
          <span className="field-label">Shader</span>
          <select
            id="mat-shader"
            value={mat.shader}
            onChange={(e) => commit({ ...mat, shader: e.target.value })}
          >
            {shaders.map((s) => (
              <option key={s.uid} value={s.uid}>
                {s.builtin ? "内置 Lit (engine/lit)" : s.packagePath}
              </option>
            ))}
            {!shaders.some((s) => s.uid === mat.shader) && (
              <option value={mat.shader}>{mat.shader.slice(0, 12)}…</option>
            )}
          </select>
        </div>
        <div className="field-grid">
          <span className="field-label">光照模式</span>
          <select id="mat-shading" value={mat.pbr?.unlit ? "unlit" : "lit"}
            disabled={!builtinLit}
            onChange={e => commit({ ...mat, pbr: { ...(mat.pbr ?? defaultPbr), unlit: e.target.value === "unlit" } })}>
            <option value="lit">Lit · 物理光照</option>
            <option value="unlit">Unlit · 无光照</option>
          </select>
        </div>
        {mat.pbr?.unlit && <div className="model-note">仅使用底色、底色贴图、顶点色及透明设置。切回 Lit 可恢复其他材质层。</div>}
        <div className="field-grid">
          <span className="field-label">Base Color</span>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <input
              id="mat-color"
              type="color"
              value={rgbToHex(mat.base_color)}
              onChange={(e) => {
                const [r, g, b] = hexToRgb(e.target.value);
                commit({ ...mat, base_color: [r, g, b, mat.base_color[3]] });
              }}
            />
            <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-secondary)" }}>
              {rgbToHex(mat.base_color)}
            </span>
          </div>
        </div>
        {!mat.pbr?.unlit && <>
        <div className="field-grid">
          <span className="field-label">Emissive</span>
          <input
            id="mat-emissive"
            type="color"
            value={rgbToHex(mat.emissive_factor.map(c => c / emission))}
            onChange={(e) => {
              const [r, g, b] = hexToRgb(e.target.value);
              commit({ ...mat, emissive_factor: [r * emission, g * emission, b * emission] });
            }}
          />
        </div>
        <div className="field-grid">
          <span className="field-label">金属度</span>
          <div className="range-row">
            <input
              id="mat-metal"
              type="range"
              min={0}
              max={1}
              step={0.02}
              value={mat.metallic}
              onChange={(e) => commitCoalesced({ ...mat, metallic: Number(e.target.value) })}
            />
            <span className="range-val">{mat.metallic.toFixed(2)}</span>
          </div>
        </div>
        <div className="field-grid">
          <span className="field-label">粗糙度</span>
          <div className="range-row">
            <input
              id="mat-rough"
              type="range"
              min={0}
              max={1}
              step={0.02}
              value={mat.roughness}
              onChange={(e) => commitCoalesced({ ...mat, roughness: Number(e.target.value) })}
            />
            <span className="range-val">{mat.roughness.toFixed(2)}</span>
          </div>
        </div>
        <div className="field-grid">
          <span className="field-label">法线强度</span>
          <div className="range-row">
            <input
              id="mat-norm"
              type="range"
              min={Math.min(-2, mat.normal_scale)}
              max={Math.max(2, mat.normal_scale)}
              step={0.05}
              value={mat.normal_scale}
              onChange={(e) => commitCoalesced({ ...mat, normal_scale: Number(e.target.value) })}
            />
            <span className="range-val">{mat.normal_scale.toFixed(2)}</span>
          </div>
        </div>
        </>}
        <div className="field-grid">
          <span className="field-label">双面渲染</span>
          <input
            id="mat-ds"
            type="checkbox"
            checked={mat.double_sided}
            onChange={(e) => commit({ ...mat, double_sided: e.target.checked })}
          />
        </div>
      </PropCard>

      {builtinLit &&
        <PropCard title="材质层与贴图坐标" badge="glTF">
          <PbrControls mat={mat} textures={textures} commit={commit} />
        </PropCard>}
      <PropCard title="表面与透光" badge={mat.pbr?.unlit ? "Unlit" : "Lit"}>
        <SurfaceControls builtinLit={builtinLit} mat={mat} commit={commit} drag={commitCoalesced} />
      </PropCard>

      {!mat.pbr?.unlit && <PropCard title="表面细节" badge="Detail">
        <label className="field-grid" title="可在贴图导入规则中将高度图转换为线性细节贴图。">
          <span className="field-label">细节贴图</span>
          <select id="mat-t-detail" value={mat.detail?.texture ?? ""}
            onChange={ev => {
              const texture = ev.currentTarget.value;
              const current = mat.detail ?? { tiling: 4, albedo: 0.5, normal: 0.12, roughness: -0.1 };
              commit({ ...mat, detail: texture ? { ...current, texture } : undefined });
            }}>
            <option value="">(无贴图)</option>
            {textures.map(t => <option key={t.uid} value={t.uid}>{t.packagePath}</option>)}
          </select>
        </label>
        {mat.detail && ([
          ["tiling", "平铺次数", 0.001, 1024], ["albedo", "颜色对比", 0, 2],
          ["normal", "凹凸强度", 0, 4], ["roughness", "粗糙度变化", -1, 1],
        ] as const).map(([key, label, min, max]) => (
          <label className="field-grid" key={key}>
            <span className="field-label">{label}</span>
            <ScalarInput id={"mat-detail-" + key} label={label} step={0.01}
              min={min} max={max} value={mat.detail![key]} onCommit={v => {
                if (mat.detail) commit({ ...mat, detail: { ...mat.detail, [key]: v } });
              }} />
          </label>
        ))}
      </PropCard>}
      <PropCard title="贴图槽位" badge="UID Link">
        {(
          [
            ["mat-t-base", "BaseColor", "base_color_texture"],
            ["mat-t-norm", "Normal", "normal_texture"],
            ["mat-t-mr", "Metal/Rough", "metallic_roughness_texture"],
            ["mat-t-occ", "Occlusion", "occlusion_texture"],
            ["mat-t-emi", "Emissive", "emissive_texture"],
          ] as const
        ).filter(([id]) => !mat.pbr?.unlit || id === "mat-t-base").map(([id, lbl, key]) => (
          <div key={key} className="field-grid">
            <span className="field-label">{lbl}</span>
            <select
              id={id}
              value={mat[key] || ""}
              onChange={(e) => commit({ ...mat, [key]: e.target.value || null })}
            >
              <option value="">(无贴图)</option>
              {textures.map((t) => (
                <option key={t.uid} value={t.uid}>
                  {t.packagePath}
                </option>
              ))}
            </select>
          </div>
        ))}
      </PropCard>
    </>
  );
};

const ModelInspectorSection: React.FC<{ uid: string }> = ({ uid }) => {
  const { bridge, snapshot, stateVersion, syncFromBridge } = useEditorStore();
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
  const materials = snapshot.assets.filter((a) => a.kind === "Material");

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

      {(skins.length>0 || clips.length>0 || assets.filter(a=>a.kind==="Mesh").length>1) &&
        <MotionInspector model={info} />}

      <PropCard title="材质槽重定向 (.meta)" badge={`${info.material_slots.length} slots`}>
        {!!info.info?.variants?.length && <>
          <label className="field-grid">
            <span className="field-label">材质变体</span>
            <select id="me-variant" value={info.active_variant ?? -1} onChange={async e => {
              if (!bridge) return;
              try {
                await bridge.setModelVariant(uid, Number(e.target.value));
                syncFromBridge();
              } catch (err) { pushLog((err as Error).message, "error"); }
            }}>
              <option value={-1}>原始材质</option>
              {info.info.variants.map((name, i) => <option key={i} value={i}>{name}</option>)}
            </select>
          </label>
          <div className="model-note">变体作用于整个模型，单独指定的槽位优先。</div>
        </>}
        {info.material_slots.map((slot, idx) => (
          <div key={slot.slot_key} className="field-grid">
            <span className="field-label" title={slot.slot_key}>
              槽位 {idx} ({slot.submesh_name || slot.mesh_name})
            </span>
            <select
              id={idx === 0 ? "me-slot-mat" : undefined}
              value={slot.current_material || ""}
              onChange={(e) => {
                if (!bridge) return;
                const val = e.target.value;
                void (async () => {
                  try {
                    await bridge.overrideModelSlot(uid, slot.slot_key, val);
                    pushLog("已重定向模型材质槽并触发后端重压热更新", "info");
                    syncFromBridge();
                  } catch (err) {
                    pushLog((err as Error).message, "error");
                  }
                })();
              }}
            >
              <option value="">恢复模型原绑定</option>
              {materials.map((m) => (
                <option key={m.uid} value={m.uid} title={m.packagePath}>
                  {m.builtin && m.packagePath === "/engine/materials/default" ? "引擎默认材质"
                    : m.subName ? "内嵌 · " + (m.sourceFile === info.source_file ? m.subName : m.packagePath)
                    : m.packagePath}
                </option>
              ))}
            </select>
          </div>
        ))}
      </PropCard>

      <PropCard title="网格、材质与贴图" badge={String(assets.length)}>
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
      </PropCard>
    </>
  );
};

const TextureMetaInspectorSection: React.FC<{ uid: string }> = ({ uid }) => {
  const { bridge, isReadOnly: projectReadOnly, syncFromBridge, snapshot } = useEditorStore();
  const embedded = !!snapshot.assets.find((a) => a.uid === uid)?.subName;
  const isReadOnly = projectReadOnly || embedded;
  const pushLog = useConsoleStore((s) => s.push);
  const { inspection, platform, error, bumpRevision } = useTextureEditorStore();
  const [draft, setDraft] = useState<TextureMetaData | null>(null);
  if (error) return <div className="empty-state">贴图加载失败，请在预览区重试</div>;
  if (!inspection || inspection.uid !== uid) return <div className="empty-state">加载贴图设置…</div>;

  const meta = draft ?? inspection.meta;
  const custom = meta.texture_type === "custom";
  const { defaults, defaultSpace, space, defaultFormat, format, align } = textureSettings(meta);
  const update = (patch: Partial<TextureMetaData>) => setDraft({ ...meta, ...patch });
  const changeType = (type: TextureType) => {
    if (type === "custom") setDraft(asCustom(meta));
    else if (custom) setDraft({ texture_type: type, sampler: meta.sampler });
    else update({ texture_type: type });
  };
  const changeFormat = (p: TexturePlatform, value: string) => {
    const platforms = { ...meta.platforms };
    const rule = { ...platforms[p] };
    if (value) rule.format = value;
    else delete rule.format;
    if (Object.keys(rule).length) platforms[p] = rule;
    else delete platforms[p];
    update({ platforms: Object.keys(platforms).length ? platforms : undefined });
  };
  const validFormat = (f: string) => !(/^bc[45]_/.test(f) && (space === "srgb" || meta.detail_from_height));
  const incompatible = texturePlatforms.some((p) => !validFormat(format(p)));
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
    <div id="tex-meta-form" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
      <PropCard
        title="当前生效格式"
        badge={inspection.is_override ? "显式覆写" : "平台默认"}
      >
        <div className="field-grid">
          <span className="field-label">查看平台</span>
          <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{platform.toUpperCase()}</span>
        </div>
        <div className="field-grid">
          <span className="field-label">生效格式</span>
          <span id="tm-effective-format" style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--ok)" }}>
            {inspection.effective_format || inspection.cooked_format}
          </span>
        </div>
        <div className="field-grid">
          <span className="field-label">规则来源</span>
          <span id="tm-rule-source" style={{ fontSize: 11, color: inspection.is_override ? "#fbbf24" : "#93c5fd" }}>
            {inspection.is_override ? "显式覆写 (.meta)" : "继承平台默认（未写入 .meta）"}
          </span>
        </div>
      </PropCard>

      <PropCard title="贴图导入设置" badge={embedded ? "内嵌 · 只读" : ".meta"}>
        <label className="field-grid">
          <span className="field-label">贴图类型</span>
          <select id="tm-type" disabled={isReadOnly} value={meta.texture_type} onChange={(e) => changeType(e.target.value as TextureType)}>
            {Object.entries(textureTypes).map(([k, label]) => <option key={k} value={k}>{label}</option>)}
          </select>
        </label>
        <label className="field-grid">
          <span className="field-label">色彩空间</span>
          <select id="tm-cs" disabled={isReadOnly || meta.detail_from_height} value={meta.color_space ?? ""}
            onChange={(e) => update({ color_space: (e.target.value || undefined) as TextureMetaData["color_space"] })}>
            {!custom && <option value="">Default ({defaultSpace === "srgb" ? "sRGB" : "Linear"})</option>}
            <option value="srgb">sRGB</option>
            <option value="linear">Linear</option>
          </select>
        </label>
        <label className="field-grid">
          <span className="field-label">生成 Mipmap</span>
          <select id="tm-mips" disabled={isReadOnly} value={meta.generate_mips?.toString() ?? ""}
            onChange={(e) => update({ generate_mips: e.target.value ? e.target.value === "true" : undefined })}>
            {!custom && <option value="">Default ({defaults.generate_mips ? "开" : "关"})</option>}
            <option value="true">开</option>
            <option value="false">关</option>
          </select>
        </label>
        <label className="field-grid" title="留空继承默认尺寸，0 表示不限制">
          <span className="field-label">最大尺寸</span>
          <input id="tm-max" type="number" min={0} step={1} disabled={isReadOnly} value={meta.max_size ?? ""}
            placeholder={custom ? "请输入尺寸" : "Default (" + defaults.max_size + ")"}
            onChange={(e) => update({ max_size: e.target.value === "" ? undefined : Number(e.target.value) })} />
        </label>
        <label className="field-grid" title="将高度图打包为线性 RGB 细节贴图">
          <span className="field-label">高度转细节</span>
          <input id="tm-detail" type="checkbox" disabled={isReadOnly} checked={!!meta.detail_from_height}
            onChange={(e) => update({ detail_from_height: e.target.checked,
              color_space: e.target.checked && (custom || meta.color_space) ? "linear" : meta.color_space })} />
        </label>
      </PropCard>
      <PropCard title="平台压缩格式" badge={custom ? "Custom" : "Default 可继承"}>
        {texturePlatforms.map((p) => {
          const rule = meta.platforms?.[p];
          const allowed = TEXTURE_FORMATS.filter((f) => f === align(f) && validFormat(f));
          return <label className="field-grid" key={p}>
            <span className="field-label">{p === "pc" ? "PC" : p === "web" ? "Web" : "Android"}</span>
            <select id={"tm-" + p} disabled={isReadOnly} value={rule?.format ? format(p) : ""} title={format(p)}
              onChange={(e) => changeFormat(p, e.target.value)}>
              {!custom && <option value="">Default ({defaultFormat(p).split("_")[0].toUpperCase()})</option>}
              {rule?.format && !validFormat(format(p)) && <option disabled value={format(p)}>{format(p)} · 不兼容</option>}
              {allowed.map((f) => <option key={f} value={f}>{f}</option>)}
            </select>
          </label>;
        })}
        {incompatible && <small role="alert">BC4 / BC5 仅支持线性数据，不能用于高度转细节。请更换格式。</small>}
        <div style={{ display: "flex", gap: 6, marginTop: 4 }}>
          <button type="button" className="btn" id="tm-reset"
            disabled={isReadOnly}
            title="清除覆盖并恢复类型默认值，Custom 恢复为 Color"
            onClick={() => setDraft({ texture_type: custom ? "color" : meta.texture_type, sampler: meta.sampler })}>
            恢复默认
          </button>
          <button id="tm-apply" type="button" className="btn primary" style={{ flex: 1 }}
            disabled={isReadOnly || incompatible || (custom && meta.max_size == null) ||
              (meta.max_size != null && (!Number.isInteger(meta.max_size) || meta.max_size < 0 || meta.max_size > 0xffffffff))}
            onClick={() => void applyMeta()}>应用</button>
        </div>
      </PropCard>
    </div>
  );
};

const vectorAxes = ["x", "y", "z"] as const;
const transformRows = [
  ["position", "p", "位置", 0.1],
  ["rotation", "r", "旋转°", 5],
  ["scale", "s", "缩放", 0.1],
] as const;

function TransformControls({ entity }: { entity: SceneEntity }) {
  const preview = useViewportTools(s => s.preview);
  const pose = preview?.id === entity.id ? preview : entity;
  const { projectEpoch, snapshot: { activeScene } } = useEditorStore.getState();
  const edit = (key: typeof transformRows[number][0], i: number, value: number | null, commit: boolean) => {
    // A blur may have committed a different field just before this drag.
    // Always patch the current entity, including when restoring a preview.
    const st = useEditorStore.getState();
    if (st.projectEpoch !== projectEpoch || st.snapshot.activeScene !== activeScene) return;
    const { bridge } = st;
    const current = st.snapshot.scene?.entities.find(e => e.id === entity.id);
    if (!bridge || !current) return;
    const next = { position: current.position, rotation: current.rotation, scale: current.scale };
    if (value !== null) {
      next[key] = [...current[key]];
      next[key][i] = key === "rotation" ? rad(value) : value;
    }
    try {
      if (!commit) {
        if (key !== "scale" || Math.abs(next.scale[i]) > 0.0001) {
          bridge.previewTransform?.(entity.id, next.position, next.rotation, next.scale);
        }
        return;
      }
      if (Math.abs(next.scale[i]) <= 0.0001) throw new Error("缩放绝对值必须大于 0.0001");
      bridge.setTransform(entity.id, next.position, next.rotation, next.scale);
      st.syncFromBridge();
    } catch (err) {
      useConsoleStore.getState().push((err as Error).message, "error");
      if (commit) {
        bridge.previewTransform?.(current.id, current.position, current.rotation, current.scale);
      }
    }
  };
  return transformRows.map(([key, prefix, label, step]) =>
    <div className="vec3-row" key={key}>
      <span className="field-label">{label}</span>
      {vectorAxes.map((axis, i) =>
        <ScrubberInput key={axis} id={prefix + axis} label={label + " " + axis.toUpperCase()} axis={axis}
          value={key === "rotation" ? deg(pose[key][i]) : pose[key][i]} step={step}
          onPreview={v => edit(key, i, v, false)}
          onChange={v => edit(key, i, v, true)} />
      )}
    </div>
  );
}

function CameraControls({ id, camera }: { id: number; camera: CameraData }) {
  const commit = (patch: Partial<CameraData>): void | false => {
    const st = useEditorStore.getState();
    const current = st.snapshot.scene?.entities.find(e => e.id === id)?.camera;
    if (!current || !st.bridge?.setEntityCamera) return false;
    const next = { ...current, ...patch };
    try {
      if (next.near >= next.far) throw new Error("近裁剪面必须小于远裁剪面");
      const [dx, dy, dz] = next.look_at.map((n, i) => n - next.eye[i]);
      if (dx * dx + dy * dy + dz * dz <= 1e-5) throw new Error("相机位置与目标点距离过近");
      st.bridge.setEntityCamera(id, next);
      st.syncFromBridge();
    } catch (err) {
      useConsoleStore.getState().push((err as Error).message, "error");
      return false;
    }
  };

  return <>
    {([["eye", "眼位"], ["look_at", "目标点"]] as const).map(([key, label]) =>
      <div className="vec3-row" key={key}>
        <span className="field-label">{label}</span>
        {vectorAxes.map((axis, i) =>
          <ScrubberInput key={axis} id={`ins-camera-${key}-${axis}`} axis={axis}
            label={label + " " + axis.toUpperCase()} value={camera[key][i]} step={0.1} onChange={v => {
              const vector: CameraData["eye"] = [...camera[key]];
              vector[i] = v;
              commit({ [key]: vector });
            }} />
        )}
      </div>)}
    {([
      ["fov_y", "垂直视野 °", 0.1, 0.05 * 180 / Math.PI, 3 * 180 / Math.PI],
      ["near", "近裁剪面 m", 0.01, Number.MIN_VALUE, camera.far],
      ["far", "远裁剪面 m", 0.1, camera.near, Number.MAX_VALUE],
      ["exposure", "曝光", 0.05, Number.MIN_VALUE, Number.MAX_VALUE],
    ] as const).map(([key, label, step, min, max]) =>
      <label className="field-grid" key={key}>
        <span className="field-label">{label}</span>
        <ScalarInput id={`ins-camera-${key}`} label={label} step={step} min={min} max={max}
          value={key === "fov_y" ? deg(camera[key]) : Number(camera[key].toPrecision(7))}
          onCommit={v => commit({ [key]: key === "fov_y" ? rad(v) : v })} />
      </label>)}
  </>;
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
    selectEntity,
    selectAsset,
    openAssetTab,
    syncFromBridge,
  } = useEditorStore();
  const playLocked = playStatus !== "editing";
  const setRegionOpen = useWorkbenchStore((s) => s.setRegionOpen);
  const pushLog = useConsoleStore((s) => s.push);

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  // A solo mesh keeps the owner playback session, but its slots belong to the child UID.
  const modelUid = useMotion((s) => s.solo) || activeTab.uid;
  const entities = snapshot.scene?.entities || [];
  const entity = entities.find((e) => e.id === selectedEntityId) || null;
  const asset = snapshot.assets.find((a) => a.uid === selectedAssetUid) || null;
  const [assetPreviewUrl, setAssetPreviewUrl] = useState<string | null>(null);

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

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="panel-header">
        <div className="panel-title">{headerTitle}</div>
        <div className="panel-header-spacer" />
        <button
          type="button"
          className="btn ghost xs icon-only"
          title="收起右侧面板"
          onClick={() => setRegionOpen("right", false)}
        >
          <Icon name="chevronRight" size="sm" />
        </button>
      </div>

      <div id="inspector-body" className="inspector-scroll">
        {playLocked && (
          <div
            id="inspector-play-lock"
            style={{
              padding: "8px 10px",
              marginBottom: 8,
              borderRadius: 6,
              background: "rgba(250, 204, 21, 0.12)",
              border: "1px solid rgba(250, 204, 21, 0.35)",
              color: "#fde68a",
              fontSize: 12,
            }}
          >
            Play Mode 运行中（检查器只读锁定，点击 Stop 后恢复编辑）
          </div>
        )}
        <div style={playLocked ? { pointerEvents: "none", opacity: 0.65 } : undefined}>
        {activeTab.kind === "material" ? (
          snapshot.assets.find((a) => a.uid === activeTab.uid)?.subName ? (
            <PropCard title="内嵌材质" badge="只读">
              <strong>{activeTab.packagePath}</strong>
              <div className="model-note">如需编辑，请在模型的“网格、材质与贴图”中提取材质。</div>
            </PropCard>
          ) : <MaterialInspectorSection key={activeTab.uid} uid={activeTab.uid} />
        ) : activeTab.kind === "model" ? (
          <ModelInspectorSection key={modelUid} uid={modelUid} />
        ) : activeTab.kind === "texture" ? (
          <TextureMetaInspectorSection key={activeTab.uid} uid={activeTab.uid} />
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
                />
                <span className="ins-hero-sub">
                  Entity #{entity.id} · {entity.parent ? `Parent #${entity.parent}` : "Root"}
                </span>
              </div>
              <button
                id="delete-object"
                type="button"
                className="btn danger xs icon-only"
                title="删除节点"
                onClick={() => {
                  if (!bridge) return;
                  try {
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

            <PropCard title="节点层级与可见性">
              <div className="field-grid">
                <span className="field-label">父节点</span>
                <select
                  id="ins-parent"
                  value={entity.parent ?? 0}
                  onChange={(ev) => {
                    if (!bridge) return;
                    try {
                      bridge.reparentEntity(entity.id, Number(ev.target.value));
                      syncFromBridge();
                    } catch (err) {
                      pushLog((err as Error).message, "error");
                    }
                  }}
                >
                  <option value={0}>(根节点)</option>
                  {entities
                    .filter((o) => o.id !== entity.id)
                    .map((o) => (
                      <option key={o.id} value={o.id}>
                        {o.name}
                      </option>
                    ))}
                </select>
              </div>
              <div className="field-grid">
                <span className="field-label">可见性</span>
                <input
                  id="ins-visible"
                  type="checkbox"
                  checked={entity.visible}
                  onChange={(ev) => {
                    if (!bridge) return;
                    try {
                      bridge.setVisibility(entity.id, ev.target.checked);
                      syncFromBridge();
                    } catch (err) {
                      pushLog((err as Error).message, "error");
                    }
                  }}
                />
              </div>
            </PropCard>

            <PropCard title="Transform" badge="拖拽轴标签微调">
              <TransformControls key={`${snapshot.activeScene}-${entity.id}`} entity={entity} />
            </PropCard>

            {entity.camera && (
              <PropCard title="Camera" badge={entity.camera.is_main ? "主相机" : "相机"}>
                <CameraControls key={`${snapshot.activeScene}-${entity.id}`} id={entity.id} camera={entity.camera} />
              </PropCard>
            )}

            {entity.mesh_renderer && (
              <PropCard title="MeshRenderer" badge={entity.mesh_renderer.lightmap ? "PBR + GI" : "PBR"}>
                {entity.mesh_renderer.lightmap && (
                  <div className="field-grid" title="移动、旋转或缩放后使用实时环境光，恢复烘焙姿态时重新启用。">
                    <span className="field-label">静态光照图</span>
                    <span>{entity.mesh_renderer.lightmap.texture.slice(0, 8)}… · UV1</span>
                  </div>
                )}
                <div className="field-grid">
                  <span className="field-label">Mesh UID</span>
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--kind-mesh)" }}>
                    {entity.mesh_renderer.mesh.slice(0, 14)}…
                  </span>
                </div>
                <div className="field-grid">
                  <span className="field-label">材质槽 0</span>
                  <select
                    id="ins-mat0"
                    value={entity.mesh_renderer.materials?.[0] || ""}
                    onChange={(ev) => {
                      if (!bridge) return;
                      try {
                        bridge.setEntityMaterial(entity.id, 0, ev.target.value);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  >
                    <option value="">使用模型默认材质</option>
                    {snapshot.assets
                      .filter((a) => a.kind === "Material")
                      .map((m) => (
                        <option key={m.uid} value={m.uid}>
                          {m.packagePath}
                        </option>
                      ))}
                  </select>
                </div>
                <div className="field-grid">
                  <span className="field-label">投射阴影</span>
                  <input
                    id="ins-cast"
                    type="checkbox"
                    checked={entity.mesh_renderer.cast_shadow}
                    onChange={(ev) => {
                      if (!bridge || !entity.mesh_renderer) return;
                      try {
                        bridge.setEntityShadows(entity.id, ev.target.checked, entity.mesh_renderer.receive_shadow);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <div className="field-grid">
                  <span className="field-label">接收阴影</span>
                  <input
                    id="ins-recv"
                    type="checkbox"
                    checked={entity.mesh_renderer.receive_shadow}
                    onChange={(ev) => {
                      if (!bridge || !entity.mesh_renderer) return;
                      try {
                        bridge.setEntityShadows(entity.id, entity.mesh_renderer.cast_shadow, ev.target.checked);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <PlaneControls key={entity.id} value={entity.mesh_renderer.reflection_plane}
                  commit={plane => {
                    if (!bridge) return;
                    try {
                      bridge.setReflectionPlane(entity.id, plane);
                      syncFromBridge();
                    } catch (err) {
                      pushLog((err as Error).message, "error");
                    }
                  }}
                />
              </PropCard>
            )}

            {entity.light && (
              <PropCard title={`Light (${entity.light.kind})`} badge="Light">
                <div className="field-grid">
                  <span className="field-label">光照颜色</span>
                  <input
                    type="color"
                    value={rgbToHex(entity.light.color)}
                    onChange={(ev) => {
                      if (!bridge || !entity.light) return;
                      try {
                        bridge.setEntityLight(entity.id, { ...entity.light, color: hexToRgb(ev.target.value) });
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <div className="field-grid">
                  <span className="field-label">光照强度</span>
                  <input
                    id="ins-lint"
                    type="number"
                    step={0.2}
                    min={0}
                    defaultValue={entity.light.intensity}
                    key={`lint-${entity.id}-${entity.light.intensity}`}
                    onBlur={(ev) => {
                      if (!bridge || !entity.light) return;
                      try {
                        bridge.setEntityLight(entity.id, { ...entity.light, intensity: Number(ev.target.value) });
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <EmitterControls light={entity.light} commit={next => {
                  if (!bridge) return;
                  try {
                    bridge.setEntityLight(entity.id, next);
                    syncFromBridge();
                  } catch (err) {
                    pushLog((err as Error).message, "error");
                  }
                }} />
              </PropCard>
            )}

            {entity.environment && (
              <PropCard title="Environment & IBL" badge="Cubemap">
                <div className="field-grid">
                  <span className="field-label">HDRI / IBL</span>
                  <select
                    id="ins-ibl"
                    value={entity.environment.ibl || ""}
                    onChange={(ev) => {
                      if (!bridge || !entity.environment) return;
                      try {
                        bridge.setEntityEnvironment(entity.id, { ...entity.environment, ibl: ev.target.value || null });
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  >
                    <option value="">无 (仅环境光)</option>
                    {snapshot.assets
                      .filter((a) => a.kind === "Ibl")
                      .map((i) => (
                        <option key={i.uid} value={i.uid}>
                          {i.packagePath}
                        </option>
                      ))}
                  </select>
                </div>
                <div className="field-grid">
                  <span className="field-label">IBL 强度</span>
                  <input
                    id="ins-iblint"
                    type="number"
                    step={0.1}
                    min={0}
                    defaultValue={entity.environment.ibl_intensity}
                    key={`ibl-${entity.id}-${entity.environment.ibl_intensity}`}
                    onBlur={(ev) => {
                      if (!bridge || !entity.environment) return;
                      try {
                        bridge.setEntityEnvironment(entity.id, {
                          ...entity.environment,
                          ibl_intensity: Number(ev.target.value),
                        });
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <div className="field-grid">
                  <span className="field-label">天空盒亮度</span>
                  <input
                    id="ins-skyint"
                    type="number"
                    step={0.1}
                    min={0}
                    defaultValue={entity.environment.skybox_intensity}
                    key={`sky-${entity.id}-${entity.environment.skybox_intensity}`}
                    onBlur={(ev) => {
                      if (!bridge || !entity.environment) return;
                      try {
                        bridge.setEntityEnvironment(entity.id, {
                          ...entity.environment,
                          skybox_intensity: Number(ev.target.value),
                        });
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  />
                </div>
                <ProbeControls env={entity.environment} commit={next => {
                  if (!bridge) return;
                  try {
                    bridge.setEntityEnvironment(entity.id, next);
                    syncFromBridge();
                  } catch (err) {
                    pushLog((err as Error).message, "error");
                  }
                }} />
              </PropCard>
            )}

            <PropCard title="Transform Animator" defaultCollapsed={!entity.animator}>
              <div className="field-grid">
                <span className="field-label">动画片段</span>
                <select
                  id="ins-anim"
                  value={entity.animator?.clip || ""}
                  onChange={(ev) => {
                    if (!bridge) return;
                    const clip = ev.target.value;
                    try {
                      bridge.setEntityAnimator(
                        entity.id,
                        clip ? { clip, speed: 1.0, playing: true, looping: true } : null
                      );
                      syncFromBridge();
                    } catch (err) {
                      pushLog((err as Error).message, "error");
                    }
                  }}
                >
                  <option value="">无</option>
                  {snapshot.assets
                    .filter((a) => a.kind === "AnimationClip")
                    .map((a) => (
                      <option key={a.uid} value={a.uid}>
                        {a.packagePath}
                      </option>
                    ))}
                </select>
              </div>
            </PropCard>
          </>
        ) : asset ? (
          <>
            {assetPreviewUrl && (
              <div className="ins-asset-preview">
                <img src={assetPreviewUrl} alt={asset.packagePath} />
              </div>
            )}
            <PropCard title={asset.subName ? "模型内嵌资源" : "资产信息"} badge={KIND_STYLE[asset.kind]?.label || asset.kind}>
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
                  {asset.subName ? "与所属模型共用" : asset.hasMeta ? "有" : "无 (原生 TOML)"}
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
                    onClick={() => {
                      if (!bridge) return;
                      try {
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
        ) : (
          <>
            {snapshot.scene && (
              <PropCard title="场景 Gameplay 与 UI" badge={snapshot.scene.name}>
                <div className="field-grid">
                  <span className="field-label">GameMode 脚本</span>
                  <select
                    id="ins-scene-gamemode"
                    value={snapshot.scene.gameplay?.game_mode || ""}
                    onChange={(ev) => {
                      if (!bridge) return;
                      const gm = ev.target.value || null;
                      const ui = snapshot.scene?.gameplay?.initial_ui || null;
                      try {
                        bridge.setSceneGameplay(gm || ui ? { game_mode: gm, initial_ui: ui } : null);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  >
                    <option value="">默认 / 无</option>
                    {snapshot.assets
                      .filter((a) => a.kind === "Script" && !a.builtin)
                      .map((a) => (
                        <option key={a.uid} value={a.uid}>
                          {a.packagePath}
                        </option>
                      ))}
                  </select>
                </div>
                <div className="field-grid">
                  <span className="field-label">初始 UI 布局</span>
                  <select
                    id="ins-scene-initial-ui"
                    value={snapshot.scene.gameplay?.initial_ui || ""}
                    onChange={(ev) => {
                      if (!bridge) return;
                      const ui = ev.target.value || null;
                      const gm = snapshot.scene?.gameplay?.game_mode || null;
                      try {
                        bridge.setSceneGameplay(gm || ui ? { game_mode: gm, initial_ui: ui } : null);
                        syncFromBridge();
                      } catch (err) {
                        pushLog((err as Error).message, "error");
                      }
                    }}
                  >
                    <option value="">默认 / 无</option>
                    {snapshot.assets
                      .filter((a) => a.kind === "UiLayout" && !a.builtin)
                      .map((a) => (
                        <option key={a.uid} value={a.uid}>
                          {a.packagePath}
                        </option>
                      ))}
                  </select>
                </div>
              </PropCard>
            )}
            <div id="empty-selection" className="empty-state">
              在左侧场景层级中选择节点，或在底部资源浏览器中选择资产以查看与编辑属性
            </div>
          </>
        )}
        </div>
      </div>
    </div>
  );
};
