import React, { useCallback, useEffect, useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import {
  RgCaptureMode,
  formatBytes,
  type RgSnapshot,
} from "@/core/renderGraphBinary";
import { DagGraphView } from "./DagGraphView";
import { TimelineMatrixView } from "./TimelineMatrixView";
import { ResourcePoolView } from "./ResourcePoolView";
import { InspectorSidebar } from "./InspectorSidebar";
import type { RgSelection, RgViewMode } from "./types";
import "@/styles/renderGraph.css";

export const RenderGraphPanel: React.FC = () => {
  const bridge = useEditorStore((s) => s.bridge);
  const ready = useEditorStore((s) => s.ready);

  const [captureMode, setCaptureMode] = useState<RgCaptureMode>(RgCaptureMode.Off);
  const [snapshot, setSnapshot] = useState<RgSnapshot | null>(null);
  const [viewMode, setViewMode] = useState<RgViewMode>("timeline");
  const [selection, setSelection] = useState<RgSelection>(null);
  const [showCulled, setShowCulled] = useState(true);
  const [searchQuery, setSearchQuery] = useState("");
  const [errorText, setErrorText] = useState<string | null>(null);

  const pending = React.useRef<number[]>([]);
  const pullSnapshot = useCallback(() => {
    if (!bridge || !ready) return;
    try {
      const next = bridge.readRenderGraphSnapshot();
      if (next) {
        setSnapshot(next);
        setErrorText(null);
      }
    } catch (err) {
      setErrorText((err as Error).message || String(err));
    }
  }, [bridge, ready]);

  const handleCaptureOnce = useCallback(() => {
    if (!bridge || !ready) return;
    try {
      setCaptureMode(RgCaptureMode.Off);
      bridge.setRenderGraphCaptureMode(RgCaptureMode.CaptureNextFrame);
      setErrorText(null);
      // In mock mode the snapshot is ready immediately; in Wasm mode it lands after the next rAF tick.
      pullSnapshot();
      pending.current.forEach(clearTimeout);
      pending.current = [80, 260].map((delay) => window.setTimeout(pullSnapshot, delay));
    } catch (err) {
      setErrorText((err as Error).message || String(err));
    }
  }, [bridge, ready, pullSnapshot]);

  const handleToggleLive = useCallback(() => {
    if (!bridge || !ready) return;
    try {
      const nextMode =
        captureMode === RgCaptureMode.Live ? RgCaptureMode.Off : RgCaptureMode.Live;
      bridge.setRenderGraphCaptureMode(nextMode);
      setCaptureMode(nextMode);
      setErrorText(null);
      if (nextMode === RgCaptureMode.Live) pullSnapshot();
    } catch (err) {
      setErrorText((err as Error).message || String(err));
    }
  }, [bridge, ready, captureMode, pullSnapshot]);

  const handleStop = useCallback(() => {
    if (!bridge || !ready) return;
    try {
      bridge.setRenderGraphCaptureMode(RgCaptureMode.Off);
      setCaptureMode(RgCaptureMode.Off);
    } catch {}
  }, [bridge, ready]);

  // Grab an initial frozen snapshot once the engine bridge is ready.
  useEffect(() => {
    if (ready && bridge && !snapshot) {
      handleCaptureOnce();
    }
  }, [ready, bridge, snapshot, handleCaptureOnce]);

  // Throttled live polling (250ms) when Live mode is active.
  useEffect(() => {
    if (captureMode !== RgCaptureMode.Live || !ready || !bridge) return;
    const id = window.setInterval(pullSnapshot, 250);
    return () => window.clearInterval(id);
  }, [captureMode, ready, bridge, pullSnapshot]);

  // Restore zero runtime overhead when panel unmounts.
  useEffect(() => {
    return () => {
      pending.current.forEach(clearTimeout);
      try {
        bridge?.setRenderGraphCaptureMode(RgCaptureMode.Off);
      } catch {}
    };
  }, [bridge]);

  const alivePassCount = snapshot ? snapshot.passes.filter((p) => !p.isCulled).length : 0;
  const savedPct =
    snapshot && snapshot.logicalMemoryBytes > 0
      ? Math.max(
          0,
          Math.round((1 - snapshot.physicalMemoryBytes / snapshot.logicalMemoryBytes) * 100)
        )
      : 0;

  return (
    <div className="rg-panel">
      <div className="rg-toolbar">
        <div className="rg-toolbar-group">
          <button
            className="rg-tool-btn primary"
            onClick={handleCaptureOnce}
            disabled={!ready}
            title="捕获下一帧编译结果并定格检查 (零持续开销)"
          >
            抓单帧定格
          </button>
          <button
            className={`rg-tool-btn ${captureMode === RgCaptureMode.Live ? "active-live" : ""}`}
            onClick={handleToggleLive}
            disabled={!ready}
            title="每帧持续采样 FLXRG001 二进制快照"
          >
            {captureMode === RgCaptureMode.Live ? "● 实时跟随中" : "实时跟随"}
          </button>
          {captureMode === RgCaptureMode.Live && (
            <button className="rg-tool-btn" onClick={handleStop}>
              停止
            </button>
          )}
        </div>

        <div className="rg-view-tabs" role="tablist">
          <button
            className={`rg-tab-btn ${viewMode === "dag" ? "active" : ""}`}
            onClick={() => setViewMode("dag")}
          >
            节点图 (DAG)
          </button>
          <button
            className={`rg-tab-btn ${viewMode === "timeline" ? "active" : ""}`}
            onClick={() => setViewMode("timeline")}
          >
            生命周期序列图
          </button>
          <button
            className={`rg-tab-btn ${viewMode === "pool" ? "active" : ""}`}
            onClick={() => setViewMode("pool")}
          >
            物理资源池
          </button>
        </div>

        <div className="rg-toolbar-group rg-toolbar-right">
          <label className="rg-toggle-label">
            <input
              type="checkbox"
              checked={showCulled}
              onChange={(e) => setShowCulled(e.target.checked)}
            />
            <span>显示已裁剪项</span>
          </label>
          <input
            type="search"
            className="rg-search-input"
            placeholder="过滤 Pass / 资源 / Scope..."
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
          />
          {snapshot && (
            <div className="rg-metrics-strip">
              <span className="rg-pill">#{snapshot.frameIndex}</span>
              <span className="rg-pill">
                {alivePassCount}/{snapshot.passes.length} Pass · {snapshot.rpGroups.length} RP
              </span>
              <span className="rg-pill ok">
                {formatBytes(snapshot.physicalMemoryBytes)} /{" "}
                {formatBytes(snapshot.logicalMemoryBytes)} (-{savedPct}%)
              </span>
            </div>
          )}
        </div>
      </div>

      {errorText && <div className="rg-error-banner">快照读取异常: {errorText}</div>}

      <div className="rg-workspace">
        <div className="rg-canvas-pane">
          {!snapshot ? (
            <div className="rg-empty-state">
              {ready
                ? "点击「抓单帧定格」捕获当前帧的 RenderGraph 编译快照。"
                : "正在等待渲染引擎初始化…"}
            </div>
          ) : viewMode === "dag" ? (
            <DagGraphView
              snapshot={snapshot}
              selection={selection}
              onSelect={setSelection}
              showCulled={showCulled}
              searchQuery={searchQuery}
            />
          ) : viewMode === "timeline" ? (
            <TimelineMatrixView
              snapshot={snapshot}
              selection={selection}
              onSelect={setSelection}
              showCulled={showCulled}
              searchQuery={searchQuery}
            />
          ) : (
            <ResourcePoolView
              snapshot={snapshot}
              selection={selection}
              onSelect={setSelection}
              showCulled={showCulled}
              searchQuery={searchQuery}
            />
          )}
        </div>

        {snapshot && (
          <InspectorSidebar
            snapshot={snapshot}
            selection={selection}
            onSelect={setSelection}
          />
        )}
      </div>
    </div>
  );
};
