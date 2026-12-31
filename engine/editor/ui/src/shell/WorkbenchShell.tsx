import React from "react";
import { isTool, usePanelWindows } from "./PanelWindows";
import { Icon } from "@/components/Icon";
import { Splitter } from "@/components/Splitter";
import { panelRegistry } from "@/core/panelRegistry";
import { DEFAULT_WORKBENCH_LAYOUT, useWorkbenchStore } from "@/core/workbenchStore";
import { useConsoleStore } from "@/core/consoleStore";
import { useEditorStore } from "@/core/editorStore";
import { useStreamProgressStore } from "@/core/streamProgressStore";

import { thumbnailPipeline } from "@/core/thumbnailPipeline";
import { nativeStatus } from "@/core/nativeEngine";

function NativeConnection() {
  const [notice, setNotice] = React.useState("");
  React.useEffect(() => {
    let cancelled = false;
    const check = async () => {
      const host = nativeStatus();
      if (!host) return;
      try {
        const r = await fetch("/api/editor/capabilities", {
          cache: "no-store", redirect: "error", signal: AbortSignal.timeout(4000),
        });
        if (!r.ok) throw new Error();
        const server = await r.json();
        if (!cancelled) setNotice(server.project === host.project && server.protocol === host.protocol
          ? "" : "服务器工程或协议已改变，请重新连接");
      } catch {
        if (!cancelled) setNotice("工程服务离线 · 保留本机修改");
      }
    };
    const id = window.setInterval(check, 8000);
    window.addEventListener("online", check);
    return () => {
      cancelled = true;
      window.clearInterval(id);
      window.removeEventListener("online", check);
    };
  }, []);
  return notice ? <span className="status-chip status-warn" role="alert">{notice}</span> : null;
}

const StreamProgressChip: React.FC = () => {
  const streamProgress = useStreamProgressStore((s) => s.progress);
  const [preparing, setPreparing] = React.useState(false);
  React.useEffect(() => {
    const canvas = document.querySelector<HTMLCanvasElement>("#viewport");
    if (!canvas) return;
    const sample = () => setPreparing(canvas.dataset.psoWarm === "false");
    const observer = new MutationObserver(sample);
    observer.observe(canvas, { attributes: true, attributeFilter: ["data-pso-warm"] });
    sample();
    return () => observer.disconnect();
  }, []);
  const streamTotal = streamProgress.loaded + streamProgress.queued + streamProgress.loading;
  return (
    <span id="stream-progress" className="status-chip">
      {streamProgress.settled
        ? streamTotal > 0
          ? `资产就绪 (${streamProgress.loaded}${streamProgress.failed > 0 ? ` · ${streamProgress.failed} 失败` : ""})`
          : "资产就绪"
        : `异步加载资产: ${streamProgress.loaded} / ${streamTotal}`}
      {preparing && " · 正在准备图形管线"}
    </span>
  );
};

const subscribeThumbnails = (notify: () => void) => thumbnailPipeline.subscribe(notify);
const loadedThumbnails = () => thumbnailPipeline.getStats().loaded;

function ThumbnailStats() {
  const loaded = React.useSyncExternalStore(subscribeThumbnails, loadedThumbnails);
  return <>缩略图缓存: {loaded}</>;
}

interface WorkbenchShellProps {
  header: React.ReactNode;
  centerStage: React.ReactNode;
}

