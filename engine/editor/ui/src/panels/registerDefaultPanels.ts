import { panelRegistry } from "@/core/panelRegistry";
import { registerDefaultPropertyWidgets } from "@/components/properties/registerDefaultWidgets";
import { registerBuiltinCustomizations } from "./inspector/registerBuiltinCustomizations";
import { HierarchyPanel } from "./HierarchyPanel";
import { ContentBrowserPanel } from "./ContentBrowserPanel";
import { InspectorPanel } from "./InspectorPanel";
import { RenderSettingsPanel } from "./RenderSettingsPanel";
import { TextureSettingsPanel } from "./TextureSettingsPanel";
import { ConsolePanel } from "./ConsolePanel";
import { RenderDiagnosticsPanel, WorldSettingsPanel } from "./ExtensionPanels";
import { RenderGraphPanel } from "./renderGraph/RenderGraphPanel";
import { ProfilerPanel } from "./profiler/ProfilerPanel";
import { ProfilerSidebarPanel } from "./profiler/ProfilerSidebarPanel";
import { EcsMonitorPanel } from "./EcsMonitorPanel";
import { StreamingPanel } from "./StreamingPanel";
import { VolumePanel } from "./volume/VolumePanel";

let registered = false;

export function registerDefaultPanels(): void {
  if (registered) return;
  registered = true;
  registerDefaultPropertyWidgets();
  registerBuiltinCustomizations();

  panelRegistry.register({
    id: "hierarchy",
    region: "left",
    title: "场景层级",
    icon: "hierarchy",
    order: 10,
    render: HierarchyPanel,
  });

  panelRegistry.register({
    id: "world-settings",
    region: "left",
    title: "世界与工程概览",
    icon: "globe",
    order: 20,
    render: WorldSettingsPanel,
  });

  panelRegistry.register({
    id: "inspector",
    region: "right",
    title: "属性检查器",
    icon: "sliders",
    order: 10,
    render: InspectorPanel,
  });

  panelRegistry.register({
    id: "render-settings",
    region: "right",
    title: "项目设置 · 渲染",
    icon: "camera",
    order: 15,
    render: RenderSettingsPanel,
    railHidden: true,
  });

  panelRegistry.register({
    id: "texture-settings",
    region: "right",
    title: "项目设置 · 贴图压缩",
    icon: "layers",
    order: 16,
    render: TextureSettingsPanel,
    railHidden: true,
  });

  panelRegistry.register({
    id: "render-diag",
    region: "right",
    title: "渲染与缓存诊断",
    icon: "chart",
    order: 20,
    render: RenderDiagnosticsPanel,
  });

  panelRegistry.register({
    id: "profiler-details",
    region: "right",
    title: "Profiler 详情",
    icon: "gauge",
    order: 25,
    render: ProfilerSidebarPanel,
  });

  panelRegistry.register({
    id: "browser",
    region: "bottom",
    title: "资源浏览器",
    icon: "folder",
    order: 10,
    render: ContentBrowserPanel,
  });

  panelRegistry.register({
    id: "volume",
    region: "bottom",
    title: "Volume",
    icon: "layers",
    order: 15,
    render: VolumePanel,
  });

  panelRegistry.register({
    id: "console",
    region: "bottom",
    title: "控制台日志",
    icon: "terminal",
    order: 20,
    render: ConsolePanel,
  });

  panelRegistry.register({
    id: "render-graph",
    region: "bottom",
    title: "RenderGraph",
    icon: "activity",
    order: 30,
    render: RenderGraphPanel,
  });

  panelRegistry.register({
    id: "profiler",
    region: "bottom",
    title: "Profiler",
    icon: "gauge",
    order: 35,
    render: ProfilerPanel,
  });

  panelRegistry.register({
    id: "ecs-monitor",
    region: "bottom",
    title: "ECS Monitor",
    icon: "cube",
    order: 40,
    render: EcsMonitorPanel,
  });

  panelRegistry.register({
    id: "streaming",
    region: "bottom",
    title: "流送与资源",
    icon: "globe",
    order: 45,
    render: StreamingPanel,
  });
}
