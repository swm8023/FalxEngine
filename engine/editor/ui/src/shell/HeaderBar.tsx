import { WindowControls } from "./WindowControls";
import { graphHistory, graphTabUid, hasDrafts, useGraphDocuments } from "@/core/animationDocuments";
import React, { useState } from "react";
import { Icon } from "@/components/Icon";
import { Dropdown, type DropdownEntry } from "@/components/Dropdown";
import { ExportDialog } from "@/components/ExportDialog";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { hasVolumeDrafts, refreshVolume, saveWithVolumeDrafts, showVolume, useVolumeDesk } from "@/panels/volume/workspace";
import { useConsoleStore } from "@/core/consoleStore";
import { commandRegistry } from "@/core/commandRegistry";
import { toast } from "@/core/toastStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import type { ExportBuildOptions } from "@/core/engineBridge";
import type { ExportPlatform } from "@/core/types";

export const HeaderBar: React.FC = () => {
  const {
    bridge,
    snapshot,
    storageLabel,
    isReadOnly,
    shaderErrors,
    playStatus,
    startPlay,
    togglePausePlay,
    stopPlay,
    selectAsset,
    syncFromBridge,
    resetForRescan,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      snapshot: s.snapshot,
      storageLabel: s.storageLabel,
      isReadOnly: s.isReadOnly,
      shaderErrors: s.shaderErrors,
      playStatus: s.playStatus,
      startPlay: s.startPlay,
      togglePausePlay: s.togglePausePlay,
      stopPlay: s.stopPlay,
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
    openProjectSettings,
  } = useWorkbenchStore();
  const pushLog = useConsoleStore((s) => s.push);
  const graphUid = useEditorStore((s) => graphTabUid(s.activeTabId));
  const graph = useGraphDocuments((docs) => docs[graphUid]);
  const drafts = useGraphDocuments(hasDrafts);
  const volumeDrafts = useVolumeDesk(hasVolumeDrafts);
  const dirty = drafts || volumeDrafts || snapshot.dirty;
  const isPlaying = playStatus !== "editing";
  const [exportProfiler, setExportProfiler] = useState(false);
  const [exportProfilerPort, setExportProfilerPort] = useState(9100);
  const [exportDialogOpen, setExportDialogOpen] = useState(false);

  const runSave = async () => {
    if (!bridge) return;
    if (isReadOnly) {
      pushLog("当前工程后端处于只读模式 (--read-only)，无法保存", "warn");
      toast.warn("当前工程处于只读模式，无法保存");
      return;
    }
    try {
      await saveWithVolumeDrafts(bridge);
      syncFromBridge();
      pushLog("工程已保存", "info");
      toast.ok("工程已保存");
    } catch (err) {
      if ((err as Error).name !== "AbortError") {
        const msg = (err as Error).message;
        pushLog(msg, "error");
        toast.error(`保存失败 · ${msg}`);
      }
    }
  };

  const runRescan = async () => {
    if (!bridge) return;
    if (volumeDrafts) {
      showVolume("profile");
      pushLog("请先保存或丢弃 Volume 草稿，再重新扫描工程", "warn");
      toast.warn("请先保存或丢弃 Volume 草稿，再重新扫描工程");
      return;
    }
    if (drafts) {
      pushLog("请先保存动画图或关闭草稿，再重新扫描工程", "warn");
      toast.warn("请先保存动画图或关闭草稿，再重新扫描工程");
      return;
    }
    try {
      await bridge.rescanProject();
      thumbnailPipeline.resetForProject();
      resetForRescan();
      pushLog("已重新扫描工程目录并刷新资产库", "info");
      toast.ok("已重新扫描工程目录并刷新资产库");
    } catch (err) {
      const msg = `重新扫描失败: ${(err as Error).message}`;
      pushLog(msg, "error");
      toast.error(msg);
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
      toast.ok(`已启动 ${platform.toUpperCase()} 导出`);
    } catch (err) {
      const msg = `导出失败 · ${(err as Error).message}`;
      pushLog(msg, "error");
      toast.error(msg);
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

  const runResetLayout = () => {
    resetLayout();
    toast.info("已重置默认工作区布局并回收弹出窗口");
  };

  const projectItems: DropdownEntry[] = [
    {
      id: "menu-save-project",
      label: isReadOnly ? "保存工程（只读已禁用）" : "保存工程",
      icon: "save",
      shortcut: "Ctrl+S",
      disabled: isReadOnly,
      onClick: () => void runSave(),
    },
    {
      id: "menu-rescan-project",
      label: "重新扫描工程",
      icon: "reset",
      onClick: () => void runRescan(),
    },
    { divider: true },
    {
      id: "download-zip",
      label: "下载工程 ZIP",
      icon: "download",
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
  ];

  const settingsItems: DropdownEntry[] = [
    {
      id: "open-project-settings",
      label: "项目设置中心…",
      icon: "settings",
      onClick: () => openProjectSettings("render"),
    },
    { divider: true },
    { section: "停靠到右侧边栏" },
    {
      id: "render-settings",
      label: "渲染设置",
      icon: "sliders",
      onClick: () =>
        useWorkbenchStore.setState({
          focusMode: false,
          rightOpen: true,
          rightPanel: "render-settings",
          bottomMaximized: false,
        }),
    },
    {
      id: "texture-settings",
      label: "贴图压缩",
      icon: "layers",
      onClick: () =>
        useWorkbenchStore.setState({
          focusMode: false,
          rightOpen: true,
          rightPanel: "texture-settings",
          bottomMaximized: false,
        }),
    },
  ];

  const viewItems: DropdownEntry[] = [
    { section: "Volume" },
    { label: "Profile 编辑器", onClick: () => showVolume("profile") },
    { label: "TOD 时间轴", onClick: () => showVolume("timeline") },
    { label: "Volume Debugger", onClick: () => showVolume("debug") },
    { section: "工作区布局预设" },
    { id: "preset-default", label: "默认四区工作台", icon: "layout", onClick: () => applyPreset("default") },
    { id: "preset-focus", label: "视口专注模式 (隐藏四周)", icon: "focus", onClick: () => applyPreset("focus") },
    { id: "preset-asset", label: "宽屏资产浏览模式", icon: "folder", onClick: () => applyPreset("asset") },
    { divider: true },
    {
      id: "toggle-left-dock",
      label: "显示左侧停靠区",
      checked: leftOpen,
      onClick: () => setRegionOpen("left", !leftOpen),
    },
    {
      id: "toggle-right-dock",
      label: "显示右侧停靠区",
      checked: rightOpen,
      onClick: () => setRegionOpen("right", !rightOpen),
    },
    {
      id: "toggle-bottom-dock",
      label: "显示底部停靠区",
      checked: bottomOpen,
      onClick: () => setRegionOpen("bottom", !bottomOpen),
    },
    { divider: true },
    { id: "reset-layout", label: "重置默认布局与尺寸", icon: "reset", onClick: runResetLayout },
    { divider: true },
    {
      id: "menu-command-palette",
      label: "命令面板…",
      icon: "command",
      shortcut: "Ctrl+K",
      onClick: () => commandRegistry.execute("workbench.commandPalette"),
    },
    {
      id: "menu-shortcuts",
      label: "快捷键速查…",
      icon: "info",
      onClick: () => commandRegistry.execute("workbench.shortcuts"),
    },
  ];

  const narrowCombinedItems: DropdownEntry[] = [
    { section: "工程" },
    ...projectItems,
    { divider: true },
    { section: "导出与设置" },
    { label: "导出与打包配置…", icon: "upload", onClick: () => setExportDialogOpen(true) },
    { label: "项目设置中心…", icon: "settings", onClick: () => openProjectSettings("render") },
    { divider: true },
    ...viewItems,
  ];

  return (
    <header className="header-bar">
      <div className="brand">
        <div className="brand-mark">
          <Icon name="brand" size="sm" />
        </div>
        <span className="brand-name">FALX</span>
        <span className="brand-sub">EDITOR</span>
      </div>

      <div className="menu-group">
        <Dropdown
          triggerId="menu-project-btn"
          triggerContent={
            <>
              工程 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={projectItems}
        />

        <Dropdown
          triggerId="menu-export-btn"
          menuClassName="export-popup-menu"
          triggerContent={
            <>
              导出{exportProfiler && <span className="export-profiler-label">(Profiler)</span>}{" "}
              <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[
            { id: "export-open-dialog", label: "云包与高级配置…", icon: "upload", onClick: () => setExportDialogOpen(true) },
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
          items={settingsItems}
        />

        <Dropdown
          triggerId="menu-view-btn"
          triggerContent={
            <>
              视图与布局 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={viewItems}
        />
      </div>

      <div className="header-menu-narrow">
        <Dropdown
          triggerId="menu-narrow-btn"
          triggerClassName="btn ghost sm"
          triggerAriaLabel="工作台菜单"
          triggerContent={
            <>
              <Icon name="more" size="sm" />
              <span>菜单</span>
            </>
          }
          items={narrowCombinedItems}
        />
      </div>

      <div className="header-spacer primary-drag" />

      <div className="header-center">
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

        <div className="pie-group" role="group" aria-label="试玩控制">
          {!isPlaying ? (
            <button
              id="vt-play"
              type="button"
              className="pie-btn play"
              aria-label="运行场景 (Play)"
              title="原地运行当前场景 (PIE)"
              onClick={() => void startPlay()}
            >
              <Icon name="play" size="sm" />
              <span className="pie-label">运行</span>
            </button>
          ) : (
            <>
              <button
                id="vt-pause"
                type="button"
                className="pie-btn pause"
                aria-label={playStatus === "paused" ? "继续运行" : "暂停运行"}
                aria-pressed={playStatus === "paused"}
                disabled={playStatus === "starting" || playStatus === "faulted"}
                title={playStatus === "paused" ? "继续运行 (Resume)" : "暂停运行 (Pause)"}
                onClick={togglePausePlay}
              >
                <Icon name={playStatus === "paused" ? "play" : "pause"} size="sm" />
                <span className="pie-label">{playStatus === "paused" ? "继续" : "暂停"}</span>
              </button>
              <button
                id="vt-stop"
                type="button"
                className="pie-btn stop"
                aria-label="停止运行 (Stop)"
                title="停止 Play Mode 并恢复编辑场景 (Shift+Esc)"
                onClick={stopPlay}
              >
                <Icon name="stop" size="sm" />
                <span className="pie-label">停止</span>
              </button>
              <span id="vt-play-status" className={`pie-status ${playStatus}`} data-status={playStatus}>
                {playStatus === "starting"
                  ? "准备中"
                  : playStatus === "faulted"
                  ? "行为异常"
                  : playStatus === "paused"
                  ? "已暂停"
                  : "运行中"}
              </span>
            </>
          )}
        </div>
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
                const st = useEditorStore.getState();
                if (st.activeTabId !== "scene") st.activateTab("scene");
                selectAsset(first.uid);
                useWorkbenchStore.setState({
                  focusMode: false,
                  rightOpen: true,
                  rightPanel: "inspector",
                  bottomMaximized: false,
                });
              }}
            >
              <Icon name="code" size="sm" />
              <span className="btn-label">Shader 错误 ({entries.length})</span>
            </button>
          );
        })()}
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
          <span className="btn-label">保存</span>
        </button>
        <div className="v-sep" />
        <button
          id="undo"
          type="button"
          className="btn ghost icon-only"
          aria-label="撤销"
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
          aria-label="重做"
          title="重做 (Ctrl+Y)"
          disabled={graph ? !graph.redo.length : !snapshot.redo}
          onClick={runRedo}
        >
          <Icon name="redo" />
        </button>
        <div className="v-sep" />
        <button
          id="btn-command-palette"
          type="button"
          className="btn ghost icon-only"
          aria-label="命令面板"
          title="命令面板 (Ctrl+K)"
          onClick={() => commandRegistry.execute("workbench.commandPalette")}
        >
          <Icon name="command" />
        </button>
        <button
          id="btn-focus-mode"
          aria-label="专注视口"
          type="button"
          className={`btn ghost${focusMode ? " active" : ""}`}
          title="视口专注模式 (隐藏四周面板)"
          onClick={() => setFocusMode(!focusMode)}
        >
          <Icon name="focus" size="sm" />
          <span className="btn-label">专注视口</span>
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
