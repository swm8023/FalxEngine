import React from "react";
import { Icon } from "@/components/Icon";
import { Dropdown } from "@/components/Dropdown";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import type { ExportPlatform } from "@/core/types";

interface HeaderBarProps {
  onOpenZipTrigger: () => void;
}

export const HeaderBar: React.FC<HeaderBarProps> = ({ onOpenZipTrigger }) => {
  const {
    bridge,
    snapshot,
    storageLabel,
    syncFromBridge,
    resetForNewProject,
    setNewProjectDialogOpen,
    setHttpDialogOpen,
  } = useEditorStore();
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

  const runSave = async (saveAs = false) => {
    if (!bridge) return;
    try {
      await bridge.saveProject(saveAs);
      void thumbnailPipeline.flushPendingToDisk(bridge);
      syncFromBridge();
      pushLog("工程已保存", "info");
    } catch (err) {
      if ((err as Error).name !== "AbortError") {
        pushLog((err as Error).message, "error");
      }
    }
  };

  const runOpenDir = async () => {
    if (!bridge) return;
    try {
      const name = await bridge.openLocalDirectory();
      if (name) {
        thumbnailPipeline.resetForProject();
        resetForNewProject();
        pushLog(`已打开本地目录工程 ${name}`, "info");
      }
    } catch (err) {
      if ((err as Error).name !== "AbortError") {
        pushLog((err as Error).message, "error");
      }
    }
  };

  const runExport = async (platform: ExportPlatform) => {
    if (!bridge) return;
    try {
      await bridge.exportTarget(platform);
    } catch (err) {
      pushLog(`导出失败: ${(err as Error).message}`, "error");
    }
  };

  const runUndo = () => {
    if (!bridge) return;
    try {
      bridge.undo();
      syncFromBridge();
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const runRedo = () => {
    if (!bridge) return;
    try {
      bridge.redo();
      syncFromBridge();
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
              id: "new-project",
              label: "新建目录工程…",
              shortcut: "Ctrl+N",
              onClick: () => setNewProjectDialogOpen(true),
            },
            {
              id: "open-directory",
              label: "打开本地目录…",
              onClick: () => void runOpenDir(),
            },
            {
              id: "open-zip",
              label: "打开 ZIP 归档…",
              onClick: onOpenZipTrigger,
            },
            {
              id: "http-open",
              label: "打开 HTTP 目录工程…",
              onClick: () => setHttpDialogOpen(true),
            },
            { divider: true },
            {
              id: "menu-save-project",
              label: "保存工程",
              shortcut: "Ctrl+S",
              onClick: () => void runSave(),
            },
            {
              id: "menu-save-as",
              label: "另存为本地目录…",
              onClick: () => void runSave(true),
            },
            {
              id: "download-zip",
              label: "下载工程 ZIP",
              onClick: () => {
                if (!bridge) return;
                try {
                  bridge.downloadZip();
                  pushLog("已下载工程 ZIP 归档", "info");
                } catch (err) {
                  pushLog((err as Error).message, "error");
                }
              },
            },
          ]}
        />

        <Dropdown
          triggerId="menu-export-btn"
          triggerContent={
            <>
              导出 <Icon name="chevronDown" size="sm" />
            </>
          }
          items={[
            { section: "目标发布平台" },
            { id: "export-web", label: "导出 Web (WebGPU ZIP)", onClick: () => void runExport("web") },
            { id: "export-dx12", label: "导出 Windows DX12", onClick: () => void runExport("dx12") },
            { id: "export-vulkan", label: "导出 PC Vulkan", onClick: () => void runExport("vulkan") },
            { id: "export-android", label: "导出 Android APK", onClick: () => void runExport("android") },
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

      <div className="project-pill" title="当前打开的目录工程状态">
        <span className={`save-dot${snapshot.dirty ? " dirty" : ""}`} />
        <strong id="project-name">{snapshot.name}</strong>
        <span id="saved-state" className="pill-meta">
          {snapshot.dirty ? "未保存" : "已保存"}
        </span>
        <span className="pill-sep" />
        <span id="storage-name" className="pill-meta">
          {storageLabel}
        </span>
      </div>

      <div className="header-spacer" />

      <div className="header-actions">
        <button id="save-project" type="button" className="btn" title="保存工程 (Ctrl+S)" onClick={() => void runSave()}>
          <Icon name="save" size="sm" />
          保存
        </button>
        <div className="v-sep" />
        <button
          id="undo"
          type="button"
          className="btn ghost icon-only"
          title="撤销 (Ctrl+Z)"
          disabled={!snapshot.undo}
          onClick={runUndo}
        >
          <Icon name="undo" />
        </button>
        <button
          id="redo"
          type="button"
          className="btn ghost icon-only"
          title="重做 (Ctrl+Y)"
          disabled={!snapshot.redo}
          onClick={runRedo}
        >
          <Icon name="redo" />
        </button>
        <div className="v-sep" />
        <button
          id="btn-focus-mode"
          type="button"
          className={`btn ghost${focusMode ? " active" : ""}`}
          title="视口专注模式 (隐藏四周面板)"
          onClick={() => setFocusMode(!focusMode)}
        >
          <Icon name="focus" size="sm" />
          专注视口
        </button>
      </div>
    </header>
  );
};
