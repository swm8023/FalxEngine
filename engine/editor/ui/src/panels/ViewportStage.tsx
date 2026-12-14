import React, { useEffect, useRef, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { countEffects } from "@/core/postProcess";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { PreviewViews } from "./PreviewViews";
import { NavigationSettings } from "./NavigationSettings";
import { useViewState } from "@/core/navigation";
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
    loadingProject,
    projectEpoch,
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
  const navigating = useViewState(s => s.flying);
  const sceneNavigation = ready && !isMock && activeTab.kind === "scene";
  const viewsRef = useRef<{ reset: () => void }>(null);
  const [renderScale, setRenderScale] = useState("auto");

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
          {sceneNavigation && <NavigationSettings onReset={() => viewsRef.current?.reset()} />}
          {!isMock && activeTab.kind !== "texture" && (
            <select id="viewport-scale" value={renderScale} aria-label="视口渲染比例"
              title="自动采用项目推荐精度。更高比例会增加显存占用和渲染时间。"
              onChange={e => setRenderScale(e.target.value)}>
              <option value="auto">画质 · 自动</option>
              <option value="1">原生 100%</option>
              <option value="1.5">超采样 150%</option>
              <option value="2">超采样 200%</option>
            </select>
          )}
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
          <canvas id="viewport" tabIndex={-1} ref={canvasRef} className="viewport-canvas"
            data-flying={navigating} data-scene={sceneNavigation}
            data-render-scale={renderScale} aria-label="场景视口" />
          <div id="loading" className="loading-overlay" role="status" hidden={ready && !bootError && !loadingProject}>
            {bootError ? `初始化失败: ${bootError}` : loadingProject || "正在初始化 WebGPU…"}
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
            {bridge && ready && activeTab.kind === "scene" && (
              <PreviewViews key={projectEpoch + ":" + snapshot.activeScene} ref={viewsRef} bridge={bridge}
                scene={snapshot.activeScene} canvasRef={canvasRef} />
            )}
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
            <span>{sceneNavigation
              ? navigating ? "WASD 移动 · Q/E 升降 · Shift 加速 · 滚轮调速 · Esc 取消"
                : "右键 + WASD 漫游 · Alt + 左键环绕 · 中键平移 · F 聚焦"
              : "拖动旋转视角 · 滚轮缩放 · 双击资源打开独立标签页"}</span>
          </div>
        </div>

        {activeTab.kind === "texture" && <TextureEditorView uid={activeTab.uid} />}
      </div>
    </>
  );
};
