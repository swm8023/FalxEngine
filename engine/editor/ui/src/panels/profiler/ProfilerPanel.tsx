import { registerRecorder } from "@/core/nativeEngine";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { ProfilerTimelineCanvas } from "./ProfilerTimelineCanvas";
import { useProfilerUiStore } from "./profilerUiStore";
import type {
  FrameDetailsResult,
  FrameOverviewBar,
  RangeAnalysisResult,
  ResolvedModule,
  StoredFrame,
  StoredScope,
  ViewportQueryResult,
  ViewportScopeBar,
} from "./profilerStoreCore.ts";
import type { OpenedPlaybackFile, RecorderStats } from "./profilerStorage.ts";
import type {
  RemoteTargetInfo,
  RemoteWebInstance,
  WorkerPushEvent,
  WorkerRequest,
} from "./profilerWorker.ts";
import "@/styles/profiler.css";

type SourceMode = "local" | "remote" | "playback";
type RemoteState = "disconnected" | "connecting" | "standby" | "capturing";

interface PendingReply {
  resolve: (data: unknown) => void;
  reject: (err: Error) => void;
}

const DEFAULT_MODULES: ResolvedModule[] = [
  { id: 0, name: "CPU", color: "#3b82f6", flags: 0 },
  { id: 1, name: "GPU", color: "#22c55e", flags: 0 },
  { id: 2, name: "Rendering", color: "#f59e0b", flags: 0 },
];

const DEFAULT_WINDOW_NS = 200_000_000; // 200 ms live follow window