export const WorkbenchShell: React.FC<WorkbenchShellProps> = ({
  header,
  centerStage,
}) => {
  const wb = useWorkbenchStore();
  const tools = usePanelWindows();
  const statusMessage = useConsoleStore((s) => s.statusMessage);
  const unreadErrors = useConsoleStore((s) => s.unreadErrors);
  const clearUnreadErrors = useConsoleStore((s) => s.clearUnreadErrors);
  const mode = useEditorStore((s) => s.bridge?.mode || "wasm");
  const isReadOnly = useEditorStore((s) => s.isReadOnly);
  // Scheme A: entering an animation tab auto-collapses regular docks while keeping HeaderBar & StatusBar.
  // Toggling animationWide reversibly restores regular docks & rails without unmounting #viewport.
  const hideStudioDocks = useEditorStore((s) => s.animationWide && s.activeTabId.startsWith("animation:"));

  const lastResetNonce = React.useRef(wb.resetNonce);
  React.useEffect(() => {
    if (wb.resetNonce !== lastResetNonce.current) {
      lastResetNonce.current = wb.resetNonce;
      tools.reset();
    }
  }, [wb.resetNonce, tools]);

  const leftPanels = panelRegistry.byRegion("left");
  const rightPanels = panelRegistry.byRegion("right");
  const rightRailPanels = rightPanels.filter((p) => !p.railHidden);
  const bottomPanels = panelRegistry.byRegion("bottom");

  const activeLeft = leftPanels.find((p) => p.id === wb.leftPanel) || leftPanels[0];
  const activeRight = rightPanels.find((p) => p.id === wb.rightPanel) || rightPanels[0];
  const activeBottom = bottomPanels.find((p) => p.id === wb.bottomPanel) || bottomPanels[0];

  const showLeft = !hideStudioDocks && !wb.focusMode && wb.leftOpen && Boolean(activeLeft);
  const showRight = !hideStudioDocks && !wb.focusMode && wb.rightOpen && Boolean(activeRight);
  const showBottom = !hideStudioDocks && !wb.focusMode && wb.bottomOpen && Boolean(activeBottom);

  const LeftComp = activeLeft?.render;
  const RightComp = activeRight?.render;
  const BottomComp = activeBottom?.render;

  return (
    <div className="app-shell">
      {header}

      <div className="workbench" id="workbench">
        {/* Left Activity Rail */}
        <nav className="rail rail-left" id="left-rail" aria-label="左侧工具栏" hidden={hideStudioDocks}>
          {leftPanels.map((p) => (
            <button
              key={p.id}
              type="button"
              className={`rail-btn${showLeft && wb.leftPanel === p.id ? " active" : ""}`}
              data-region="left"
              data-panel={p.id}
              title={`${p.title} (点击切换/收起)`}
              onClick={() => wb.toggleRailPanel("left", p.id)}
            >
              <Icon name={p.icon} size="lg" />
            </button>
          ))}
          <div className="rail-spacer" />
          <button
            id="rail-reset-layout"
            type="button"
            className="rail-btn"
            title="重置默认工作区布局"
            onClick={() => { tools.reset(); wb.resetLayout(); }}
          >
            <Icon name="layout" />
          </button>
        </nav>

        {/* Left Dock */}
        <aside
          id="left-dock"
          className={`dock-panel${showLeft ? "" : " collapsed"}`}
          style={{ width: wb.leftWidth }}
        >
          {showLeft && LeftComp && <LeftComp />}
        </aside>

        {showLeft && (
          <Splitter
            id="split-left"
            orientation="vertical"
            value={wb.leftWidth}
            min={180}
            max={480}
            defaultValue={DEFAULT_WORKBENCH_LAYOUT.leftWidth}
            onChange={(v) => wb.setSize("leftWidth", v)}
          />
        )}

        {/* Center Column */}
        <main className="center-column">
          <section
            id="editor-stage-wrap"
            className={`editor-stage-wrap${showBottom && wb.bottomMaximized ? " hidden" : ""}`}
          >
            {centerStage}
          </section>

          {showBottom && !wb.bottomMaximized && (
            <Splitter
              id="split-bottom"
              orientation="horizontal"
              value={wb.bottomHeight}
              min={140}
              max={520}
              defaultValue={DEFAULT_WORKBENCH_LAYOUT.bottomHeight}
              invert
              onChange={(v) => wb.setSize("bottomHeight", v)}
            />
          )}

          {!hideStudioDocks && !wb.focusMode && (
            <section
              id="bottom-dock"
              className={`bottom-dock${!wb.bottomOpen ? " collapsed" : ""}${
                showBottom && wb.bottomMaximized ? " maximized" : ""
              }`}
              style={showBottom && !wb.bottomMaximized ? { height: wb.bottomHeight } : undefined}
            >
              <div className="dock-tabbar">
                <div className="dock-tabs-scroll">
                  {bottomPanels.map((p) => {
                    const badge = p.id === "console" ? (unreadErrors > 0 ? unreadErrors : null) : p.badge?.();
                    const isPopped = Boolean(tools.get(p.id));
                    return (
                      <button
                        key={p.id}
                        type="button"
                        className={`dock-tab${wb.bottomPanel === p.id ? " active" : ""}${isPopped ? " is-popped" : ""}`}
                        data-dock={p.id}
                        title={isPopped ? `${p.title}（已在独立窗口打开）` : p.title}
                        aria-label={p.title}
                        onClick={() => {
                          if (tools.focus(p.id)) return;
                          wb.setBottomPanel(p.id);
                          if (p.id === "console") clearUnreadErrors();
                        }}
                      >
                        <Icon name={p.icon} size="sm" />
                        <span className="dock-tab-label">{p.title}</span>
                        {isPopped && <Icon name="externalLink" size="sm" className="dock-tab-pop" />}
                        {badge !== null && badge !== undefined && <span className="err-pill">{badge}</span>}
                      </button>
                    );
                  })}
                </div>
                <div className="dock-tabbar-actions">
                  {showBottom && isTool(activeBottom?.id) && (
                    <button
                      id="btn-bottom-popout"
                      type="button"
                      className="btn ghost xs"
                      title={`在独立窗口弹出 ${activeBottom.title}`}
                      onClick={() => tools.pop(activeBottom.id, activeBottom.title)}
                    >
                      <Icon name="externalLink" size="sm" />
                      <span className="dock-btn-label">弹出</span>
                    </button>
                  )}
                  <button
                    id="btn-bottom-max"
                    type="button"
                    className="btn ghost xs icon-only"
                    aria-label={wb.bottomMaximized ? "还原底部面板" : "最大化底部面板"}
                    title={wb.bottomMaximized ? "还原底部面板" : "最大化底部面板"}
                    onClick={() => wb.toggleBottomMaximized()}
                  >
                    <Icon name={wb.bottomMaximized ? "minimize" : "maximize"} size="sm" />
                  </button>
                  <button
                    id="btn-bottom-collapse"
                    type="button"
                    className="btn ghost xs icon-only"
                    aria-label={wb.bottomOpen ? "收起底部面板" : "展开底部面板"}
                    title={wb.bottomOpen ? "收起底部面板" : "展开底部面板"}
                    onClick={() => wb.setRegionOpen("bottom", !wb.bottomOpen)}
                  >
                    <Icon name={wb.bottomOpen ? "chevronDown" : "chevronUp"} size="sm" />
                  </button>
                </div>
              </div>
              {showBottom && BottomComp && (
                <div className="dock-body">
                  {isTool(activeBottom.id) ? <div className="dock-body" ref={tools.bottomRef} /> : <BottomComp />}
                </div>
              )}
            </section>
          )}
        </main>

        {showRight && (
          <Splitter
            id="split-right"
            orientation="vertical"
            value={wb.rightWidth}
            min={240}
            max={520}
            defaultValue={DEFAULT_WORKBENCH_LAYOUT.rightWidth}
            invert
            onChange={(v) => wb.setSize("rightWidth", v)}
          />
        )}

        {/* Right Dock */}
        <aside
          id="right-dock"
          className={`dock-panel${showRight ? "" : " collapsed"}`}
          style={{ width: wb.rightWidth }}
        >
          {showRight && RightComp && (activeRight.id === "profiler-details"
            ? <div className="dock-body" ref={tools.rightRef} /> : <RightComp />)}
        </aside>

        {/* Right Tool Rail (focused 3 core slots; render/texture settings remain dockable via Project Settings) */}
        <nav className="rail rail-right" id="right-rail" aria-label="右侧工具栏" hidden={hideStudioDocks}>
          {rightRailPanels.map((p) => (
            <button
              key={p.id}
              type="button"
              className={`rail-btn${showRight && wb.rightPanel === p.id ? " active" : ""}`}
              data-region="right"
              data-panel={p.id}
              title={`${p.title} (点击切换/收起)`}
              onClick={() => {
                if (p.id === "profiler-details" && tools.focus("profiler")) return;
                wb.toggleRailPanel("right", p.id);
              }}
            >
              <Icon name={p.icon} size="lg" />
            </button>
          ))}
        </nav>
      </div>

      {tools.views}
      <footer className="status-bar">
        <button
          id="status"
          type="button"
          className={`status-msg${unreadErrors > 0 ? " has-error" : ""}`}
          title={`${statusMessage}（点击打开控制台日志）`}
          onClick={() => {
            useWorkbenchStore.setState({
              focusMode: false,
              bottomPanel: "console",
              bottomOpen: true,
            });
            clearUnreadErrors();
          }}
        >
          {statusMessage}
        </button>
        <span className="status-spacer" />
        {mode === "native" && <NativeConnection />}
        <StreamProgressChip />
        {isReadOnly && (
          <>
            <span className="pill-sep" />
            <span id="readonly-badge" className="status-chip status-warn">
              只读模式
            </span>
          </>
        )}
        <span className="pill-sep" />
        <span id="thumb-cache-stat" className="status-chip">
          <ThumbnailStats />
        </span>
        <span className="pill-sep" />
        <span className="status-chip">
          FalxEngine 0.2{mode === "mock" ? " · Mock Preview" : ""}
        </span>
      </footer>
    </div>
  );
};
