import React, { useEffect, useState } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Banner, Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import type { ShaderInspectionPayload } from "@/core/types";

export const ShaderInspector: React.FC<{ uid: string }> = ({ uid }) => {
  const { bridge, snapshot, shaderSchemas, shaderErrors, refreshShaderSchemas } = useEditorStore();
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
          <div>
            <strong>编译失败（已安全回退 DefaultMaterial）</strong>
            <div className="ins-kv-mono" style={{ marginTop: 4 }}>
              {compileError.diagnostic.file}:{compileError.diagnostic.line}:{compileError.diagnostic.column}
            </div>
            <pre style={{ whiteSpace: "pre-wrap", margin: "4px 0 0", fontSize: 11, fontFamily: "var(--font-mono)" }}>
              {compileError.diagnostic.message}
            </pre>
          </div>
        </Banner>
      )}

      {entry && (
        <>
          <ComponentCard
            title="Shader 反射概览"
            icon="sparkles"
            accentColor="var(--kind-shader)"
            badge={entry.shading_model}
          >
            <PropertyRow label="渲染域">
              <span className="ins-kv-mono">
                {entry.domain ?? "surface"}
                {entry.hidden ? " · hidden" : ""}
              </span>
            </PropertyRow>
            <PropertyRow label="分类">
              <span className="ins-kv-mono">{entry.category || "—"}</span>
            </PropertyRow>
            <PropertyRow label="MaterialHeap">
              <span className="ins-kv-mono">
                {entry.layout.stride_bytes} B ({entry.layout.params.length} 参数)
              </span>
            </PropertyRow>
            <PropertyRow label="贴图 / 采样器">
              <span className="ins-kv-mono">
                {entry.layout.textures.length} 贴图 · {entry.layout.samplers.length} 自定义采样器
              </span>
            </PropertyRow>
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
            title="Pass 自动推导作用域"
            icon="layers"
            accentColor="var(--info-text)"
            badge={`${Object.keys(entry.inferred_pass_keywords).length} Passes`}
          >
            {Object.entries(entry.inferred_pass_keywords).map(([pass, kws]) => (
              <PropertyRow key={pass} label={pass}>
                <span className="ins-kv-muted">
                  {kws.length > 0 ? kws.join(", ") : "(无关键字 · 零冗余变体)"}
                </span>
              </PropertyRow>
            ))}
          </ComponentCard>
        </>
      )}
    </>
  );
};
