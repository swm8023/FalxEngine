import { MotionViewport } from "./MotionPreview";
import { sendHost } from "@/core/nativeEngine";
import React, { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { useStreamProgressStore } from "@/core/streamProgressStore";
import { ViewportOverlay } from "./ViewportOverlay";
import { ViewportHud } from "./ViewportHud";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { PreviewViews } from "./PreviewViews";
import { SceneToolbar } from "./SceneToolbar";
import { useViewState } from "@/core/navigation";
import { TextureEditorView } from "./TextureEditorView";
import type { ModelInspection } from "@/core/types";

interface ViewportStageProps {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
}

const ViewportStreamBadge: React.FC<{ ready: boolean }> = ({ ready }) => {
  const streamProgress = useStreamProgressStore((s) => s.progress);
  if (!ready || streamProgress.settled) return null;
  return (
    <div id="viewport-stream-badge" className="vp-pill" style={{ color: "#93c5fd" }}>
      异步流式加载 {streamProgress.loaded} /{" "}
      {streamProgress.loaded + streamProgress.queued + streamProgress.loading}…
    </div>
  );
};

export const ViewportStage: React.FC<ViewportStageProps> = ({ canvasRef }) => {
  const {
    bridge,
    ready,
    bootError,
    projectEpoch,
    snapshot,
    backendLabel,
    tabs,
    activeTabId,
    materialPreviewShape,
    activateTab,
    closeTab,
    setMaterialPreviewShape,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      ready: s.ready,
      bootError: s.bootError,
      projectEpoch: s.projectEpoch,
      snapshot: s.snapshot,
      backendLabel: s.backendLabel,
      tabs: s.tabs,
      activeTabId: s.activeTabId,
      materialPreviewShape: s.materialPreviewShape,
      activateTab: s.activateTab,
      closeTab: s.closeTab,
      setMaterialPreviewShape: s.setMaterialPreviewShape,
    }))
  );
  const { focusMode, setFocusMode } = useWorkbenchStore();

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  const [modelInfo, setModelInfo] = useState<ModelInspection | null>(null);
  const activeButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    activeButton.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeTabId]);

  useEffect(() => {
    if (activeTab.kind !== "model" || !bridge) {
      setModelInfo(null);
      return;
    }
    setModelInfo(null);
    let active = true;
    void bridge
      .inspectModel(activeTab.uid)
      .then((insp) => {
        if (active) setModelInfo(insp);
      })
      .catch(() => {
        if (active) setModelInfo(null);
      });
    return () => {
      active = false;
    };
  }, [activeTab.kind, activeTab.uid, bridge]);

  const isMock = bridge?.mode === "mock";
  const navigating = useViewState(s => s.flying);
  const sceneNavigation = ready && !isMock && activeTab.kind === "scene";
  const viewsRef = useRef<{ reset: () => void }>(null);
  const [renderScale, setRenderScale] = useState("auto");

  const quality = <select id="viewport-scale" value={renderScale} aria-label="视口渲染比例"
              title="自动采用项目推荐精度。更高比例会增加显存占用和渲染时间。"
              onChange={e => setRenderScale(e.target.value)}>
              <option value="auto">画质 · 自动</option>
              <option value="1">原生 100%</option>
              <option value="1.5">超采样 150%</option>
              <option value="2">超采样 200%</option>
            </select>;
  return (
    <>
      <div className="editor-tabbar">
        <div id="editor-tabs" className="editor-tabs" role="tablist">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              ref={tab.id === activeTabId ? activeButton : null}
              title={tab.packagePath || tab.label}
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
          {!sceneNavigation && !isMock && activeTab.kind !== "texture" && quality}
          <span id="frame-stats" title={backendLabel} className={isMock ? "mock-badge" : "live-badge"}>
            {backendLabel}
          </span>
        </div>
      </div>

      {sceneNavigation && bridge && (
        <SceneToolbar canvasRef={canvasRef} quality={quality} reset={() => viewsRef.current?.reset()}>
          <PreviewViews key={projectEpoch + ":" + snapshot.activeScene} ref={viewsRef} bridge={bridge}
            scene={snapshot.activeScene} canvasRef={canvasRef} />
        </SceneToolbar>
      )}
      <div className="viewport-stage">
        <div
          id="viewport-3d-wrap"
          className="viewport-wrap"
          hidden={activeTab.kind === "texture"}
        >
          <canvas id="viewport" tabIndex={-1} ref={canvasRef} className="viewport-canvas"
            data-flying={!!navigating} data-scene={sceneNavigation}
            data-render-scale={renderScale} aria-label="场景视口" />
          {sceneNavigation && bridge && <ViewportOverlay canvasRef={canvasRef} bridge={bridge} />}
          <div id="loading" className="loading-overlay" role="status" hidden={ready && !bootError}>
            {bootError ? `初始化失败: ${bootError}` : bridge?.mode === "native" ? "正在加载原生视口…" : "正在初始化 WebGPU…"}
            {bootError && bridge?.mode === "native" && <>
              <button className="btn" onClick={() => location.reload()}>重试</button>
              {!snapshot.dirty && <button className="btn" onClick={() => sendHost("cancel")}>返回连接页</button>}
            </>}
          </div>

          <div className="vp-hud-tl">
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
                  {snapshot.assets.find((a) => a.uid === activeTab.uid)?.subName ? "内嵌材质 · 只读" : "右侧编辑实时热更新"}
                </div>
              </div>
            )}
          </div>

          <div className="vp-hud-tr vp-focus-controls">
            <ViewportStreamBadge ready={ready} />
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

          {activeTab.kind==="model" && modelInfo?.uid===activeTab.uid && bridge && !isMock &&
            !!(modelInfo.binding_error || modelInfo.info?.skins.length || modelInfo.animations.length || modelInfo.sub_assets.filter(s=>s.kind==="Mesh").length>1) &&
            <MotionViewport key={activeTab.uid} model={modelInfo} bridge={bridge} />}
          <div className="vp-hud-bl">
            <span>{sceneNavigation
              ? navigating ? `WASD 移动 · Q/E 升降 · 滚轮调速 · ${navigating === "held" ? "松开右键退出" : "Esc 退出"}`
                : "按住右键漫游　F 聚焦　G 辅助"
              : "拖动旋转视角 · 滚轮缩放 · 双击资源打开独立标签页"}</span>
          </div>

          {ready && !bootError && activeTab.kind === "scene" && bridge && (
            <ViewportHud
              bridge={bridge}
              projectEpoch={projectEpoch}
              activeScene={snapshot.activeScene}
            />
          )}
        </div>

        {activeTab.kind === "texture" && <TextureEditorView key={projectEpoch + ":" + activeTab.uid} uid={activeTab.uid} />}
      </div>
    </>
  );
};
