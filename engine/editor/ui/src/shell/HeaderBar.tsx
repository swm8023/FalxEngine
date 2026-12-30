import { WindowControls } from "./WindowControls";
import { graphHistory, graphTabUid, hasDrafts, useGraphDocuments } from "@/core/animationDocuments";
import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { ExportDialog } from "@/components/ExportDialog";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { hasVolumeDrafts, refreshVolume, saveWithVolumeDrafts, showVolume, useVolumeDesk } from "@/panels/volume/workspace";
import { useConsoleStore } from "@/core/consoleStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import type { ExportBuildOptions } from "@/core/engineBridge";
import { DEBUG_VIEW_OPTIONS, type DebugViewMode, type ExportPlatform } from "@/core/types";

export const HeaderBar: React.FC = () => {
  const {
    bridge,
    snapshot,
    storageLabel,
    isReadOnly,
    debugViewMode,
    shaderErrors,
    setDebugViewMode,
    selectAsset,
    syncFromBridge,
    resetForRescan,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      snapshot: s.snapshot,
      storageLabel: s.storageLabel,
      isReadOnly: s.isReadOnly,
      debugViewMode: s.debugViewMode,
      shaderErrors: s.shaderErrors,
      setDebugViewMode: s.setDebugViewMode,
      selectAsset: s.selectAsset,
      syncFromBridge: s.syncFromBridge,
      resetForRescan: s.resetForRescan,
    }))
  );
  const {
    focusMode,
    leftOpen,
    rightOpen,
    bottomOpen,
    setFocusMode,
    setRegionOpen,
    applyPreset,
    resetLayout,
  } = useWorkbenchStore();
  const pushLog = useConsoleStore((s) => s.push);
  const graphUid = useEditorStore(s => graphTabUid(s.activeTabId));
  const graph = useGraphDocuments(docs => docs[graphUid]);
  const drafts = useGraphDocuments(hasDrafts);
  const volumeDrafts = useVolumeDesk(hasVolumeDrafts);
  const dirty = drafts || volumeDrafts || snapshot.dirty;
  const [exportProfiler, setExportProfiler] = useState(false);
  const [exportProfilerPort, setExportProfilerPort] = useState(9100);
  const [exportDialogOpen, setExportDialogOpen] = useState(false);

  const runSave = async () => {
    if (!bridge) return;
    if (isReadOnly) {
      pushLog("当前工程后端处于只读模式 (--read-only)，无法保存", "warn");
      return;
    }
    try {
      await saveWithVolumeDrafts(bridge);
      syncFromBridge();
      pushLog("工程已保存", "info");
    } catch (err) {
      if ((err as Error).name !== "AbortError") {
        pushLog((err as Error).message, "error");
      }
    }
  };

  const runRescan = async () => {
    if (!bridge) return;
    if (volumeDrafts) {
      showVolume("profile");
      pushLog("请先保存或丢弃 Volume 草稿，再重新扫描工程", "warn");
      return;
    }
    if (drafts) {
      pushLog("请先保存动画图或关闭草稿，再重新扫描工程", "warn");
      return;
    }
    try {
      await bridge.rescanProject();
      thumbnailPipeline.resetForProject();
      resetForRescan();
      pushLog("已重新扫描工程目录并刷新资产库", "info");
    } catch (err) {
      pushLog(`重新扫描失败: ${(err as Error).message}`, "error");
    }
  };

  const runExport = async (platform: ExportPlatform, override?: ExportBuildOptions) => {
    if (!bridge) return;
    const opts: ExportBuildOptions = override ?? {
      profiler: exportProfiler,
      profilerPort: Math.max(1024, Math.min(65535, Math.floor(exportProfilerPort || 9100))),
    };
    try {
      await bridge.exportTarget(platform, opts);
    } catch (err) {
      pushLog(`导出失败 · ${(err as Error).message}`, "error");
      if (override) throw err;
    }
  };

  const runUndo = () => {
    if (graphUid) return graphHistory(graphUid, "undo");
    if (!bridge) return;
    try {
      bridge.undo();
      syncFromBridge();
      refreshVolume();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const runRedo = () => {
    if (graphUid) return graphHistory(graphUid, "redo");
    if (!bridge) return;
    try {
      bridge.redo();
      syncFromBridge();
      refreshVolume();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  return (
    <header className="header-bar">
      <div className="brand">
        <div className="brand-mark">
          <Icon name="brand" size="sm" />
        </div>
        FALX <span>EDITOR</span>
      </div>

      <div className="menu-group">
        <Dropdown
          triggerId="menu-project-btn"
          triggerContent={
            <>
              工程 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[
            {
              id: "menu-save-project",
              label: isReadOnly ? "保存工程（只读已禁用）" : "保存工程",
              shortcut: "Ctrl+S",
              disabled: isReadOnly,
              onClick: () => void runSave(),
            },
            {
              id: "menu-rescan-project",
              label: "重新扫描工程",
              onClick: () => void runRescan(),
            },
            { divider: true },
            {
              id: "download-zip",
              label: "下载工程 ZIP",
              onClick: () => {
                if (!bridge) return;
                try {
                  bridge.downloadZip();
                  pushLog("已开始下载工程 ZIP 归档", "info");
                } catch (err) {
                  pushLog((err as Error).message, "error");
                }
              },
            },
          ]}
        />

        <Dropdown
          triggerId="menu-export-btn"
          menuClassName="export-popup-menu"
          triggerContent={
            <>
              导出{exportProfiler && <span className="export-profiler-label">(Profiler)</span>} <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[
            { id: "export-open-dialog", label: "云包与高级配置…", onClick: () => setExportDialogOpen(true) },
            { divider: true },
            { section: "快速导出完整包" },
            { id: "export-web", label: "导出 Web (独立服务端 + fpak ZIP)", onClick: () => void runExport("web") },
            { id: "export-dx12", label: "导出 Windows DX12", onClick: () => void runExport("dx12") },
            { id: "export-vulkan", label: "导出 PC Vulkan", onClick: () => void runExport("vulkan") },
            { id: "export-android", label: "导出 Android APK", onClick: () => void runExport("android") },
            { divider: true },
            { section: "性能分析选项" },
            {
              id: "export-profiler-inline",
              custom: (
                <div className="export-menu-profiler">
                  <label className="export-menu-check">
                    <input
                      id="export-profiler-checkbox"
                      type="checkbox"
                      checked={exportProfiler}
                      onChange={(ev) => setExportProfiler(ev.target.checked)}
                    />
                    <span>启用 Profiler（默认关闭）</span>
                  </label>
                  {exportProfiler && (
                    <>
                      <div className="export-menu-port">
                        <span>监听端口</span>
                        <input
                          id="export-profiler-port"
                          type="number"
                          min={1024}
                          max={65535}
                          value={exportProfilerPort}
                          onChange={(ev) => {
                            const n = Number(ev.target.value);
                            if (Number.isFinite(n)) setExportProfilerPort(n);
                          }}
                        />
                      </div>
                      <div id="export-profiler-warning" className="export-risk-warning compact">
                        局域网明文监听、无需密钥或配对，可访问端口的主机均可调试，勿用于公开发布。
                      </div>
                    </>
                  )}
                </div>
              ),
            },
          ]}
        />

        <Dropdown
          triggerId="menu-settings-btn"
          triggerContent={
            <>
              项目设置 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[{
            id: "render-settings",
            label: "渲染",
            onClick: () => useWorkbenchStore.setState({
              focusMode: false, rightOpen: true, rightPanel: "render-settings", bottomMaximized: false,
            }),
          }, {
            id: "texture-settings",
            label: "贴图压缩",
            onClick: () => useWorkbenchStore.setState({
              focusMode: false, rightOpen: true, rightPanel: "texture-settings", bottomMaximized: false,
            }),
          }]}
        />

        <Dropdown
          triggerId="menu-view-btn"
          triggerContent={
            <>
              视图与布局 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[
            { section: "Volume" },
            { label: "Profile 编辑器", onClick: () => showVolume("profile") },
            { label: "TOD 时间轴", onClick: () => showVolume("timeline") },
            { label: "Volume Debugger", onClick: () => showVolume("debug") },
            { section: "工作区布局预设" },
            { id: "preset-default", label: "默认四区工作台", onClick: () => applyPreset("default") },
            { id: "preset-focus", label: "视口专注模式 (隐藏四周)", onClick: () => applyPreset("focus") },
            { id: "preset-asset", label: "宽屏资产浏览模式", onClick: () => applyPreset("asset") },
            { divider: true },
            {
              id: "toggle-left-dock",
              label: `${leftOpen ? "✓ " : ""}显示左侧停靠区`,
              onClick: () => setRegionOpen("left", !leftOpen),
            },
            {
              id: "toggle-right-dock",
              label: `${rightOpen ? "✓ " : ""}显示右侧停靠区`,
              onClick: () => setRegionOpen("right", !rightOpen),
            },
            {
              id: "toggle-bottom-dock",
              label: `${bottomOpen ? "✓ " : ""}显示底部停靠区`,
              onClick: () => setRegionOpen("bottom", !bottomOpen),
            },
            { divider: true },
            { id: "reset-layout", label: "重置默认布局与尺寸", onClick: () => resetLayout() },
          ]}
        />
      </div>

      <div className="header-spacer" />

      <div className="project-pill" title="当前后端托管的单项目工程状态">
        <span className={`save-dot${dirty ? " dirty" : ""}`} />
        <strong id="project-name">{snapshot.name}</strong>
        <span id="saved-state" className="pill-meta">
          {isReadOnly ? "只读" : dirty ? "未保存" : "已保存"}
        </span>
        <span className="pill-sep" />
        <span id="storage-name" className="pill-meta">
          {storageLabel}
        </span>
      </div>

      <div className="header-spacer" />

      <div className="header-actions">
        {Object.keys(shaderErrors).length > 0 && (() => {
          const entries = Object.values(shaderErrors);
          const first = entries[0];
          return (
            <button
              id="shader-error-badge"
              type="button"
              className="btn danger xs"
              title={`${first.diagnostic.file}:${first.diagnostic.line}:${first.diagnostic.column} — ${first.diagnostic.message}`}
              onClick={() => {
                selectAsset(first.uid);
                useWorkbenchStore.setState({ focusMode: false, rightOpen: true });
              }}
            >
              <Icon name="code" size="sm" />
              <span>Shader 错误 ({entries.length})</span>
            </button>
          );
        })()}
        <select
          id="viewport-debug-view"
          aria-label="GBuffer / 材质调试视图"
          title="切换视口 GBuffer / 材质属性调试视图"
          value={debugViewMode}
          onChange={(ev) => setDebugViewMode(ev.target.value as DebugViewMode)}
          style={{ height: 24, fontSize: 11.5, maxWidth: 148 }}
        >
          {DEBUG_VIEW_OPTIONS.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>
        <div className="v-sep" />
        <button
          id="save-project"
          aria-label="保存工程"
          type="button"
          className="btn"
          title={isReadOnly ? "只读模式已禁用保存" : "保存工程 (Ctrl+S)"}
          disabled={isReadOnly}
          onClick={() => void runSave()}
        >
          <Icon name="save" size="sm" />
          <span>保存</span>
        </button>
        <div className="v-sep" />
        <button
          id="undo"
          type="button"
          className="btn ghost icon-only"
          title="撤销 (Ctrl+Z)"
          disabled={graph ? !graph.undo.length : !snapshot.undo}
          onClick={runUndo}
        >
          <Icon name="undo" />
        </button>
        <button
          id="redo"
          type="button"
          className="btn ghost icon-only"
          title="重做 (Ctrl+Y)"
          disabled={graph ? !graph.redo.length : !snapshot.redo}
          onClick={runRedo}
        >
          <Icon name="redo" />
        </button>
        <div className="v-sep" />
        <button
          id="btn-focus-mode"
          aria-label="专注视口"
          type="button"
          className={`btn ghost${focusMode ? " active" : ""}`}
          title="视口专注模式 (隐藏四周面板)"
          onClick={() => setFocusMode(!focusMode)}
        >
          <Icon name="focus" size="sm" />
          <span>专注视口</span>
        </button>
      </div>

      <WindowControls />
      <ExportDialog
        open={exportDialogOpen}
        profilerEnabled={exportProfiler}
        profilerPort={exportProfilerPort}
        onChangeProfilerEnabled={setExportProfiler}
        onChangeProfilerPort={setExportProfilerPort}
        onClose={() => setExportDialogOpen(false)}
        onExport={(platform, opts) => runExport(platform, opts)}
      />
    </header>
  );
};
