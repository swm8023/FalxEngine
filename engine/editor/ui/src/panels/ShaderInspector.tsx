import React, { useEffect, useState } from "react";
import { Icon } from "@/components/Icon";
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
        <div className="ins-hero-icon" style={{ color: "#fb923c" }}>
          <Icon name="code" />
        </div>
        <div className="ins-hero-main">
          <strong>{entry?.name || asset?.packagePath.split("/").at(-1) || "Shader 2.0"}</strong>
          <span className="ins-hero-sub">{asset?.sourceFile || entry?.path || uid}</span>
        </div>
      </div>

      <div style={{ display: "flex", gap: 6, marginBottom: 8 }}>
        <button
          id="shader-compile-one"
          type="button"
          className="btn primary xs"
          disabled={compiling}
          onClick={handleCompileOne}
        >
          {compiling ? "编译中…" : "增量热编译此 Shader"}
        </button>
      </div>

      {compileError && (
        <div
          id="shader-compile-error"
          role="alert"
          style={{
            marginBottom: 8,
            padding: "8px 10px",
            borderRadius: 6,
            background: "rgba(239, 68, 68, 0.14)",
            border: "1px solid rgba(239, 68, 68, 0.45)",
            fontSize: 11.5,
          }}
        >
          <strong>编译失败（已安全回退 DefaultMaterial）</strong>
          <div style={{ fontFamily: "var(--font-mono)", marginTop: 4 }}>
            {compileError.diagnostic.file}:{compileError.diagnostic.line}:{compileError.diagnostic.column}
          </div>
          <pre style={{ whiteSpace: "pre-wrap", margin: "4px 0 0", fontSize: 11 }}>
            {compileError.diagnostic.message}
          </pre>
        </div>
      )}

      {entry && (
        <>
          <div className="prop-card">
            <div className="prop-card-head">
              <span className="prop-card-title">Shader 反射概览</span>
              <span className="prop-card-badge">{entry.shading_model}</span>
            </div>
            <div className="prop-card-body">
              <div className="field-grid">
                <span className="field-label">渲染域 (Domain)</span>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                  {entry.domain ?? "surface"}
                  {entry.hidden ? " · hidden" : ""}
                </span>
              </div>
              <div className="field-grid">
                <span className="field-label">分类 (Category)</span>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                  {entry.category || "—"}
                </span>
              </div>
              <div className="field-grid">
                <span className="field-label">MaterialHeap 步长</span>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                  {entry.layout.stride_bytes} B ({entry.layout.params.length} 参数)
                </span>
              </div>
              <div className="field-grid">
                <span className="field-label">贴图 / 采样器</span>
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                  {entry.layout.textures.length} 贴图 · {entry.layout.samplers.length} 自定义采样器
                </span>
              </div>
              {info?.audit && (
                <div className="field-grid">
                  <span className="field-label">变体 / Blake3 去重</span>
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                    {info.audit.total_variants} 变体 · {info.audit.unique_blobs}/{info.audit.raw_stages} Blobs (
                    {(info.audit.dedup_ratio * 100).toFixed(1)}% 去重)
                  </span>
                </div>
              )}
            </div>
          </div>

          <div className="prop-card">
            <div className="prop-card-head">
              <span className="prop-card-title">Pass 自动推导作用域</span>
              <span className="prop-card-badge">{Object.keys(entry.inferred_pass_keywords).length} Passes</span>
            </div>
            <div className="prop-card-body">
              {Object.entries(entry.inferred_pass_keywords).map(([pass, kws]) => (
                <div key={pass} className="field-grid">
                  <span className="field-label">{pass}</span>
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 10.5 }}>
                    {kws.length > 0 ? kws.join(", ") : "(无关键字 · 零冗余变体)"}
                  </span>
                </div>
              ))}
            </div>
          </div>
        </>
      )}
    </>
  );
};
