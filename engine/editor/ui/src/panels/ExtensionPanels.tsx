import React from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useStreamProgressStore } from "@/core/streamProgressStore";
import { countEffects } from "@/core/postProcess";
import { LIGHTING_PATH_OPTIONS } from "@/core/types";
import { useWorkbenchStore } from "@/core/workbenchStore";

export const WorldSettingsPanel: React.FC<{ embedded?: boolean }> = ({ embedded = false }) => {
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
    <div className="inspector-root">
      {!embedded && (
        <div className="panel-header">
          <div className="panel-title">世界与工程概览</div>
          <div className="panel-header-spacer" />
          <Button
            variant="ghost"
            size="sm"
            iconOnly
            title="收起左侧面板"
            onClick={() => setRegionOpen("left", false)}
          >
            <Icon name="chevronLeft" size="sm" />
          </Button>
        </div>
      )}
      {embedded && (
        <div className="ps-subhead">
          <div>
            <div className="ps-subhead-title">世界与工程概览</div>
            <div className="ps-subhead-desc">查看当前工程元数据、资产统计与管线阶段摘要。</div>
          </div>
        </div>
      )}
      <div className="inspector-scroll">
        <ComponentCard title="工程信息" icon="folder" accentColor="var(--accent-hover)">
          <PropertyRow label="工程名称">
            <span className="ins-kv-mono">{snapshot.name}</span>
          </PropertyRow>
          <PropertyRow label="存储来源">
            <span className="ins-kv-muted">{storageLabel}</span>
          </PropertyRow>
          <PropertyRow label="已索引资产">
            <span className="ins-kv-mono">{snapshot.assets.filter((a) => !a.builtin).length}</span>
          </PropertyRow>
          <PropertyRow label="活动实体数">
            <span className="ins-kv-mono">{snapshot.scene?.entities.length ?? 0}</span>
          </PropertyRow>
        </ComponentCard>

        <ComponentCard
          title="渲染管线"
          icon="sliders"
          accentColor="var(--info-text)"
          badge={snapshot.lightingPath}
        >
          <div className="model-note">
            <div>路径：{lightingOption.label}</div>
            <div>1. ShadowMapPass (Depth32Float)</div>
            <div>2. {opaqueStage}</div>
            <div>3. SkyboxPass (IBL Cubemap)</div>
            <div>4. 色调映射与输出</div>
            <div>
              后处理已配置 {countEffects(snapshot.postProcess)} 项
              {snapshot.postProcessBypass ? " · 预览旁路中" : ""}
            </div>
          </div>
        </ComponentCard>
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
    <div className="inspector-root">
      <div className="panel-header">
        <div className="panel-title">渲染与缓存诊断</div>
        <div className="panel-header-spacer" />
        <Button
          variant="ghost"
          size="sm"
          iconOnly
          title="收起右侧面板"
          onClick={() => setRegionOpen("right", false)}
        >
          <Icon name="chevronRight" size="sm" />
        </Button>
      </div>
      <div className="inspector-scroll">
        <div className="metric-grid">
          <div className="metric-tile">
            <div className="metric-k">RHI Backend</div>
            <div className="metric-v" style={{ fontSize: 11.5, color: "var(--ok-text)" }}>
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

        <ComponentCard title="派生目录约定 (.falx/)" icon="folder" accentColor="var(--text-secondary)">
          <div className="ins-kv-muted">
            <div>.falx/registry.json</div>
            <div>.falx/cache/&lt;platform&gt;/&lt;uid&gt;.fcook</div>
            <div>.falx/cache/&lt;platform&gt;/index.json</div>
            <div>.falx/thumbnails/&lt;uid&gt;.png</div>
          </div>
        </ComponentCard>
      </div>
    </div>
  );
};
