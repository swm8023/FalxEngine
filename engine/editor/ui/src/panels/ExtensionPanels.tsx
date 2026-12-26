import React from "react";
import { Icon } from "@/components/Icon";
import { useEditorStore } from "@/core/editorStore";
import { useStreamProgressStore } from "@/core/streamProgressStore";
import { countEffects } from "@/core/postProcess";
import { LIGHTING_PATH_OPTIONS } from "@/core/types";
import { useWorkbenchStore } from "@/core/workbenchStore";

export const WorldSettingsPanel: React.FC = () => {
  const snapshot = useEditorStore((s) => s.snapshot);
  const storageLabel = useEditorStore((s) => s.storageLabel);
  const setRegionOpen = useWorkbenchStore((s) => s.setRegionOpen);

  const lightingOption =
    LIGHTING_PATH_OPTIONS.find((opt) => opt.value === snapshot.lightingPath) ??
    LIGHTING_PATH_OPTIONS[0];
  const opaqueStage =
    snapshot.lightingPath === "deferred" || snapshot.lightingPath === "deferred_primary"
      ? "GBuffer (4x32-bit) + DeferredLightingPass (R11G11B10F / RGBA16F)"
      : snapshot.lightingPath === "tiled_forward"
        ? "TiledForwardOpaquePass (16x16 LightGrid)"
        : "ForwardOpaquePass (R11G11B10F / RGBA16F)";

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="panel-header">
        <div className="panel-title">世界与工程概览</div>
        <div className="panel-header-spacer" />
        <button
          type="button"
          className="btn ghost xs icon-only"
          title="收起左侧面板"
          onClick={() => setRegionOpen("left", false)}
        >
          <Icon name="chevronLeft" size="sm" />
        </button>
      </div>
      <div className="inspector-scroll">
        <div className="prop-card">
          <div className="prop-card-head">
            <span className="prop-card-title">工程信息</span>
          </div>
          <div className="prop-card-body">
            <div className="field-grid">
              <span className="field-label">工程名称</span>
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>{snapshot.name}</span>
            </div>
            <div className="field-grid">
              <span className="field-label">存储来源</span>
              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>{storageLabel}</span>
            </div>
            <div className="field-grid">
              <span className="field-label">已索引资产</span>
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                {snapshot.assets.filter((a) => !a.builtin).length}
              </span>
            </div>
            <div className="field-grid">
              <span className="field-label">活动实体数</span>
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                {snapshot.scene?.entities.length ?? 0}
              </span>
            </div>
          </div>
        </div>
        <div className="prop-card">
          <div className="prop-card-head">
            <span className="prop-card-title">渲染管线</span>
            <span className="prop-card-badge">{snapshot.lightingPath}</span>
          </div>
          <div className="prop-card-body" style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.6 }}>
            <div>路径：{lightingOption.label}</div>
            <div>1. ShadowMapPass (Depth32Float)</div>
            <div>2. {opaqueStage}</div>
            <div>3. SkyboxPass (IBL Cubemap)</div>
            <div>4. 色调映射与输出</div>
            <div>后处理已配置 {countEffects(snapshot.postProcess)} 项{snapshot.postProcessBypass ? " · 预览旁路中" : ""}</div>
          </div>
        </div>
      </div>
    </div>
  );
};

export const RenderDiagnosticsPanel: React.FC = () => {
  const backendLabel = useEditorStore((s) => s.backendLabel);
  const pendingWritesCount = useEditorStore((s) => s.snapshot.pendingWrites.length);
  const streamProgress = useStreamProgressStore((s) => s.progress);
  const setRegionOpen = useWorkbenchStore((s) => s.setRegionOpen);

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="panel-header">
        <div className="panel-title">渲染与缓存诊断</div>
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
      <div className="inspector-scroll">
        <div className="metric-grid">
          <div className="metric-tile">
            <div className="metric-k">RHI Backend</div>
            <div className="metric-v" style={{ fontSize: 11.5, color: "var(--ok)" }}>
              {backendLabel}
            </div>
          </div>
          <div className="metric-tile">
            <div className="metric-k">待写入变更</div>
            <div className="metric-v">{pendingWritesCount}</div>
          </div>
          <div className="metric-tile">
            <div className="metric-k">异步流式已加载</div>
            <div className="metric-v">{streamProgress.loaded}</div>
          </div>
          <div className="metric-tile">
            <div className="metric-k">流式队列剩余</div>
            <div className="metric-v">{streamProgress.queued + streamProgress.loading}</div>
          </div>
        </div>
        <div className="prop-card">
          <div className="prop-card-head">
            <span className="prop-card-title">派生目录约定 (.falx/)</span>
          </div>
          <div className="prop-card-body" style={{ fontFamily: "var(--font-mono)", fontSize: 10.5, color: "var(--text-secondary)" }}>
            <div>.falx/registry.json</div>
            <div>.falx/cache/&lt;platform&gt;/&lt;uid&gt;.fcook</div>
            <div>.falx/cache/&lt;platform&gt;/index.json</div>
            <div>.falx/thumbnails/&lt;uid&gt;.png</div>
          </div>
        </div>
      </div>
    </div>
  );
};
