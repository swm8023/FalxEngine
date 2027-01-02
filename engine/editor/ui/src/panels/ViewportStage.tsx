import { MotionViewport } from "./MotionPreview";
import { AnimationWorkbench } from "./animation/AnimationWorkbench";
import { PlayDiagnostics } from "./animation/Diagnostics";
import { ViewportGizmoOverlay } from "./animation/ViewportGizmoOverlay";
import { useGraphDocuments } from "@/core/animationDocuments";
import { sendHost } from "@/core/nativeEngine";
import React, { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { useEditorStore } from "@/core/editorStore";
import { isAnyOverlayOpen } from "@/core/layerStack";
import { useStreamProgressStore } from "@/core/streamProgressStore";
import { Icon } from "@/components/Icon";
import { useContextMenuStore } from "@/components/ContextMenu";
import { PhysicsDebugOverlay, ViewportOverlay } from "./ViewportOverlay";
import { ViewportHud } from "./ViewportHud";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { PreviewViews } from "./PreviewViews";
import { SceneToolbar } from "./SceneToolbar";
import { useViewState } from "@/core/navigation";
import { TextureEditorView } from "./TextureEditorView";
import type { EditorInputEvent, ModelInspection } from "@/core/types";

const PLAY_KEY_CODES = new Set([
  "A","B","C","D","E","F","G","H","I","J","K","L","M","N","O","P","Q","R","S","T","U","V","W","X","Y","Z",
  "Digit0","Digit1","Digit2","Digit3","Digit4","Digit5","Digit6","Digit7","Digit8","Digit9",
  "Space","Enter","Escape","Backspace","Delete","Tab",
  "ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown",
  "ShiftLeft","ShiftRight","ControlLeft","ControlRight","AltLeft","AltRight",
  "F1","F2","F3","F4","F5","F6","F7","F8","F9","F10","F11","F12",
]);

function mapPlayKeyCode(code: string): string | null {
  if (!code) return null;
  const candidate = code.startsWith("Key") ? code.slice(3) : code;
  return PLAY_KEY_CODES.has(candidate) ? candidate : null;
}

function mapPlayButton(button: number): "left" | "right" | "middle" | null {
  if (button === 0) return "left";
  if (button === 2) return "right";
  if (button === 1) return "middle";
  return null;
}

interface ViewportStageProps {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
}

const ViewportStreamBadge: React.FC<{ ready: boolean }> = ({ ready }) => {
  const streamProgress = useStreamProgressStore((s) => s.progress);
  if (!ready || streamProgress.settled) return null;
  return (
    <div id="viewport-stream-badge" className="vp-pill" style={{ color: "var(--accent-text)" }}>
      异步流式加载 {streamProgress.loaded} /{" "}
      {streamProgress.loaded + streamProgress.queued + streamProgress.loading}…
    </div>
  );
};

export const ViewportStage: React.FC<ViewportStageProps> = ({ canvasRef }) => {
  const {
    bridge,
    ready,
    bootError,
    projectEpoch,
    snapshot,
    backendLabel,
    tabs,
    activeTabId,
    materialPreviewShape,
    playStatus,
    playFault,
    animationViewport,
    activateTab,
    closeTab,
    setMaterialPreviewShape,
    stopPlay,
    pollPlayState,
  } = useEditorStore(
    useShallow((s) => ({
      bridge: s.bridge,
      ready: s.ready,
      bootError: s.bootError,
      projectEpoch: s.projectEpoch,
      snapshot: s.snapshot,
      backendLabel: s.backendLabel,
      tabs: s.tabs,
      activeTabId: s.activeTabId,
      materialPreviewShape: s.materialPreviewShape,
      playStatus: s.playStatus,
      playFault: s.playFault,
      animationViewport: s.animationViewport,
      activateTab: s.activateTab,
      closeTab: s.closeTab,
      setMaterialPreviewShape: s.setMaterialPreviewShape,
      stopPlay: s.stopPlay,
      pollPlayState: s.pollPlayState,
    }))
  );
  const { focusMode, setFocusMode } = useWorkbenchStore();
  const startup = useStreamProgressStore((s) => s.startup);
  const shader = useStreamProgressStore((s) => s.shader);

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  const animation = activeTab.kind === "animation";
  const graphDocs = useGraphDocuments();
  const [modelInfo, setModelInfo] = useState<ModelInspection | null>(null);
  const activeTabRef = useRef<HTMLDivElement>(null);
  const tabsScrollRef = useRef<HTMLDivElement>(null);
  const [tabsOverflow, setTabsOverflow] = useState(false);

  useEffect(() => {
    activeTabRef.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeTabId]);

  useEffect(() => {
    const el = tabsScrollRef.current;
    if (!el) return;
    const check = () => {
      setTabsOverflow(el.scrollWidth - el.clientWidth - el.scrollLeft > 4);
    };
    check();
    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(check) : null;
    ro?.observe(el);
    el.addEventListener("scroll", check, { passive: true });
    return () => {
      ro?.disconnect();
      el.removeEventListener("scroll", check);
    };
  }, [tabs.length, activeTabId]);

  useEffect(() => {
    if (activeTab.kind !== "model" || !bridge) {
      setModelInfo(null);
      return;
    }
    setModelInfo(null);
    let active = true;
    void bridge
      .inspectModel(activeTab.uid)
      .then((insp) => {
        if (active) setModelInfo(insp);
      })
      .catch(() => {
        if (active) setModelInfo(null);
      });
    return () => {
      active = false;
    };
  }, [activeTab.kind, activeTab.uid, bridge]);

  const isMock = bridge?.mode === "mock";
  const isPlaying = playStatus !== "editing";
  const navigating = useViewState(s => s.flying);
  const sceneNavigation = ready && !isMock && activeTab.kind === "scene";
  const viewsRef = useRef<{ reset: () => void }>(null);
  const [renderScale, setRenderScale] = useState("auto");

  useEffect(() => {
    if (!isPlaying || !bridge) return;
    const timer = window.setInterval(() => pollPlayState(), 100);
    return () => window.clearInterval(timer);
  }, [isPlaying, bridge, pollPlayState]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!isPlaying || !bridge || !canvas) return;
    canvas.focus({ preventScroll: true });
    let composing = false;
    const toLocal = (ev: PointerEvent): [number, number] => {
      const rect = canvas.getBoundingClientRect();
      return [ev.clientX - rect.left, ev.clientY - rect.top];
    };
    const send = (ev: EditorInputEvent | EditorInputEvent[]) => {
      if (useEditorStore.getState().playStatus === "starting") return;
      try {
        bridge.pushInput(ev);
      } catch {}
    };
    const applyPieWindowCommands = () => {
      if (useEditorStore.getState().playStatus === "starting") return;
      const cmds = bridge.takePlayWindowCommands?.() ?? [];
      for (const cmd of cmds) {
        if (cmd.type === "set_cursor_visible") {
          canvas.style.cursor = cmd.visible ? "" : "none";
        } else if (cmd.type === "set_cursor_locked") {
          if (cmd.locked) {
            try {
              const maybePromise = canvas.requestPointerLock?.() as unknown as Promise<void> | undefined;
              maybePromise?.catch?.(() => {
                send({ type: "cursor_lock_changed", locked: false });
              });
            } catch {
              send({ type: "cursor_lock_changed", locked: false });
            }
          } else if (document.pointerLockElement === canvas) {
            document.exitPointerLock?.();
          }
        }
      }
    };
    const cmdTimer = window.setInterval(applyPieWindowCommands, 33);

    const onMove = (ev: PointerEvent) => {
      // With another button held, Pointer Events reports presses/releases as pointermove.
      if (ev.pointerType === "mouse" && ev.buttons && ev.button >= 0) {
        const button = mapPlayButton(ev.button);
        if (button) {
          const [x, y] = toLocal(ev);
          const bit = button === "left" ? 1 : button === "right" ? 2 : 4;
          send({ type: ev.buttons & bit ? "pointer_down" : "pointer_up", button, x, y });
        }
      }
      if (document.pointerLockElement === canvas) {
        if (ev.movementX || ev.movementY) {
          send({ type: "pointer_delta", dx: ev.movementX, dy: ev.movementY });
        }
        return;
      }
      const [x, y] = toLocal(ev);
      if (ev.pointerType === "touch") return send({ type: "touch_move", id: ev.pointerId, x, y });
      send({ type: "pointer_move", x, y });
    };
    const onDown = (ev: PointerEvent) => {
      canvas.focus({ preventScroll: true });
      const [x, y] = toLocal(ev);
      if (document.pointerLockElement !== canvas) {
        try { canvas.setPointerCapture(ev.pointerId); } catch {}
      }
      if (ev.pointerType === "touch") return send({ type: "touch_start", id: ev.pointerId, x, y });
      const button = mapPlayButton(ev.button);
      if (!button) return;
      send({ type: "pointer_down", button, x, y });
    };
    const onUp = (ev: PointerEvent) => {
      const [x, y] = toLocal(ev);
      if (ev.pointerType === "touch") return send({ type: "touch_end", id: ev.pointerId, x, y });
      const button = mapPlayButton(ev.button);
      if (!button) return;
      send({ type: "pointer_up", button, x, y });
    };
    const onCancel = (ev: PointerEvent) => {
      send(ev.pointerType === "touch" ? { type: "touch_cancel", id: ev.pointerId } : { type: "focus_lost" });
    };
    const onLeave = (ev: PointerEvent) => {
      if (ev.pointerType !== "touch" && document.pointerLockElement !== canvas) {
        send({ type: "pointer_leave" });
      }
    };
    const onWheel = (ev: WheelEvent) => {
      ev.preventDefault();
      const scale = ev.deltaMode === 1 ? 1 : ev.deltaMode === 2 ? 10 : 1 / 36;
      send({ type: "wheel", dx: -ev.deltaX * scale, dy: -ev.deltaY * scale });
    };
    const onCompositionStart = () => { composing = true; };
    const onCompositionEnd = (ev: CompositionEvent) => {
      composing = false;
      if (ev.data) send({ type: "text_input", text: ev.data });
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (
        ev.target instanceof Element &&
        ev.target.closest(".ag-play, .ag-editor, .ag-pose-surface, .ag-bar, .ag-transport, .ag-timeline, .ag-monitor, .ag-vgo-toolbar")
      ) {
        return;
      }
      if (composing || ev.isComposing || ev.key === "Process") return;
      // Do not steal keystrokes or exit Play Mode while an editor Modal/CommandPalette/Menu is open (except Shift+Esc).
      if (isAnyOverlayOpen(document) && !(ev.code === "Escape" && ev.shiftKey)) return;
      if (ev.code === "Escape") {
        if (ev.shiftKey) {
          ev.preventDefault();
          ev.stopPropagation();
          canvas.style.cursor = "";
          if (document.pointerLockElement === canvas) document.exitPointerLock?.();
          stopPlay();
          return;
        }
        if (document.pointerLockElement === canvas) {
          // First Esc unlocks pointer lock before exiting Play Mode.
          document.exitPointerLock?.();
          return;
        }
        const liveCaptured = useEditorStore.getState().pollPlayState()?.uiCapturedKeyboard ?? false;
        if (!liveCaptured) {
          ev.preventDefault();
          ev.stopPropagation();
          stopPlay();
          return;
        }
      }
      const batch: EditorInputEvent[] = [];
      const key = mapPlayKeyCode(ev.code);
      if (key) batch.push({ type: "key_down", key });
      if (ev.key && ev.key.length === 1 && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
        batch.push({ type: "text_input", text: ev.key });
      }
      if (batch.length) {
        ev.preventDefault();
        send(batch);
      }
    };
    const onKeyUp = (ev: KeyboardEvent) => {
      if (
        ev.target instanceof Element &&
        ev.target.closest(".ag-play, .ag-editor, .ag-pose-surface, .ag-bar, .ag-transport, .ag-timeline, .ag-monitor, .ag-vgo-toolbar")
      ) {
        return;
      }
      if (composing || ev.isComposing || ev.key === "Process") return;
      const key = mapPlayKeyCode(ev.code);
      if (key) send({ type: "key_up", key });
    };
    const onPointerLockChange = () => {
      const locked = document.pointerLockElement === canvas;
      send({ type: "cursor_lock_changed", locked });
    };
    const onPointerLockError = () => {
      send({ type: "cursor_lock_changed", locked: false });
    };
    const onFocus = () => send({ type: "window_focus_changed", focused: true });
    const onBlur = () => send({ type: "window_focus_changed", focused: false });

    canvas.addEventListener("pointermove", onMove);
    canvas.addEventListener("pointerdown", onDown);
    canvas.addEventListener("pointerup", onUp);
    canvas.addEventListener("pointercancel", onCancel);
    canvas.addEventListener("pointerleave", onLeave);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("compositionstart", onCompositionStart);
    canvas.addEventListener("compositionend", onCompositionEnd);
    window.addEventListener("compositionstart", onCompositionStart);
    window.addEventListener("compositionend", onCompositionEnd);
    window.addEventListener("keydown", onKeyDown, { capture: true });
    window.addEventListener("keyup", onKeyUp, { capture: true });
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    document.addEventListener("pointerlockchange", onPointerLockChange);
    document.addEventListener("pointerlockerror", onPointerLockError);
    return () => {
      window.clearInterval(cmdTimer);
      canvas.style.cursor = "";
      if (document.pointerLockElement === canvas) document.exitPointerLock?.();
      canvas.removeEventListener("pointermove", onMove);
      canvas.removeEventListener("pointerdown", onDown);
      canvas.removeEventListener("pointerup", onUp);
      canvas.removeEventListener("pointercancel", onCancel);
      canvas.removeEventListener("pointerleave", onLeave);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("compositionstart", onCompositionStart);
      canvas.removeEventListener("compositionend", onCompositionEnd);
      window.removeEventListener("compositionstart", onCompositionStart);
      window.removeEventListener("compositionend", onCompositionEnd);
      window.removeEventListener("keydown", onKeyDown, { capture: true });
      window.removeEventListener("keyup", onKeyUp, { capture: true });
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("pointerlockchange", onPointerLockChange);
      document.removeEventListener("pointerlockerror", onPointerLockError);
    };
  }, [isPlaying, bridge, canvasRef, stopPlay]);

  const quality = <select id="viewport-scale" value={renderScale} aria-label="视口渲染比例"
              title="自动采用项目推荐精度。更高比例会增加显存占用和渲染时间。"
              onChange={e => setRenderScale(e.target.value)}>
              <option value="auto">画质 · 自动</option>
              <option value="1">原生 100%</option>
              <option value="1.5">超采样 150%</option>
              <option value="2">超采样 200%</option>
            </select>;
  return (
    <>
      <div className="editor-tabbar">
        <div className={`editor-tabs-wrap${tabsOverflow ? " has-overflow" : ""}`}>
          <div id="editor-tabs" ref={tabsScrollRef} className="editor-tabs" role="tablist">
            {tabs.map((tab) => {
              const isActive = tab.id === activeTabId;
              const isDirtyAnim =
                tab.kind === "animation" && graphDocs[tab.uid]?.source !== graphDocs[tab.uid]?.saved;
              const otherCloseable = tabs.filter((t) => t.id !== "scene" && t.id !== tab.id);
              const allCloseable = tabs.filter((t) => t.id !== "scene");
              return (
                <div
                  key={tab.id}
                  ref={isActive ? activeTabRef : null}
                  title={tab.packagePath || tab.label}
                  role="tab"
                  tabIndex={0}
                  aria-selected={isActive}
                  data-tab={tab.id}
                  className={`editor-tab tab${isActive ? " active" : ""}`}
                  onClick={() => activateTab(tab.id)}
                  onKeyDown={(ev) => {
                    if (ev.key === "Enter" || ev.key === " ") {
                      ev.preventDefault();
                      activateTab(tab.id);
                    }
                  }}
                  onMouseDown={(ev) => {
                    if (ev.button === 1 && tab.id !== "scene") {
                      ev.preventDefault();
                    }
                  }}
                  onAuxClick={(ev) => {
                    if (ev.button === 1 && tab.id !== "scene") {
                      ev.preventDefault();
                      void closeTab(tab.id);
                    }
                  }}
                  onContextMenu={(ev) => {
                    ev.preventDefault();
                    useContextMenuStore.getState().show(
                      ev.clientX,
                      ev.clientY,
                      [
                        {
                          label: "关闭当前标签",
                          icon: "close",
                          disabled: tab.id === "scene",
                          onClick: () => void closeTab(tab.id),
                        },
                        {
                          label: "关闭其他标签",
                          disabled: otherCloseable.length === 0,
                          onClick: () => {
                            void (async () => {
                              for (const t of otherCloseable) await closeTab(t.id);
                            })();
                          },
                        },
                        {
                          label: "关闭全部非主场景标签",
                          disabled: allCloseable.length === 0,
                          onClick: () => {
                            void (async () => {
                              for (const t of allCloseable) await closeTab(t.id);
                            })();
                          },
                        },
                      ],
                      ev.currentTarget.ownerDocument
                    );
                  }}
                >
                  <span className="editor-tab-label">
                    {tab.label}
                    {isDirtyAnim ? " *" : ""}
                  </span>
                  {tab.id !== "scene" && (
                    <button
                      type="button"
                      className="tab-close editor-tab-close"
                      aria-label={`关闭 ${tab.label}`}
                      title="关闭标签 (中键)"
                      onClick={(ev) => {
                        ev.stopPropagation();
                        void closeTab(tab.id);
                      }}
                    >
                      <Icon name="close" size="sm" />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
        <div className="tabbar-meta">
          {!sceneNavigation && !isMock && activeTab.kind !== "texture" && quality}
          <span id="frame-stats" title={backendLabel} className={isMock ? "mock-badge" : "live-badge"}>
            {backendLabel}
          </span>
        </div>
      </div>

      {sceneNavigation && bridge && (
        <SceneToolbar canvasRef={canvasRef} quality={quality} reset={() => viewsRef.current?.reset()}>
          <PreviewViews key={projectEpoch + ":" + snapshot.activeScene} ref={viewsRef} bridge={bridge}
            scene={snapshot.activeScene} canvasRef={canvasRef} />
        </SceneToolbar>
      )}
      <div className={animation ? "viewport-stage ag-stage" : "viewport-stage"}>
        <div
          id="viewport-3d-wrap"
          className="viewport-wrap"
          hidden={activeTab.kind === "texture"}
        >
          <canvas id="viewport" tabIndex={0} ref={canvasRef} className="viewport-canvas"
            data-flying={!!navigating} data-scene={sceneNavigation} data-play-status={playStatus}
            data-render-scale={renderScale} aria-label={animation ? "角色动画预览" : activeTab.kind === "ui" ? "UI 只读预览" : "场景视口"} style={activeTab.kind === "ui" ? { pointerEvents: "none" } : undefined} />
          {sceneNavigation && bridge?.maps && <PhysicsDebugOverlay maps={bridge.maps} />}
          {sceneNavigation && !isPlaying && bridge && <ViewportOverlay canvasRef={canvasRef} bridge={bridge} />}
          {animation && animationViewport && animationViewport.overlay && (
            <ViewportGizmoOverlay
              data={animationViewport.overlay}
              selectedTarget={animationViewport.selectedTarget}
              hoveredBone={animationViewport.hoveredBone}
              onSelectTarget={animationViewport.onSelectTarget}
              onHoverBone={animationViewport.onHoverBone}
              mode={animationViewport.gizmoMode}
              onModeChange={animationViewport.onModeChange}
              showBones={animationViewport.showBones}
              onShowBonesChange={animationViewport.onShowBonesChange}
              showMaskHeatmap={animationViewport.showMaskHeatmap}
              onShowMaskHeatmapChange={animationViewport.onShowMaskHeatmapChange}
              readOnly={animationViewport.readOnly}
              livePie={animationViewport.livePie}
              onTranslateDelta={animationViewport.onTranslateDelta}
              onRotateDelta={animationViewport.onRotateDelta}
            />
          )}
          <div id="loading" className="loading-overlay" role="status" hidden={ready && !bootError}>
            {bootError ? `初始化失败: ${bootError}` : bridge?.mode === "native" ? "正在加载原生视口…" : startup}
            {bootError && <>
              <button className="btn" onClick={() => location.reload()}>重试</button>
              {bridge?.mode === "native" && !snapshot.dirty && <button className="btn" onClick={() => sendHost("cancel")}>返回连接页</button>}
            </>}
          </div>

          <div className="vp-hud-tl">
            {activeTab.kind === "model" && (
              <div id="model-editor-bar" style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <div className="vp-pill">
                  <strong style={{ color: "var(--kind-mesh)" }}>模型预览</strong>
                  <span className="pill-sep" />
                  <span>{modelInfo?.package_path || activeTab.packagePath}</span>
                </div>
                {modelInfo && (
                  <div className="vp-pill" style={{ fontFamily: "var(--font-mono)", color: "var(--text-secondary)" }}>
                    顶点 {modelInfo.vertex_count} · 三角面 {modelInfo.triangle_count} · 子资产 {modelInfo.sub_assets.length}
                  </div>
                )}
              </div>
            )}

            {activeTab.kind === "material" && (
              <div id="material-editor-bar" style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <div className="vp-pill">
                  <strong style={{ color: "var(--kind-material)" }}>材质预览</strong>
                  <span className="pill-sep" />
                  <span>{activeTab.packagePath}</span>
                </div>
                <button
                  id="mat-shape"
                  type="button"
                  className="btn vp-pill"
                  onClick={() =>
                    setMaterialPreviewShape(materialPreviewShape === "sphere" ? "cube" : "sphere")
                  }
                >
                  几何: {materialPreviewShape === "sphere" ? "球体" : "立方体"}
                </button>
                <div className="vp-pill" style={{ color: "var(--ok-text)" }}>
                  {snapshot.assets.find((a) => a.uid === activeTab.uid)?.subName ? "内嵌材质 · 只读" : "右侧编辑实时热更新"}
                </div>
              </div>
            )}
          </div>

          <div className="vp-hud-tr vp-focus-controls">
            <div className="vp-hud-tr-row">
              <ViewportStreamBadge ready={ready} />
              {ready && shader && (
                <div
                  id="viewport-shader-status"
                  className="vp-pill"
                  role="status"
                  style={{ color: shader.failed ? "var(--warn-text)" : "var(--accent-text)" }}
                >
                  <span className="shader-progress-label">{shader.message}</span>
                  {shader.failed && (
                    <button
                      id="retry-project-shaders"
                      className="btn xs"
                      type="button"
                      onClick={() => void bridge?.compileProjectShaders()}
                    >
                      重试
                    </button>
                  )}
                </div>
              )}
              {focusMode && (
                <button
                  id="btn-exit-focus"
                  type="button"
                  className="btn vp-pill vp-focus-exit"
                  onClick={() => setFocusMode(false)}
                >
                  退出专注模式 (Esc)
                </button>
              )}
            </div>
            {isPlaying && (
              <div
                id="play-mode-banner"
                data-status={playStatus}
                className="vp-pill"
                style={{
                  pointerEvents: "none",
                  borderColor: playStatus === "faulted" ? "var(--danger-border)" : "var(--ok-border)",
                  color: playStatus === "faulted" ? "var(--danger-text)" : "var(--ok-text)",
                }}
              >
                <strong>
                  {playStatus === "starting"
                    ? "正在准备 Play"
                    : playStatus === "faulted"
                    ? "Play Mode · Rust 行为异常"
                    : playStatus === "paused"
                    ? "Play Mode · 已暂停"
                    : "Play Mode · 运行中"}
                </strong>
                <span className="pill-sep" />
                <span>{playFault || <>Shift+Esc<span className="play-exit-hint"> 随时退出</span></>}</span>
              </div>
            )}
          </div>

          {activeTab.kind==="model" && modelInfo?.uid===activeTab.uid && bridge && !isMock &&
            !!(modelInfo.binding_error || modelInfo.info?.skins.length || modelInfo.animations.length || modelInfo.sub_assets.filter(s=>s.kind==="Mesh").length>1) &&
            <MotionViewport key={activeTab.uid} model={modelInfo} bridge={bridge} />}
          {isPlaying && bridge?.animationGraph && <PlayDiagnostics bridge={bridge} />}
          {!isPlaying && !animation && activeTab.kind !== "ui" && (
            <div className="vp-hud-bl">
              <span>{sceneNavigation
                ? navigating ? `WASD 移动 · Q/E 升降 · 滚轮调速 · ${navigating === "held" ? "松开右键退出" : "Esc 退出"}`
                  : "按住右键漫游　F 聚焦　G 辅助"
                : "拖动旋转视角 · 滚轮缩放 · 双击资源打开独立标签页"}</span>
            </div>
          )}

          {ready && !bootError && activeTab.kind === "scene" && bridge && (
            <ViewportHud
              bridge={bridge}
              projectEpoch={projectEpoch}
              activeScene={snapshot.activeScene}
            />
          )}
        </div>

        {activeTab.kind === "texture" && <TextureEditorView key={projectEpoch + ":" + activeTab.uid} uid={activeTab.uid} />}
        {animation && bridge && <AnimationWorkbench key={projectEpoch + ":" + activeTab.uid} uid={activeTab.uid} bridge={bridge} />}
      </div>
    </>
  );
};
