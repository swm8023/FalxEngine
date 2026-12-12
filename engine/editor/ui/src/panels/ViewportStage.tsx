import React, { useEffect, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { countEffects } from "@/core/postProcess";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { TextureEditorView } from "./TextureEditorView";
import type { ModelInspection } from "@/core/types";

interface ViewportStageProps {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
}

export const ViewportStage: React.FC<ViewportStageProps> = ({ canvasRef }) => {
  const {
    bridge,
    ready,
    bootError,
    snapshot,
    backendLabel,
    tabs,
    activeTabId,
    materialPreviewShape,
    modelPreviewAnimUid,
    activateTab,
    closeTab,
    setMaterialPreviewShape,
    setModelPreviewAnimUid,
  } = useEditorStore();
  const { focusMode, setFocusMode } = useWorkbenchStore();

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  const [modelInfo, setModelInfo] = useState<ModelInspection | null>(null);

  useEffect(() => {
    if (activeTab.kind !== "model" || !bridge) {
      setModelInfo(null);
      return;
    }
    try {
      setModelInfo(bridge.inspectModel(activeTab.uid));
    } catch {
      setModelInfo(null);
    }
  }, [activeTab.kind, activeTab.uid, bridge]);

  const isMock = bridge?.mode === "mock";

  return (
    <>
      <div className="editor-tabbar">
        <div id="editor-tabs" className="editor-tabs" role="tablist">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              data-tab={tab.id}
              className={`editor-tab tab${tab.id === activeTabId ? " active" : ""}`}
              onClick={() => activateTab(tab.id)}
            >
              <span>{tab.label}</span>
              {tab.id !== "scene" && (
                <span
                  className="tab-close"
                  onClick={(ev) => {
                    ev.stopPropagation();
                    closeTab(tab.id);
                  }}
                >
                  ×
                </span>
              )}
            </button>
          ))}
        </div>
        <div className="tabbar-meta">
          <span id="frame-stats" className={isMock ? "mock-badge" : "live-badge"}>
            {backendLabel}
          </span>
        </div>
      </div>

      <div className="viewport-stage">
        <div
          id="viewport-3d-wrap"
          className="viewport-wrap"
          hidden={activeTab.kind === "texture"}
        >
          <canvas id="viewport" ref={canvasRef} className="viewport-canvas" aria-label="场景视口" />
          <div id="loading" className="loading-overlay" role="status" hidden={ready && !bootError}>
            {bootError ? `初始化失败: ${bootError}` : "正在初始化 WebGPU…"}
          </div>

          <div className="vp-hud-tl">
            {activeTab.kind === "scene" && (
              <>
                <div className="vp-pill">
                  <span>主场景</span>
                  <span className="pill-sep" />
                  <span style={{ color: snapshot.postProcessBypass ? "var(--kind-ibl)" : "var(--text-secondary)" }}>
                    {snapshot.postProcessBypass ? "后处理已旁路"
                      : countEffects(snapshot.postProcess) ? "PBR + 后处理" : "4-Pass PBR"}
                  </span>
                </div>
                <div className="vp-pill" style={{ color: "var(--text-secondary)" }}>
                  实体 {snapshot.scene?.entities.length ?? 0}
                </div>
              </>
            )}

            {activeTab.kind === "model" && (
              <div id="model-editor-bar" style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <div className="vp-pill">
                  <strong style={{ color: "var(--kind-mesh)" }}>模型预览</strong>
                  <span className="pill-sep" />
                  <span>{modelInfo?.package_path || activeTab.packagePath}</span>
                </div>
                {modelInfo && (
                  <div className="vp-pill" style={{ fontFamily: "var(--font-mono)", color: "var(--text-secondary)" }}>
                    顶点 {modelInfo.vertex_count} · 三角面 {modelInfo.triangle_count} · 子资产 {modelInfo.sub_assets.length}
                  </div>
                )}
                {modelInfo && (
                  <select
                    id="me-anim"
                    className="vp-pill"
                    style={{ height: 26, padding: "0 8px" }}
                    value={modelPreviewAnimUid}
                    onChange={(ev) => setModelPreviewAnimUid(ev.target.value)}
                  >
                    <option value="">无动画预览</option>
                    {modelInfo.animations.map(([name, auid, dur]) => (
                      <option key={auid} value={auid}>
                        动画: {name} ({dur.toFixed(1)}s)
                      </option>
                    ))}
                  </select>
                )}
              </div>
            )}

            {activeTab.kind === "material" && (
              <div id="material-editor-bar" style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <div className="vp-pill">
                  <strong style={{ color: "var(--kind-material)" }}>材质预览</strong>
                  <span className="pill-sep" />
                  <span>{activeTab.packagePath}</span>
                </div>
                <button
                  id="mat-shape"
                  type="button"
                  className="btn vp-pill"
                  onClick={() =>
                    setMaterialPreviewShape(materialPreviewShape === "sphere" ? "cube" : "sphere")
                  }
                >
                  几何: {materialPreviewShape === "sphere" ? "球体" : "立方体"}
                </button>
                <div className="vp-pill" style={{ color: "#86efac" }}>
                  右侧编辑实时热更新
                </div>
              </div>
            )}
          </div>

          <div className="vp-hud-tr">
            {focusMode && (
              <button
                id="btn-exit-focus"
                type="button"
                className="btn vp-pill vp-focus-exit"
                onClick={() => setFocusMode(false)}
              >
                退出专注模式 (Esc)
              </button>
            )}
          </div>

          <div className="vp-hud-bl">
            <span>拖动旋转视角 · 滚轮缩放 · 双击资源打开独立标签页</span>
          </div>
        </div>

        {activeTab.kind === "texture" && <TextureEditorView uid={activeTab.uid} />}
      </div>
    </>
  );
};