function triggerBlobDownload(document: Document, buffer: ArrayBuffer, fileName: string): void {
  const blob = new Blob([buffer], { type: "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 5000);
}

function formatBytesShort(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function buildCategoryMask(disabled: Set<number>): [number, number] {
  let lo = 0xffffffff >>> 0;
  let hi = 0xffffffff >>> 0;
  for (const id of disabled) {
    if (id >= 0 && id < 32) {
      lo = (lo & ~(1 << id)) >>> 0;
    } else if (id >= 32 && id < 64) {
      hi = (hi & ~(1 << (id - 32))) >>> 0;
    }
  }
  return [lo, hi];
}

export const ProfilerPanel: React.FC = () => {
  const bridge = useEditorStore((s) => s.bridge);
  const ready = useEditorStore((s) => s.ready);

  const workerRef = useRef<Worker | null>(null);
  const nextReqIdRef = useRef(1);
  const pendingRef = useRef<Map<number, PendingReply>>(new Map());
  const fileInputRef = useRef<HTMLInputElement>(null);

  // Source & connection state
  const [sourceMode, setSourceMode] = useState<SourceMode>("local");
  const [capturing, setCapturing] = useState(false);
  const [paused, setPaused] = useState(false);
  const [remoteHost, setRemoteHost] = useState("127.0.0.1");
  const [remotePort, setRemotePort] = useState(9100);
  const [remoteState, setRemoteState] = useState<RemoteState>("disconnected");
  const [remoteInfo, setRemoteInfo] = useState<RemoteTargetInfo | null>(null);
  const [remoteInstances, setRemoteInstances] = useState<RemoteWebInstance[]>([]);
  const [selectedInstanceId, setSelectedInstanceId] = useState("");

  // Unsaved data guard & notices
  const [hasUnsavedData, setHasUnsavedData] = useState(false);
  const [pendingOverwriteAction, setPendingOverwriteAction] = useState<null | (() => void)>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [noticeBanner, setNoticeBanner] = useState<string | null>(null);

  // Recording & Playback state
  const [recorderStats, setRecorderStats] = useState<RecorderStats | null>(null);
  const [playbackInfo, setPlaybackInfo] = useState<OpenedPlaybackFile | null>(null);
  const [playbackPlaying, setPlaybackPlaying] = useState(false);

  // Timeline state (details & analysis live lazily in the right-dock ProfilerSidebarPanel)
  const [viewport, setViewport] = useState<ViewportQueryResult | null>(null);
  const [viewStartNs, setViewStartNs] = useState(0);
  const [viewEndNs, setViewEndNs] = useState(DEFAULT_WINDOW_NS);
  const [canvasWidthPx, setCanvasWidthPx] = useState(800);
  const [brushedRange, setBrushedRangeState] = useState<[number, number] | null>(null);
  const [brushMode, setBrushMode] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchMatchIdx, setSearchMatchIdx] = useState(0);
  const [frameCursorIdx, setFrameCursorIdx] = useState(0);
  const [disabledModules, setDisabledModules] = useState<Set<number>>(() => new Set());

  const selection = useProfilerUiStore((s) => s.selection);
  const selectedScopeUid = selection?.kind === "scope" ? selection.uid : null;
  const selectedTimeNs =
    selection?.kind === "frame" ? (selection.timeNs ?? null) : null;

  const setBrushedRange = useCallback((range: [number, number] | null) => {
    setBrushedRangeState(range);
    useProfilerUiStore.getState().setBrushedRange(range);
  }, []);

  const ensureRightSidebarVisible = useCallback(() => {
    if (fileInputRef.current?.ownerDocument !== document) return;
    const wb = useWorkbenchStore.getState();
    if (!wb.rightOpen || wb.rightPanel !== "profiler-details") {
      useWorkbenchStore.setState({
        focusMode: false,
        rightOpen: true,
        rightPanel: "profiler-details",
      });
    }
  }, []);

  // Refs synced for async callbacks & intervals
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const viewSpanRef = useRef(DEFAULT_WINDOW_NS);
  viewSpanRef.current = Math.max(10_000, viewEndNs - viewStartNs);
  const viewBoundsRef = useRef<[number, number]>([viewStartNs, viewEndNs]);
  viewBoundsRef.current = [viewStartNs, viewEndNs];
  const pauseBaselineRef = useRef<{ evicted: number; dropped: number } | null>(null);
  const queryRafRef = useRef<{ owner: Window; id: number } | null>(null);
  const queryParamsRef = useRef({
    viewStartNs,
    viewEndNs,
    canvasWidthPx,
    searchQuery,
  });
  queryParamsRef.current = {
    viewStartNs,
    viewEndNs,
    canvasWidthPx,
    searchQuery,
  };

  type WorkerPayload =
    | { type: "reset"; boundedMode?: boolean }
    | { type: "ingestLocalBuffer"; buffer: ArrayBuffer }
    | {
        type: "queryViewport";
        viewStartNs: number;
        viewEndNs: number;
        canvasWidthPx: number;
        searchQuery: string;
      }
    | { type: "analyzeRange"; rangeStartNs: number; rangeEndNs: number }
    | { type: "getScopeDetails"; uid: number }
    | {
        type: "getFrameDetails";
        frameId?: number;
        timeNs?: number;
        rangeStartNs?: number;
        rangeEndNs?: number;
      }
    | { type: "getFrameByIndex"; index: number }
    | { type: "exportWindow" }
    | { type: "startRecording"; fileHandle?: FileSystemFileHandle; fileName?: string }
    | { type: "stopRecording" }
    | { type: "openPlaybackFile"; file: File }
    | { type: "remoteConnect"; wsUrl: string; host: string; port: number }
    | { type: "remoteDisconnect" }
    | { type: "remoteListInstances" }
    | { type: "remoteSelectInstance"; instanceId: string }
    | { type: "remoteStart"; categoryMaskLo: number; categoryMaskHi: number }
    | { type: "remoteStop" }
    | { type: "remoteSetCategories"; categoryMaskLo: number; categoryMaskHi: number };

  const callWorker = useCallback(
    <T = unknown,>(req: WorkerPayload, transfer?: Transferable[]): Promise<T> => {
      const worker = workerRef.current;
      if (!worker) return Promise.reject(new Error("Profiler Worker 尚未就绪"));
      const id = nextReqIdRef.current++;
      return new Promise<T>((resolve, reject) => {
        pendingRef.current.set(id, {
          resolve: resolve as (data: unknown) => void,
          reject,
        });
        const full = { ...req, id } as WorkerRequest;
        if (transfer && transfer.length > 0) {
          worker.postMessage(full, transfer);
        } else {
          worker.postMessage(full);
        }
      });
    },
    []
  );

  // Only queries timeline viewport during live updates — zero analyzeRange calls until user interacts with right sidebar!
  const scheduleQuery = useCallback(() => {
    if (!workerRef.current) return;
    const owner = fileInputRef.current?.ownerDocument.defaultView ?? window;
    const pending = queryRafRef.current;
    if (pending?.owner === owner) return;
    if (pending) pending.owner.cancelAnimationFrame(pending.id);
    const id = owner.requestAnimationFrame(async () => {
      queryRafRef.current = null;
      const activeWorker = workerRef.current;
      if (!activeWorker) return;
      const p = queryParamsRef.current;
      try {
        const res = await callWorker<{
          viewport: ViewportQueryResult;
          playback: OpenedPlaybackFile | null;
          recorder: RecorderStats | null;
        }>({
          type: "queryViewport",
          viewStartNs: p.viewStartNs,
          viewEndNs: p.viewEndNs,
          canvasWidthPx: p.canvasWidthPx,
          searchQuery: p.searchQuery,
        });
        if (workerRef.current !== activeWorker) return;
        setViewport(res.viewport);
        if (res.playback) setPlaybackInfo(res.playback);
        if (res.recorder !== undefined) setRecorderStats(res.recorder);
        useProfilerUiStore
          .getState()
          .syncSessionFromViewport(res.viewport, [p.viewStartNs, p.viewEndNs]);
      } catch {}
    });
    queryRafRef.current = { owner, id };
  }, [callWorker]);

  // Spawn dedicated Profiler Worker once on mount and publish lazy handlers to the right sidebar store.
  useEffect(() => {
    const worker = new Worker(new URL("./profilerWorker.ts", import.meta.url), {
      type: "module",
    });
    workerRef.current = worker;
    queryRafRef.current = null;

    useProfilerUiStore.getState().registerHandlers({
      getScopeDetails: (uid) =>
        callWorker<StoredScope | null>({ type: "getScopeDetails", uid }),
      getFrameDetails: (opts) =>
        callWorker<FrameDetailsResult>({ type: "getFrameDetails", ...opts }),
      analyzeRange: (rangeStartNs, rangeEndNs) =>
        callWorker<RangeAnalysisResult>({ type: "analyzeRange", rangeStartNs, rangeEndNs }),
      clearBrush: () => setBrushedRange(null),
      searchScopeName: (name) => {
        setSearchQuery(name);
        setSearchMatchIdx(0);
      },
    });

    worker.onmessage = (ev: MessageEvent) => {
      const msg = ev.data;
      if (!msg) return;
      if (msg.kind === "reply") {
        const pending = pendingRef.current.get(msg.id);
        if (pending) {
          pendingRef.current.delete(msg.id);
          if (msg.ok) pending.resolve(msg.data);
          else pending.reject(new Error(msg.error || "Worker 请求失败"));
        }
        return;
      }
      if (msg.kind === "event") {
        const event = msg.event as WorkerPushEvent;
        switch (event.type) {
          case "remoteConnected": {
            setRemoteInfo(event.info);
            setRemoteInstances(event.instances);
            setRemoteState("standby");
            setErrorBanner(null);
            setNoticeBanner(
              `已连接 ${event.info.targetName || event.info.host} (${event.info.platform}) · 当前待命，点击「开始采集」启动会话`
            );
            if (event.instances.length > 0) {
              setSelectedInstanceId((prev) =>
                event.instances.some((i) => i.id === prev) ? prev : event.instances[0].id
              );
            }
            break;
          }
          case "remoteInstances": {
            setRemoteInstances(event.instances);
            if (event.instances.length > 0) {
              setSelectedInstanceId((prev) =>
                event.instances.some((i) => i.id === prev) ? prev : event.instances[0].id
              );
            }
            break;
          }
          case "remoteStatus": {
            const isCap = event.state === "capturing";
            setCapturing(isCap);
            setRemoteState(isCap ? "capturing" : "standby");
            if (event.instanceId) setSelectedInstanceId(event.instanceId);
            break;
          }
          case "remoteDisconnected": {
            setCapturing(false);
            setRemoteState("disconnected");
            if (event.unexpected) {
              setErrorBanner(
                `远端连接意外断开${event.reason ? ` (${event.reason})` : ""}，已停止采集并保留已到达的完整数据。`
              );
            }
            break;
          }
          case "remoteError": {
            setErrorBanner(`远端错误: ${event.message}`);
            setRemoteState((s) => (s === "connecting" ? "disconnected" : s));
            break;
          }
          case "recordingError": {
            setErrorBanner(`录制写入失败，已停止录制（实时采集继续运行）: ${event.message}`);
            setRecorderStats((prev) => (prev ? { ...prev, active: false, failedError: event.message } : null));
            break;
          }
          case "dataUpdated": {
            if (event.totalFrames > 0) setHasUnsavedData(true);
            if (event.recorder !== undefined) setRecorderStats(event.recorder);
            if (!pausedRef.current && event.maxTimeNs > 0) {
              const span = Math.max(50_000_000, viewSpanRef.current);
              const nextEnd = event.maxTimeNs;
              const nextStart = Math.max(event.minTimeNs, nextEnd - span);
              setViewStartNs(nextStart);
              setViewEndNs(Math.max(nextStart + 1_000_000, nextEnd));
            }
            scheduleQuery();
            break;
          }
        }
      }
    };

    worker.onerror = (err) => {
      setErrorBanner(`Profiler Worker 异常: ${err.message}`);
    };

    return () => {
      if (queryRafRef.current !== null) {
        queryRafRef.current.owner.cancelAnimationFrame(queryRafRef.current.id);
        queryRafRef.current = null;
      }
      useProfilerUiStore.getState().registerHandlers(null);
      for (const p of pendingRef.current.values()) {
        p.reject(new Error("Profiler 已卸载"));
      }
      pendingRef.current.clear();
      worker.terminate();
      workerRef.current = null;
    };
  }, [callWorker, scheduleQuery, setBrushedRange]);

  // Stop local capture cleanly on unmount if still active.
  useEffect(() => {
    return () => {
      try {
        bridge?.stopLocalProfiler();
      } catch {}
    };
  }, [bridge]);

  // Local Editor direct in-memory pump (zero network/WS/backend).
  useEffect(() => {
    if (sourceMode !== "local" || !capturing || !bridge || !ready) return;
    let cancelled = false;
    let pumping = false;
    const pump = async () => {
      if (cancelled || pumping) return;
      pumping = true;
      try {
        const ab = bridge.drainLocalProfilerChunks();
        if (ab.byteLength > 0) {
          const res = await callWorker<{
            totalFrames: number;
            minTimeNs: number;
            maxTimeNs: number;
            recorder: RecorderStats | null;
          }>({ type: "ingestLocalBuffer", buffer: ab }, [ab]);
          if (cancelled) return;
          if (res.totalFrames > 0) setHasUnsavedData(true);
          if (res.recorder !== undefined) setRecorderStats(res.recorder);
          if (!pausedRef.current && res.maxTimeNs > 0) {
            const span = Math.max(50_000_000, viewSpanRef.current);
            const nextEnd = res.maxTimeNs;
            const nextStart = Math.max(res.minTimeNs, nextEnd - span);
            setViewStartNs(nextStart);
            setViewEndNs(Math.max(nextStart + 1_000_000, nextEnd));
          }
          scheduleQuery();
        }
      } catch (err) {
        if (!cancelled) setErrorBanner((err as Error).message || String(err));
      } finally {
        pumping = false;
      }
    };
    const timer = window.setInterval(() => void pump(), 50);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [sourceMode, capturing, bridge, ready, callWorker, scheduleQuery]);

  // Re-query Worker viewport whenever view window, search, or canvas width changes.
  useEffect(() => {
    useProfilerUiStore.getState().setViewRange([viewStartNs, viewEndNs]);
    scheduleQuery();
  }, [viewStartNs, viewEndNs, canvasWidthPx, searchQuery, scheduleQuery]);

  // Playback auto-advance timer when offline playing.
  useEffect(() => {
    if (sourceMode !== "playback" || !playbackPlaying || !playbackInfo) return;
    const stepMs = 40;
    const timer = window.setInterval(() => {
      const [curStart, curEnd] = viewBoundsRef.current;
      const span = Math.max(10_000_000, curEnd - curStart);
      const advance = stepMs * 1_000_000;
      const nextEnd = curEnd + advance;
      if (nextEnd >= playbackInfo.maxTimeNs) {
        setViewStartNs(Math.max(playbackInfo.minTimeNs, playbackInfo.maxTimeNs - span));
        setViewEndNs(playbackInfo.maxTimeNs);
        setPlaybackPlaying(false);
      } else {
        setViewStartNs(curStart + advance);
        setViewEndNs(nextEnd);
      }
    }, stepMs);
    return () => window.clearInterval(timer);
  }, [sourceMode, playbackPlaying, playbackInfo]);

  const finishRecordingIfActive = useCallback(async () => {
    if (!recorderStats?.active) return true;
    try {
      const res = await callWorker<{
        bytesWritten: number;
        chunksWritten: number;
        buffer: ArrayBuffer | null;
      }>({ type: "stopRecording" });
      setRecorderStats(null);
      if (res.buffer && res.buffer.byteLength > 0) {
        triggerBlobDownload(fileInputRef.current?.ownerDocument ?? document, res.buffer, `falx-recording-${Date.now()}.fprof`);
        setNoticeBanner(
          `录制已结束（${formatBytesShort(res.bytesWritten)}，${res.chunksWritten} 块），已自动触发 .fprof 下载。`
        );
      } else {
        setNoticeBanner(
          `录制已完成并写入文件尾索引（${formatBytesShort(res.bytesWritten)}，${res.chunksWritten} 块）。`
        );
      }
    } catch (err) {
      setErrorBanner(`结束录制失败: ${(err as Error).message}`);
      return false;
    }
    return true;
  }, [recorderStats, callWorker]);

  const executeStartCapture = useCallback(async () => {
    setPendingOverwriteAction(null);
    setErrorBanner(null);
    setNoticeBanner(null);
    setBrushedRange(null);
    setPaused(false);
    setPlaybackInfo(null);
    setPlaybackPlaying(false);
    useProfilerUiStore.getState().resetSessionData();

    const [lo, hi] = buildCategoryMask(disabledModules);

    if (sourceMode === "local") {
      if (!bridge || !ready) {
        setErrorBanner("本地编辑器引擎尚未就绪");
        return;
      }
      await callWorker({ type: "reset", boundedMode: true });
      bridge.startLocalProfiler(lo, hi);
      setCapturing(true);
      setHasUnsavedData(false);
    } else if (sourceMode === "remote") {
      if (remoteState !== "standby") {
        setErrorBanner("请先连接到远端目标后再开始采集");
        return;
      }
      if (remoteInfo?.targetKind === "web_relay" || remoteInfo?.targetKind === "web-relay") {
        if (!selectedInstanceId) {
          setErrorBanner("请先选择一个在线 Web 浏览器实例");
          return;
        }
        await callWorker({ type: "remoteSelectInstance", instanceId: selectedInstanceId });
      }
      await callWorker({ type: "remoteStart", categoryMaskLo: lo, categoryMaskHi: hi });
      setCapturing(true);
      setRemoteState("capturing");
      setHasUnsavedData(false);
    }
  }, [
    sourceMode,
    bridge,
    ready,
    disabledModules,
    callWorker,
    remoteState,
    remoteInfo,
    selectedInstanceId,
    setBrushedRange,
  ]);

  const handleStartCapture = () => {
    if (hasUnsavedData && viewport && viewport.totalFrames > 0) {
      setPendingOverwriteAction(() => () => {
        void executeStartCapture();
      });
      return;
    }
    void executeStartCapture();
  };

  const handleStopCapture = useCallback(async () => {
    if (sourceMode === "local" && bridge) {
      bridge.stopLocalProfiler();
      try {
        const tail = bridge.drainLocalProfilerChunks();
        if (tail.byteLength > 0) {
          await callWorker({ type: "ingestLocalBuffer", buffer: tail }, [tail]);
        }
      } catch {}
    } else if (sourceMode === "remote") {
      try {
        await callWorker({ type: "remoteStop" });
        setRemoteState("standby");
      } catch {}
    }
    setCapturing(false);
    const finished = await finishRecordingIfActive();
    scheduleQuery();
    return finished;
  }, [sourceMode, bridge, callWorker, finishRecordingIfActive, scheduleQuery]);

  useEffect(() => {
    if (recorderStats?.active) return registerRecorder(handleStopCapture);
  }, [recorderStats?.active, handleStopCapture]);

  const handleTogglePause = () => {
    if (!paused) {
      pauseBaselineRef.current = {
        evicted: viewport?.evictedFrames ?? 0,
        dropped: viewport?.totalDroppedBatches ?? 0,
      };
      setPaused(true);
    } else {
      setPaused(false);
      const base = pauseBaselineRef.current;
      pauseBaselineRef.current = null;
      if (viewport && viewport.maxTimeNs > 0) {
        const span = Math.max(50_000_000, viewSpanRef.current);
        const nextEnd = viewport.maxTimeNs;
        const nextStart = Math.max(viewport.minTimeNs, nextEnd - span);
        setViewStartNs(nextStart);
        setViewEndNs(Math.max(nextStart + 1_000_000, nextEnd));
        if (base) {
          const dEvicted = viewport.evictedFrames - base.evicted;
          const dDropped = viewport.totalDroppedBatches - base.dropped;
          if (dEvicted > 0 || dDropped > 0) {
            setNoticeBanner(
              `已恢复跟随最新帧（暂停期间环形窗口淘汰 ${dEvicted} 帧，背压丢弃 ${dDropped} 批次）。`
            );
          }
        }
      }
    }
  };

  const handleToggleRecord = async () => {
    if (recorderStats?.active) {
      await finishRecordingIfActive();
      return;
    }
    setErrorBanner(null);
    const fileName = `falx-profile-${Date.now()}.fprof`;
    let fileHandle: FileSystemFileHandle | undefined;
    const owner = fileInputRef.current?.ownerDocument.defaultView ?? window;
    const picker = (owner as unknown as {
      showSaveFilePicker?: (opts: unknown) => Promise<FileSystemFileHandle>;
    }).showSaveFilePicker;
    const allowPicker = typeof picker === "function" && !navigator.webdriver;
    if (allowPicker) {
      const t0 = performance.now();
      try {
        fileHandle = await picker.call(owner, {
          suggestedName: fileName,
          types: [
            {
              description: "FalxEngine Profiler Recording (.fprof)",
              accept: { "application/octet-stream": [".fprof"] },
            },
          ],
        });
      } catch (err) {
        if ((err as Error).name === "AbortError" && performance.now() - t0 >= 80) {
          return;
        }
      }
    }
    try {
      const stats = await callWorker<RecorderStats>({
        type: "startRecording",
        fileHandle,
        fileName,
      });
      setRecorderStats(stats);
      setNoticeBanner(`开始本机流式录制 → ${stats.sinkLabel}（零 HTTP 上传流量）`);
    } catch (err) {
      setErrorBanner(`启动录制失败: ${(err as Error).message}`);
    }
  };

  const handleSaveWindow = async () => {
    try {
      const res = await callWorker<{ buffer: ArrayBuffer }>({ type: "exportWindow" });
      triggerBlobDownload(fileInputRef.current?.ownerDocument ?? document, res.buffer, `falx-profile-${Date.now()}.fprof`);
      setHasUnsavedData(false);
      setPendingOverwriteAction(null);
      setNoticeBanner(`已保存当前窗口为独立 .fprof 文件（${formatBytesShort(res.buffer.byteLength)}）。`);
    } catch (err) {
      setErrorBanner(`保存失败: ${(err as Error).message}`);
    }
  };

  const openFileNow = async (file: File) => {
    setPendingOverwriteAction(null);
    if (capturing) {
      await handleStopCapture();
    }
    setErrorBanner(null);
    setNoticeBanner(null);
    setBrushedRange(null);
    setPlaybackPlaying(false);
    useProfilerUiStore.getState().resetSessionData();
    try {
      const opened = await callWorker<OpenedPlaybackFile>({
        type: "openPlaybackFile",
        file,
      });
      setSourceMode("playback");
      setPlaybackInfo(opened);
      setHasUnsavedData(false);
      const span = Math.max(
        10_000_000,
        Math.min(500_000_000, opened.maxTimeNs - opened.minTimeNs)
      );
      setViewStartNs(opened.minTimeNs);
      setViewEndNs(opened.minTimeNs + span);
      setPaused(true);
      if (opened.truncated) {
        setErrorBanner(
          `录制文件存在截断（偏移 ${opened.truncatedAtOffset ?? "未知"} 字节），已恢复可读完整块，受影响尾部可能缺失。`
        );
      } else {
        setNoticeBanner(
          `已打开 ${opened.fileName}（${formatBytesShort(opened.fileSize)}，${
            opened.indexed ? `按需索引分段加载，共 ${opened.totalEntries} 块` : "顺序扫描恢复"
          }）。`
        );
      }
      scheduleQuery();
    } catch (err) {
      setErrorBanner(`无法打开 Profiler 文件: ${(err as Error).message}`);
    }
  };

  const handleFileInputChange = (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    ev.target.value = "";
    if (!file) return;
    if (hasUnsavedData && viewport && viewport.totalFrames > 0) {
      setPendingOverwriteAction(() => () => {
        void openFileNow(file);
      });
      return;
    }
    void openFileNow(file);
  };

  const handleRemoteConnect = async () => {
    setErrorBanner(null);
    setNoticeBanner(null);
    if (remoteState !== "disconnected") {
      if (capturing) await handleStopCapture();
      await callWorker({ type: "remoteDisconnect" });
      setRemoteState("disconnected");
      setRemoteInfo(null);
      setRemoteInstances([]);
      setNoticeBanner("已断开远端连接，设备已恢复监听待命，当前历史数据仍可浏览和保存。");
      return;
    }
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const wsUrl = `${proto}//${window.location.host}/api/profiler/ws`;
    setRemoteState("connecting");
    try {
      await callWorker({
        type: "remoteConnect",
        wsUrl,
        host: remoteHost.trim() || "127.0.0.1",
        port: Math.max(1, Math.min(65535, Math.floor(remotePort || 9100))),
      });
    } catch (err) {
      setRemoteState("disconnected");
      setErrorBanner(`连接失败: ${(err as Error).message}`);
    }
  };

  const handleSwitchSource = async (nextMode: SourceMode) => {
    if (nextMode === sourceMode) return;
    if (capturing) {
      await handleStopCapture();
    }
    if (sourceMode === "remote" && remoteState !== "disconnected") {
      await callWorker({ type: "remoteDisconnect" });
      setRemoteState("disconnected");
    }
    setPlaybackPlaying(false);
    setSourceMode(nextMode);
  };

  const handleToggleModule = (modId: number) => {
    setDisabledModules((prev) => {
      const next = new Set(prev);
      if (next.has(modId)) next.delete(modId);
      else next.add(modId);
      const [lo, hi] = buildCategoryMask(next);
      if (capturing && sourceMode === "local" && bridge) {
        bridge.setLocalProfilerCategories(lo, hi);
      } else if (sourceMode === "remote" && remoteState !== "disconnected") {
        void callWorker({ type: "remoteSetCategories", categoryMaskLo: lo, categoryMaskHi: hi });
      }
      return next;
    });
  };

  const handleSelectScope = useCallback(
    (bar: ViewportScopeBar | null) => {
      const ui = useProfilerUiStore.getState();
      if (!bar) {
        ui.setSelection(null);
        return;
      }
      ensureRightSidebarVisible();
      ui.setActiveTab("details");
      ui.setSelection({
        kind: "scope",
        uid: bar.uid,
        frameId: bar.frameId,
        timeNs: bar.startNs,
      });
    },
    [ensureRightSidebarVisible]
  );

  const handleSelectCurveTime = useCallback(
    (timeNs: number) => {
      ensureRightSidebarVisible();
      const ui = useProfilerUiStore.getState();
      ui.setActiveTab("details");
      ui.setSelection({ kind: "frame", timeNs, source: "curve" });
    },
    [ensureRightSidebarVisible]
  );

  const handleStepFrame = async (delta: number) => {
    const total = viewport?.totalFrames ?? 0;
    if (total === 0) return;
    const nextIdx = Math.max(0, Math.min(total - 1, frameCursorIdx + delta));
    setFrameCursorIdx(nextIdx);
    const frame = await callWorker<StoredFrame | null>({
      type: "getFrameByIndex",
      index: nextIdx,
    });
    if (!frame) return;
    setPaused(true);
    const dur = Math.max(1_000_000, frame.endNs - frame.startNs);
    const pad = dur * 0.25;
    setViewStartNs(frame.startNs - pad);
    setViewEndNs(frame.endNs + pad);
    setBrushedRange([frame.startNs, frame.endNs]);
    ensureRightSidebarVisible();
    const ui = useProfilerUiStore.getState();
    ui.setActiveTab("details");
    ui.setSelection({
      kind: "frame",
      frameId: frame.frameId,
      timeNs: frame.startNs,
      source: "frame",
    });
  };

  const handleJumpToFrame = (bar: FrameOverviewBar) => {
    setPaused(true);
    const dur = Math.max(1_000_000, bar.endNs - bar.startNs);
    const pad = dur * 0.25;
    setViewStartNs(bar.startNs - pad);
    setViewEndNs(bar.endNs + pad);
    setBrushedRange([bar.startNs, bar.endNs]);
    const idx = viewport?.frameOverview.findIndex((f) => f.frameId === bar.frameId) ?? -1;
    if (idx >= 0) setFrameCursorIdx(idx);
    ensureRightSidebarVisible();
    const ui = useProfilerUiStore.getState();
    ui.setActiveTab("details");
    ui.setSelection({
      kind: "frame",
      frameId: bar.frameId,
      timeNs: bar.startNs,
      source: "frame",
    });
  };

  const handleStepSearchMatch = (delta: number) => {
    const matches = viewport?.searchMatches ?? [];
    if (matches.length === 0) return;
    const next = (searchMatchIdx + delta + matches.length) % matches.length;
    setSearchMatchIdx(next);
    const m = matches[next];
    setPaused(true);
    const dur = Math.max(200_000, m.endNs - m.startNs);
    const pad = dur * 1.5;
    setViewStartNs(m.startNs - pad);
    setViewEndNs(m.endNs + pad);
    ensureRightSidebarVisible();
    const ui = useProfilerUiStore.getState();
    ui.setActiveTab("details");
    ui.setSelection({ kind: "scope", uid: m.uid, frameId: -1, timeNs: m.startNs });
  };

  const modulesToRender = useMemo(() => {
    if (viewport && viewport.modules.length > 0) return viewport.modules;
    return DEFAULT_MODULES;
  }, [viewport]);

  const matchCount = viewport?.searchMatches.length ?? 0;

  return (
    <div id="profiler-panel" className="prof-panel">
      {/* Primary Control Toolbar */}
      <div className="prof-toolbar">
        <div className="prof-group">
          <select
            id="profiler-source-select"
            className="prof-select"
            value={sourceMode}
            aria-label="性能数据源"
            onChange={(ev) => void handleSwitchSource(ev.target.value as SourceMode)}
          >
            <option value="local">当前编辑器 (内存直通)</option>
            <option value="remote">远程设备 / Web 中转</option>
            <option value="playback" disabled={!playbackInfo}>
              文件回放{playbackInfo ? ` (${playbackInfo.fileName})` : ""}
            </option>
          </select>
        </div>

        {sourceMode === "remote" && (
          <div className="prof-group">
            <input
              id="profiler-remote-host"
              className="prof-input host"
              value={remoteHost}
              placeholder="目标 IP"
              disabled={remoteState !== "disconnected"}
              onChange={(ev) => setRemoteHost(ev.target.value)}
            />
            <input
              id="profiler-remote-port"
              className="prof-input port"
              type="number"
              min={1}
              max={65535}
              value={remotePort}
              disabled={remoteState !== "disconnected"}
              onChange={(ev) => {
                const n = Number(ev.target.value);
                if (Number.isFinite(n)) setRemotePort(n);
              }}
            />
            <button
              id="profiler-connect-btn"
              type="button"
              className={`prof-btn${remoteState !== "disconnected" ? " live" : " primary"}`}
              disabled={remoteState === "connecting"}
              onClick={() => void handleRemoteConnect()}
            >
              {remoteState === "connecting"
                ? "连接中…"
                : remoteState === "disconnected"
                ? "连接"
                : "断开"}
            </button>
            {remoteState !== "disconnected" &&
              (remoteInfo?.targetKind === "web_relay" || remoteInfo?.targetKind === "web-relay") && (
                <>
                  <select
                    id="profiler-instance-select"
                    className="prof-select"
                    value={selectedInstanceId}
                    onChange={(ev) => {
                      setSelectedInstanceId(ev.target.value);
                      void callWorker({
                        type: "remoteSelectInstance",
                        instanceId: ev.target.value,
                      });
                    }}
                  >
                    {remoteInstances.length === 0 ? (
                      <option value="">无在线浏览器实例</option>
                    ) : (
                      remoteInstances.map((inst) => (
                        <option key={inst.id} value={inst.id}>
                          {inst.label} ({inst.id})
                        </option>
                      ))
                    )}
                  </select>
                  <button
                    id="profiler-refresh-instances"
                    type="button"
                    className="prof-btn"
                    onClick={() => void callWorker({ type: "remoteListInstances" })}
                  >
                    刷新实例
                  </button>
                </>
              )}
          </div>
        )}

        <div className="prof-sep" />

        <div className="prof-group">
          {!capturing ? (
            <button
              id="profiler-start-btn"
              type="button"
              className="prof-btn primary"
              disabled={
                sourceMode === "playback" ||
                (sourceMode === "local" && !ready) ||
                (sourceMode === "remote" && remoteState !== "standby")
              }
              onClick={handleStartCapture}
            >
              <Icon name="play" size="sm" />
              <span>开始采集</span>
            </button>
          ) : (
            <button
              id="profiler-stop-btn"
              type="button"
              className="prof-btn live"
              onClick={() => void handleStopCapture()}
            >
              <Icon name="stop" size="sm" />
              <span>停止采集</span>
            </button>
          )}

          <button
            id="profiler-pause-btn"
            type="button"
            className={`prof-btn${paused ? " active" : ""}`}
            disabled={!capturing}
            onClick={handleTogglePause}
          >
            {paused ? "继续跟随" : "暂停浏览"}
          </button>

          <button
            id="profiler-record-btn"
            type="button"
            className={`prof-btn${recorderStats?.active ? " recording" : ""}`}
            disabled={!capturing}
            title="将采集流实时写入本机 .fprof（支持 showSaveFilePicker 或 OPFS，零 HTTP 上传）"
            onClick={() => void handleToggleRecord()}
          >
            <span className={`prof-rec-dot${recorderStats?.active ? " active" : ""}`} />
            <span>
              {recorderStats?.active
                ? `结束录制 (${formatBytesShort(recorderStats.bytesWritten)})`
                : "录制"}
            </span>
          </button>
        </div>

        <div className="prof-sep" />

        <div className="prof-group">
          <button
            id="profiler-save-btn"
            type="button"
            className="prof-btn"
            disabled={!viewport || viewport.totalFrames === 0}
            onClick={() => void handleSaveWindow()}
          >
            保存 .fprof
          </button>
          <button
            id="profiler-open-btn"
            type="button"
            className="prof-btn"
            onClick={() => fileInputRef.current?.click()}
          >
            打开录制
          </button>
          <input
            ref={fileInputRef}
            id="profiler-file-input"
            type="file"
            accept=".fprof,application/octet-stream"
            hidden
            onChange={handleFileInputChange}
          />
        </div>

        <div className="prof-spacer" />
      </div>

      {/* Secondary Category, Navigation & Search Bar */}
      <div className="prof-toolbar-sub">
        <div className="prof-group">
          <span style={{ color: "var(--text-muted)", fontSize: 10.5 }}>模块:</span>
          {modulesToRender.map((mod) => (
            <label key={mod.id} className="prof-cat-check">
              <input
                type="checkbox"
                checked={!disabledModules.has(mod.id)}
                onChange={() => handleToggleModule(mod.id)}
              />
              <span className="prof-cat-dot" style={{ background: mod.color }} />
              <span>{mod.name}</span>
            </label>
          ))}
        </div>

        <div className="prof-spacer" />

        <div className="prof-group">
          <button
            type="button"
            className={`prof-btn${brushMode ? " active" : ""}`}
            title="开启框选模式（也可按住 Shift + 左键拖动框选区间）"
            onClick={() => setBrushMode((v) => !v)}
          >
            框选
          </button>
          <button
            id="profiler-prev-frame"
            type="button"
            className="prof-btn icon-sm"
            aria-label="上一帧"
            title="上一帧"
            disabled={!viewport || viewport.totalFrames === 0}
            onClick={() => void handleStepFrame(-1)}
          >
            <Icon name="chevronLeft" size="sm" />
          </button>
          <button
            id="profiler-next-frame"
            type="button"
            className="prof-btn icon-sm"
            aria-label="下一帧"
            title="下一帧"
            disabled={!viewport || viewport.totalFrames === 0}
            onClick={() => void handleStepFrame(1)}
          >
            <Icon name="chevronRight" size="sm" />
          </button>
        </div>

        <div className="prof-group">
          <input
            id="profiler-search"
            type="search"
            className="prof-input search"
            placeholder="搜索 Scope / Pass..."
            value={searchQuery}
            onChange={(ev) => {
              setSearchQuery(ev.target.value);
              setSearchMatchIdx(0);
            }}
          />
          {searchQuery.trim().length > 0 && (
            <>
              <span className="prof-pill">
                {matchCount > 0 ? `${(searchMatchIdx % matchCount) + 1}/${matchCount}` : "0/0"}
              </span>
              <button
                id="profiler-search-prev"
                type="button"
                className="prof-btn icon-sm"
                aria-label="上一个匹配"
                disabled={matchCount === 0}
                onClick={() => handleStepSearchMatch(-1)}
              >
                <Icon name="chevronUp" size="sm" />
              </button>
              <button
                id="profiler-search-next"
                type="button"
                className="prof-btn icon-sm"
                aria-label="下一个匹配"
                disabled={matchCount === 0}
                onClick={() => handleStepSearchMatch(1)}
              >
                <Icon name="chevronDown" size="sm" />
              </button>
            </>
          )}
        </div>
      </div>

      {/* Offline Playback Scrub Bar */}
      {sourceMode === "playback" && playbackInfo && (
        <div id="profiler-playback-bar" className="prof-playback-bar">
          <button
            id="profiler-play-toggle"
            type="button"
            className={`prof-btn${playbackPlaying ? " live" : " primary"}`}
            onClick={() => setPlaybackPlaying((v) => !v)}
          >
            <Icon name={playbackPlaying ? "pause" : "play"} size="sm" />
            <span>{playbackPlaying ? "暂停" : "回放"}</span>
          </button>
          <input
            id="profiler-playback-scrub"
            type="range"
            min={playbackInfo.minTimeNs}
            max={Math.max(playbackInfo.minTimeNs + 1, playbackInfo.maxTimeNs)}
            value={Math.min(
              playbackInfo.maxTimeNs,
              Math.max(playbackInfo.minTimeNs, viewStartNs)
            )}
            onChange={(ev) => {
              const nextStart = Number(ev.target.value);
              const span = Math.max(10_000_000, viewSpanRef.current);
              setPlaybackPlaying(false);
              setViewStartNs(nextStart);
              setViewEndNs(nextStart + span);
            }}
          />
          <span className="prof-pill">
            {playbackInfo.indexed
              ? `按需索引 ${playbackInfo.loadedEntries}/${playbackInfo.totalEntries} 块 · 已读 ${formatBytesShort(
                  playbackInfo.bytesReadTotal
                )}`
              : `顺序加载 ${formatBytesShort(playbackInfo.bytesReadTotal)}`}
          </span>
        </div>
      )}

      {/* Unsaved Overwrite Protection Bar */}
      {pendingOverwriteAction && (
        <div id="profiler-unsaved-guard" className="prof-banner warn">
          <span>当前保留的采样历史尚未保存，继续操作将开启新会话并替换当前视图。</span>
          <button type="button" className="prof-btn primary" onClick={() => void handleSaveWindow()}>
            先保存 .fprof
          </button>
          <button
            id="profiler-confirm-overwrite"
            type="button"
            className="prof-btn"
            onClick={() => pendingOverwriteAction()}
          >
            确认覆盖并继续
          </button>
          <button
            type="button"
            className="prof-btn"
            onClick={() => setPendingOverwriteAction(null)}
          >
            取消
          </button>
        </div>
      )}

      {errorBanner && (
        <div id="profiler-error-banner" className="prof-banner error">
          <span>{errorBanner}</span>
          <div className="prof-spacer" />
          <button type="button" className="prof-btn" onClick={() => setErrorBanner(null)}>
            关闭
          </button>
        </div>
      )}

      {noticeBanner && !errorBanner && (
        <div id="profiler-notice-banner" className="prof-banner info">
          <span>{noticeBanner}</span>
          <div className="prof-spacer" />
          <button type="button" className="prof-btn icon-sm" aria-label="关闭提示" onClick={() => setNoticeBanner(null)}>
            <Icon name="close" size="sm" />
          </button>
        </div>
      )}

      {/* Full-Height Timeline Body (details & analysis live in right-dock ProfilerSidebarPanel) */}
      <div className="prof-body">
        <ProfilerTimelineCanvas
          viewport={viewport}
          viewStartNs={viewStartNs}
          viewEndNs={viewEndNs}
          selectedScopeUid={selectedScopeUid}
          selectedTimeNs={selectedTimeNs}
          brushedRange={brushedRange}
          brushMode={brushMode}
          onChangeView={(s, e, userInit) => {
            if (userInit && capturing) setPaused(true);
            setViewStartNs(s);
            setViewEndNs(e);
          }}
          onCanvasWidthChange={setCanvasWidthPx}
          onSelectScope={handleSelectScope}
          onSelectCurveTime={handleSelectCurveTime}
          onSelectRange={setBrushedRange}
          onJumpToFrame={handleJumpToFrame}
        />
      </div>

      {/* Bottom Status Bar */}
      <div className="prof-status-bar">
        <span>
          源:{" "}
          {sourceMode === "local"
            ? "本地内存直通"
            : sourceMode === "remote"
            ? `远端 ${remoteHost}:${remotePort} (${remoteState})`
            : `回放 ${playbackInfo?.fileName || ""}`}
        </span>
        {viewport && (
          <>
            <span>平台: {viewport.platformName}</span>
            <span>
              帧: {viewport.totalFrames} (已淘汰 {viewport.evictedFrames})
            </span>
            {(viewport.totalDroppedBatches > 0 || viewport.totalDroppedEvents > 0) && (
              <span className="prof-status-warn">
                <Icon name="warning" size="sm" />
                <span>丢弃 {viewport.totalDroppedBatches} 批 / {viewport.totalDroppedEvents} 事件</span>
              </span>
            )}
          </>
        )}
        <div className="prof-spacer" />
        {recorderStats?.active && (
          <span className="prof-status-rec">
            <span className="prof-rec-dot active" />
            <span>录制中 {formatBytesShort(recorderStats.bytesWritten)} ({recorderStats.sinkLabel})</span>
          </span>
        )}
      </div>
    </div>
  );
};
