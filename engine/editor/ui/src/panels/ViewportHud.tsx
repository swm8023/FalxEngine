import React, { useEffect, useState } from "react";
import type { EngineBridge } from "@/core/engineBridge";
import type { HudFrameStats } from "@/panels/profiler/profilerBinary";

interface ViewportHudProps {
  bridge: EngineBridge;
  projectEpoch: number;
  activeScene: string;
}

function fmtMs(v: number): string {
  if (!Number.isFinite(v) || v < 0) return "—";
  return `${v.toFixed(2)} ms`;
}

function fmtGpu(stats: HudFrameStats | null): { text: string; state: "ok" | "pending" | "na" } {
  if (!stats || !stats.valid) return { text: "—", state: "na" };
  if (!stats.gpuSupported) return { text: "N/A", state: "na" };
  if (stats.gpuReady && stats.gpuMs !== null && Number.isFinite(stats.gpuMs)) {
    return { text: `${stats.gpuMs.toFixed(2)} ms`, state: "ok" };
  }
  if (stats.gpuPending) return { text: "…", state: "pending" };
  return { text: "N/A", state: "na" };
}

/**
 * Scene Viewport bottom-right performance HUD.
 * Always reflects local editor scene timings independently of the Profiler panel
 * (even when the panel is closed, viewing a remote target, or playing back a file).
 * Keeps state strictly local to avoid re-rendering the editor workbench store.
 */
export const ViewportHud: React.FC<ViewportHudProps> = ({
  bridge,
  projectEpoch,
  activeScene,
}) => {
  const [expanded, setExpanded] = useState(false);
  const [stats, setStats] = useState<HudFrameStats | null>(null);

  // Clear stale readings immediately on project reload or scene switch.
  useEffect(() => {
    setStats(null);
    try {
      bridge.resetProfilerHud();
    } catch {}
  }, [bridge, projectEpoch, activeScene]);

  // Lightweight local polling (~150ms), isolated from global editor store.
  useEffect(() => {
    let alive = true;
    const poll = () => {
      if (!alive) return;
      try {
        const next = bridge.readProfilerHudStats();
        setStats(next);
      } catch {
        setStats(null);
      }
    };
    poll();
    const timer = window.setInterval(poll, 150);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [bridge, projectEpoch, activeScene]);

  const valid = Boolean(stats && stats.valid);
  const gpuInfo = fmtGpu(stats);
  const cpuText = valid && stats ? fmtMs(stats.cpuMs) : "—";

  return (
    <div
      id="viewport-perf-hud"
      className={`vp-hud-br${expanded ? " expanded" : ""}`}
      data-expanded={expanded ? "true" : "false"}
      aria-label="场景性能读数"
    >
      <div className="vp-perf-card">
        <div className="vp-perf-compact">
          <span className="vp-perf-item">
            <span className="vp-perf-k">CPU</span>
            <span id="vp-hud-cpu" className="vp-perf-v">
              {cpuText}
            </span>
          </span>
          <span className="vp-perf-sep" />
          <span className="vp-perf-item">
            <span className="vp-perf-k">GPU</span>
            <span
              id="vp-hud-gpu"
              className={`vp-perf-v${gpuInfo.state === "na" ? " muted" : gpuInfo.state === "pending" ? " pending" : ""}`}
              title={
                stats && stats.gpuReady && !stats.gpuCalibrated
                  ? "GPU 时钟未校准，跨度按帧内 Pass 实测汇总"
                  : undefined
              }
            >
              {gpuInfo.text}
            </span>
          </span>
          <button
            id="viewport-hud-toggle"
            type="button"
            className="vp-perf-toggle"
            aria-expanded={expanded}
            title={expanded ? "收起详细性能读数" : "展开详细性能读数"}
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? "▾" : "▸"}
          </button>
        </div>

        {expanded && (
          <div id="vp-hud-details" className="vp-perf-details">
            <div className="vp-perf-row">
              <span className="vp-perf-k">Frame</span>
              <span id="vp-hud-frame" className="vp-perf-v">
                {valid && stats && stats.frameMs > 0
                  ? `${fmtMs(stats.frameMs)} (${Math.round(1000 / Math.max(0.1, stats.frameMs))} FPS)`
                  : "—"}
              </span>
            </div>
            <div className="vp-perf-subgrid">
              <div className="vp-perf-row">
                <span className="vp-perf-k">Game</span>
                <span id="vp-hud-game" className="vp-perf-v">
                  {valid && stats ? fmtMs(stats.gameMs) : "—"}
                </span>
              </div>
              <div className="vp-perf-row">
                <span className="vp-perf-k">Render</span>
                <span id="vp-hud-render" className="vp-perf-v">
                  {valid && stats ? fmtMs(stats.renderMs) : "—"}
                </span>
              </div>
              <div className="vp-perf-row">
                <span className="vp-perf-k">RHI</span>
                <span id="vp-hud-rhi" className="vp-perf-v">
                  {valid && stats ? fmtMs(stats.rhiMs) : "—"}
                </span>
              </div>
            </div>
            <div className="vp-perf-divider" />
            <div className="vp-perf-row">
              <span className="vp-perf-k">Draw Calls</span>
              <span id="vp-hud-draws" className="vp-perf-v">
                {valid && stats ? stats.drawCalls.toLocaleString() : "—"}
              </span>
            </div>
            <div className="vp-perf-row">
              <span className="vp-perf-k">Triangles</span>
              <span id="vp-hud-tris" className="vp-perf-v">
                {valid && stats ? stats.triangles.toLocaleString() : "—"}
              </span>
            </div>
            {valid && stats && (
              <div className="vp-perf-meta">
                <span>#{stats.frameId}</span>
                {stats.gpuSupported && stats.gpuTotalPasses > 0 && (
                  <span>
                    GPU 覆盖 {stats.gpuCoveredPasses}/{stats.gpuTotalPasses} Pass
                    {stats.gpuReady && stats.gpuFrameId !== stats.frameId ? ` (帧 #${stats.gpuFrameId})` : ""}
                  </span>
                )}
                {stats.gpuReady && !stats.gpuCalibrated && <span>≈ 近似对齐</span>}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
