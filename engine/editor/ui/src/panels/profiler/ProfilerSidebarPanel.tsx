import React, { useCallback, useEffect, useRef } from "react";
import { Icon } from "@/components/Icon";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { ProfilerAnalysisTabs } from "./ProfilerAnalysisTabs";
import { useProfilerUiStore } from "./profilerUiStore";
import "@/styles/profiler.css";

/**
 * Right-dock Profiler details & lazy-loaded analytics sidebar.
 * Automatically activated when the bottom dock switches to `profiler`.
 * Fetches scope/frame details and range aggregations from the Profiler Worker
 * strictly on demand (click selection, tab switch, range brush, or manual refresh)
 * — never runs during background live capture when details/analysis tabs are idle.
 */
export const ProfilerSidebarPanel: React.FC = () => {
  const session = useProfilerUiStore((s) => s.session);
  const viewRange = useProfilerUiStore((s) => s.viewRange);
  const brushedRange = useProfilerUiStore((s) => s.brushedRange);
  const selection = useProfilerUiStore((s) => s.selection);
  const activeTab = useProfilerUiStore((s) => s.activeTab);
  const selectedScope = useProfilerUiStore((s) => s.selectedScope);
  const frameDetails = useProfilerUiStore((s) => s.frameDetails);
  const detailsLoading = useProfilerUiStore((s) => s.detailsLoading);
  const analysis = useProfilerUiStore((s) => s.analysis);
  const analysisLoading = useProfilerUiStore((s) => s.analysisLoading);
  const analysisStale = useProfilerUiStore((s) => s.analysisStale);
  const handlers = useProfilerUiStore((s) => s.handlers);

  const setActiveTab = useProfilerUiStore((s) => s.setActiveTab);
  const setDetailsResult = useProfilerUiStore((s) => s.setDetailsResult);
  const setDetailsLoading = useProfilerUiStore((s) => s.setDetailsLoading);
  const setAnalysisResult = useProfilerUiStore((s) => s.setAnalysisResult);
  const setAnalysisLoading = useProfilerUiStore((s) => s.setAnalysisLoading);

  const setBottomPanel = useWorkbenchStore((s) => s.setBottomPanel);

  // Keep latest viewRange in a ref so live capture view updates do NOT auto-trigger analyzeRange.
  const viewRangeRef = useRef(viewRange);
  viewRangeRef.current = viewRange;
  const totalFrames = session?.totalFrames ?? 0;

  // Lazy load Scope / Frame details ONLY when selection changes while sidebar is mounted.
  useEffect(() => {
    if (!selection || !handlers) return;
    let alive = true;
    setDetailsLoading(true);
    const [r0, r1] = brushedRange ?? viewRangeRef.current;

    (async () => {
      try {
        if (selection.kind === "scope") {
          const scope = await handlers.getScopeDetails(selection.uid);
          if (!alive) return;
          const frame =
            scope && (scope.frameId >= 0 || scope.startNs > 0)
              ? await handlers.getFrameDetails({
                  frameId: scope.frameId >= 0 ? scope.frameId : undefined,
                  timeNs: scope.startNs,
                  rangeStartNs: r0,
                  rangeEndNs: r1,
                })
              : null;
          if (!alive) return;
          setDetailsResult(scope, frame);
        } else {
          const frame = await handlers.getFrameDetails({
            frameId: selection.frameId,
            timeNs: selection.timeNs,
            rangeStartNs: r0,
            rangeEndNs: r1,
          });
          if (!alive) return;
          setDetailsResult(null, frame);
        }
      } catch {
        if (alive) setDetailsLoading(false);
      }
    })();

    return () => {
      alive = false;
    };
  }, [selection, handlers, brushedRange, setDetailsLoading, setDetailsResult]);

  const runAnalysis = useCallback(async () => {
    if (!handlers || totalFrames === 0) return;
    const [aStart, aEnd] = brushedRange ?? viewRangeRef.current;
    if (aEnd <= aStart) return;
    setAnalysisLoading(true);
    try {
      const res = await handlers.analyzeRange(aStart, aEnd);
      setAnalysisResult(res);
    } catch {
      setAnalysisLoading(false);
    }
  }, [handlers, totalFrames, brushedRange, setAnalysisLoading, setAnalysisResult]);

  // Lazy load Call Tree / Bottom-up / Hotspots / Statistics ONLY when:
  // - user switches to an analysis tab, OR
  // - user creates/updates a brushed range while on an analysis tab.
  // Live capture ticks alone do NOT re-trigger analyzeRange!
  useEffect(() => {
    if (activeTab === "details" || !handlers || totalFrames === 0) return;
    let alive = true;
    const [aStart, aEnd] = brushedRange ?? viewRangeRef.current;
    if (aEnd <= aStart) return;
    setAnalysisLoading(true);
    void handlers
      .analyzeRange(aStart, aEnd)
      .then((res) => {
        if (alive) setAnalysisResult(res);
      })
      .catch(() => {
        if (alive) setAnalysisLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [activeTab, brushedRange, handlers, totalFrames > 0, setAnalysisLoading, setAnalysisResult]);

  return (
    <div id="profiler-sidebar-panel" className="prof-sidebar-root">
      <div className="panel-header">
        <span className="panel-title">
          <Icon name="gauge" size="sm" />
          Profiler 详情
        </span>
        <span className="panel-header-spacer" />
        {!handlers && (
          <button
            type="button"
            className="btn xs ghost"
            onClick={() => setBottomPanel("profiler")}
          >
            打开时间轴
          </button>
        )}
      </div>

      {!handlers ? (
        <div className="empty-state" style={{ padding: 18 }}>
          底部 <strong>Profiler</strong> 面板未激活。<br />
          点击底部 Profiler 标签开始采集后，点击时间轴色块、Rendering 曲线或帧即可在此查看详情与统计。
        </div>
      ) : (
        <ProfilerAnalysisTabs
          activeTab={activeTab}
          onChangeTab={setActiveTab}
          session={session}
          selection={selection}
          selectedScope={selectedScope}
          frameDetails={frameDetails}
          detailsLoading={detailsLoading}
          analysis={analysis}
          analysisLoading={analysisLoading}
          analysisStale={analysisStale}
          brushedRange={brushedRange}
          onClearBrush={() => handlers.clearBrush()}
          onRefreshAnalysis={() => void runAnalysis()}
          onSearchScopeName={(name) => handlers.searchScopeName(name)}
        />
      )}
    </div>
  );
};
