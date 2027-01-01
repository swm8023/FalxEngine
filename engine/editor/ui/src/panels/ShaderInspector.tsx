import React, { useEffect, useState } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Badge, Banner, Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { diagnosticItems } from "@/core/materialSchema";
import type { ShaderInspectionPayload, VariantValue } from "@/core/types";

function formatKeywords(values: Record<string, VariantValue>): string {
  const entries = Object.entries(values);
  if (entries.length === 0) return "(默认)";
  return entries.map(([k, v]) => `${k}=${String(v)}`).join(", ");
}

export const ShaderInspector: React.FC<{ uid: string }> = ({ uid }) => {
  const { bridge, snapshot, shaderSchemas, shaderErrors, refreshShaderSchemas, openAssetTab } =
    useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [info, setInfo] = useState<ShaderInspectionPayload | null>(null);
  const [compiling, setCompiling] = useState(false);

  const asset = snapshot.assets.find((a) => a.uid === uid);
  const liveSchema = shaderSchemas.shaders.find((s) => s.uid === uid) ?? null;
  const compileError = shaderErrors[uid];

  const loadInspection = () => {
    if (!bridge) return;
    void bridge
      .inspectShader(uid)
      .then((res) => setInfo(res))
      .catch(() => {
        // Structured diagnostic is already recorded in editorStore.shaderErrors.
      });
  };

  useEffect(() => {
    loadInspection();
  }, [bridge, uid]);

  const handleCompileOne = () => {
    if (!bridge || compiling) return;
    setCompiling(true);
    void bridge
      .compileSingleShader(uid)
      .then((res) => {
        if (res.ok) {
          refreshShaderSchemas();
          loadInspection();
        }
      })
      .catch((err) => pushLog((err as Error).message, "error"))
      .finally(() => setCompiling(false));
  };

  const entry = info ?? liveSchema;
  const variants = info?.variants ?? liveSchema?.variants ?? [];
  const auditPasses = info?.audit?.passes ?? [];
  const referencingMaterials = info?.referencing_materials ?? [];
  const customDataFields = entry?.ui_schema?.custom_data ?? [];
  const errors = compileError ? diagnosticItems(compileError.diagnostic) : [];

  return (
    <>
      <div className="ins-hero">
        <div className="ins-hero-icon" style={{ color: "var(--kind-shader)" }}>
          <Icon name="code" />
        </div>
        <div className="ins-hero-main">
          <strong>{entry?.name || asset?.packagePath.split("/").at(-1) || "Shader 2.0"}</strong>
          <span className="ins-hero-sub">{asset?.sourceFile || entry?.path || uid}</span>
        </div>
        <div className="ins-hero-actions">
          <Button
            id="shader-compile-one"
            variant="primary"
            size="sm"
            disabled={compiling}
            onClick={handleCompileOne}
          >
            {compiling ? "编译中…" : "增量热编译"}
          </Button>
        </div>
      </div>

      {compileError && (
        <Banner id="shader-compile-error" tone="error">
          <div style={{ width: "100%" }}>
            <strong>
              编译失败（已安全回退 DefaultMaterial · 共 {errors.length} 条诊断）
            </strong>
            {errors.map((err, idx) => (
              <div
                key={idx}
                style={{
                  marginTop: idx === 0 ? 4 : 8,
                  paddingTop: idx === 0 ? 0 : 6,
                  borderTop: idx === 0 ? undefined : "1px solid rgba(255,255,255,0.12)",
                }}
              >
                <div className="ins-kv-mono">
                  #{idx + 1} · {err.file}:{err.line}:{err.column}
                </div>
                <pre
                  style={{
                    whiteSpace: "pre-wrap",
                    margin: "3px 0 0",
                    fontSize: 11,
                    fontFamily: "var(--font-mono)",
                  }}
                >
                  {err.message}
                </pre>
                {err.snippet && (
                  <pre
                    style={{
                      whiteSpace: "pre",
                      margin: "4px 0 0",
                      padding: "4px 6px",
                      background: "rgba(0,0,0,0.28)",
                      borderRadius: 4,
                      fontSize: 10.5,
                      fontFamily: "var(--font-mono)",
                      overflowX: "auto",
                    }}
                  >
                    {err.snippet}
                  </pre>
                )}
              </div>
            ))}
          </div>
        </Banner>
      )}

      {entry && (
        <>
          <ComponentCard
            title="Shader 反射概览"
            icon="sparkles"
            accentColor="var(--kind-shader)"
            badge={entry.domain === "post_process" ? entry.post_stage ?? "post" : entry.shading_model}
          >
            <PropertyRow label="渲染域">
              <span className="ins-kv-mono">
                {entry.domain ?? "surface"}
                {entry.hidden ? " · hidden" : ""}
                {entry.domain === "post_process"
                  ? ` · ${entry.post_stage ?? "before_tonemap"} #${entry.post_order ?? 100}`
                  : ""}
              </span>
            </PropertyRow>
            <PropertyRow label="分类">
              <span className="ins-kv-mono">{entry.category || "—"}</span>
            </PropertyRow>
            <PropertyRow label="MaterialHeap">
              <span className="ins-kv-mono">
                {entry.layout.stride_bytes} B ({Math.ceil(entry.layout.stride_bytes / 16)} qwords · {entry.layout.params.length} 参数)
              </span>
            </PropertyRow>
            <PropertyRow label="贴图 / 采样器">
              <span className="ins-kv-mono">
                {entry.layout.textures.length} 贴图 · {entry.layout.samplers.length} 自定义采样器
              </span>
            </PropertyRow>
            {customDataFields.length > 0 && (
              <PropertyRow label="@custom_data">
                <span className="ins-kv-mono">
                  {customDataFields.map((f) => `${f.name}@slot${f.slot}.${f.components}`).join(", ")}
                </span>
              </PropertyRow>
            )}
            {info?.audit && (
              <PropertyRow label="变体去重">
                <span className="ins-kv-mono">
                  {info.audit.total_variants} 变体 · {info.audit.unique_blobs}/{info.audit.raw_stages} Blobs (
                  {(info.audit.dedup_ratio * 100).toFixed(1)}%)
                </span>
              </PropertyRow>
            )}
          </ComponentCard>

          <ComponentCard
            title="MaterialHeap 内存布局与 @group(1) 绑定"
            subtitle={`Stride ${entry.layout.stride_bytes} B`}
            icon="layers"
            accentColor="var(--kind-material)"
            badge={`${entry.layout.params.length}P / ${entry.layout.textures.length}T / ${entry.layout.samplers.length}S`}
          >
            {entry.layout.params.length === 0 ? (
              <span className="ins-kv-muted">无标量/向量材质参数（空槽 16 B 对齐）</span>
            ) : (
              <div style={{ display: "grid", gap: 3, fontFamily: "var(--font-mono)", fontSize: 10.5 }}>
                {entry.layout.params.map((p) => (
                  <div
                    key={p.name}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1fr auto auto auto",
                      gap: 8,
                      padding: "2px 4px",
                      borderRadius: 3,
                      background: "rgba(255,255,255,0.03)",
                    }}
                  >
                    <span>{p.name}</span>
                    <span className="ins-kv-muted">{p.ty}</span>
                    <span>+{p.offset} B</span>
                    <span className="ins-kv-muted">{p.size} B (q{Math.floor(p.offset / 16)})</span>
                  </div>
                ))}
              </div>
            )}
            {(entry.layout.textures.length > 0 || entry.layout.samplers.length > 0) && (
              <div style={{ display: "grid", gap: 3, marginTop: 6, fontFamily: "var(--font-mono)", fontSize: 10.5 }}>
                {entry.layout.textures.map((t) => (
                  <div
                    key={`t-${t.name}`}
                    style={{ display: "flex", justifyContent: "space-between", gap: 8, padding: "2px 4px" }}
                  >
                    <span>@b{t.binding} {t.name}</span>
                    <span className="ins-kv-muted">
                      {t.dim.toUpperCase()} · {(t.expected_srgb ?? t.srgb) ? "sRGB" : "Linear"}
                    </span>
                  </div>
                ))}
                {entry.layout.samplers.map((s) => (
                  <div
                    key={`s-${s.name}`}
                    style={{ display: "flex", justifyContent: "space-between", gap: 8, padding: "2px 4px" }}
                  >
                    <span>@b{s.binding} {s.name}</span>
                    <span className="ins-kv-muted">
                      sampler ({s.default_desc.wrap_u}/{s.default_desc.min_filter})
                    </span>
                  </div>
                ))}
              </div>
            )}
          </ComponentCard>

          <ComponentCard
            title="Pass 作用域与回退审计"
            subtitle="Default 复用 vs WPO / AlphaClip"
            icon="activity"
            accentColor="var(--info-text)"
            badge={`${auditPasses.length || Object.keys(entry.inferred_pass_keywords).length} Passes`}
          >
            {auditPasses.length > 0
              ? auditPasses.map((p) => (
                  <div key={`${p.pass}-${p.role}`} className="struct-subbox">
                    <div className="subbox-head">
                      <span className="subbox-title">
                        {p.pass} <span className="ins-kv-muted">({p.role})</span>
                      </span>
                      <div style={{ display: "flex", gap: 4 }}>
                        <Badge>{p.variant_count} 变体</Badge>
                        {p.fallback_default_variants > 0 && (
                          <Badge tone="ok">Default ×{p.fallback_default_variants}</Badge>
                        )}
                        {p.custom_wpo_or_clip_variants > 0 && (
                          <Badge tone="warn">WPO/Clip ×{p.custom_wpo_or_clip_variants}</Badge>
                        )}
                      </div>
                    </div>
                    <div className="subbox-body">
                      <span className="ins-kv-muted" style={{ fontSize: 10.5 }}>
                        作用域关键字：{p.inferred_keywords.length > 0 ? p.inferred_keywords.join(", ") : "(无关键字 · 零冗余变体)"}
                      </span>
                    </div>
                  </div>
                ))
              : Object.entries(entry.inferred_pass_keywords).map(([pass, kws]) => (
                  <PropertyRow key={pass} label={pass}>
                    <span className="ins-kv-muted">
                      {kws.length > 0 ? kws.join(", ") : "(无关键字 · 零冗余变体)"}
                    </span>
                  </PropertyRow>
                ))}
          </ComponentCard>

          <ComponentCard
            title="已编译变体表"
            icon="list"
            accentColor="var(--kind-shader)"
            badge={`${variants.length} 变体`}
            defaultCollapsed={variants.length > 8}
          >
            {variants.length === 0 ? (
              <span className="ins-kv-muted">暂无已编译变体</span>
            ) : (
              <div style={{ display: "grid", gap: 4 }}>
                {variants.map((v) => (
                  <div
                    key={`${v.pass}-${v.role}-${v.variant_key_hash}`}
                    style={{
                      padding: "4px 6px",
                      borderRadius: 4,
                      background: "rgba(255,255,255,0.03)",
                      fontSize: 10.5,
                      display: "grid",
                      gap: 3,
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                      <span className="ins-kv-mono">
                        {v.pass} / {v.role}
                      </span>
                      <span className="ins-kv-muted" style={{ fontFamily: "var(--font-mono)" }}>
                        #{v.variant_key_hash.slice(0, 8)}
                      </span>
                    </div>
                    <div className="ins-kv-muted" style={{ fontFamily: "var(--font-mono)" }}>
                      {formatKeywords(v.values)}
                    </div>
                    <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                      <Badge>{v.capabilities.shading_model}</Badge>
                      {v.capabilities.supports_deferred && <Badge tone="ok">Deferred</Badge>}
                      {v.capabilities.has_wpo && <Badge tone="warn">WPO</Badge>}
                      {v.capabilities.has_alpha_clip && <Badge tone="warn">AlphaClip</Badge>}
                      {v.capabilities.has_pdo && <Badge tone="warn">PDO</Badge>}
                      {v.capabilities.can_fallback_default_shadow_depth && (
                        <Badge tone="ok">DefaultShadow</Badge>
                      )}
                      {v.capabilities.can_fallback_default_velocity && (
                        <Badge tone="ok">DefaultVel</Badge>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </ComponentCard>

          <ComponentCard
            title="反向引用材质"
            icon="link"
            accentColor="var(--kind-material)"
            badge={`${referencingMaterials.length} 材质`}
          >
            {referencingMaterials.length === 0 ? (
              <span className="ins-kv-muted">当前工程中尚无材质引用此着色器</span>
            ) : (
              <div style={{ display: "grid", gap: 4 }}>
                {referencingMaterials.map((m) => {
                  const matAsset = snapshot.assets.find((a) => a.uid === m.uid);
                  return (
                    <div
                      key={m.uid}
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 6,
                        padding: "2px 4px",
                      }}
                    >
                      <span className="ins-kv-mono" title={m.source_file}>
                        {m.package_path}
                      </span>
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={!matAsset}
                        onClick={() => matAsset && openAssetTab(matAsset)}
                      >
                        打开
                      </Button>
                    </div>
                  );
                })}
              </div>
            )}
          </ComponentCard>
        </>
      )}
    </>
  );
};
