import React, { useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ToolMenu } from "./SceneToolbar";
import type { EngineBridge } from "@/core/engineBridge";
import type { ViewPose } from "@/core/types";
import { useConsoleStore } from "@/core/consoleStore";
import { useEditorStore } from "@/core/editorStore";
import { useViewState } from "@/core/navigation";

type Keyframe = ViewPose & { shot: string; cut?: boolean };
interface ViewList {
  scene: string;
  minimumDensity?: 1.5 | 2;
  aspect?: number;
  bookmarks: { id: string; label: string; pose: ViewPose }[];
  fps: number;
  frames: Keyframe[];
}

function validPose(p: ViewPose): boolean {
  return [p?.eye, p?.look_at].every(v => Array.isArray(v) && v.length === 3 && v.every(Number.isFinite))
    && [p?.fov_y, p?.near, p?.far].every(Number.isFinite);
}

function loadViews(bridge: EngineBridge, scene: string): ViewList | null {
  if (!bridge.previewCamera) return null;
  const bytes = bridge.readProjectFile("settings/views.json");
  if (!bytes?.length) return null;
  try {
    const views = JSON.parse(new TextDecoder().decode(bytes)) as ViewList;
    if (views.scene !== scene) return null;
    if (!views.bookmarks?.length || views.bookmarks.some(b => !b.id || !b.label || !validPose(b.pose))
        || (views.frames?.length && (!(views.fps > 0) || !Number.isFinite(views.fps)
          || views.frames.some(p => !validPose(p))))) {
      throw new Error("无效的镜头数据");
    }
    return views;
  } catch (error) {
    useConsoleStore.getState().push("无法读取 settings/views.json · " + String(error), "warn");
    return null;
  }
}

// Interpolate on the display clock without blending across editorial cuts.
function sample(frame: Keyframe, next: Keyframe | undefined, t: number): ViewPose {
  if (!next || next.cut || next.shot !== frame.shot) return frame;
  const mix = (a: number, b: number) => a + (b - a) * t;
  const point = (a: ViewPose["eye"], b: ViewPose["eye"]): ViewPose["eye"] =>
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])];
  return {
    ...frame, eye: point(frame.eye, next.eye), look_at: point(frame.look_at, next.look_at),
    fov_y: mix(frame.fov_y, next.fov_y),
    focus: frame.focus && next.focus ? mix(frame.focus, next.focus) : frame.focus,
  };
}

export const PreviewViews: React.FC<{
  ref: React.Ref<{ reset: () => void }>;
  bridge: EngineBridge; scene: string; canvasRef: React.RefObject<HTMLCanvasElement | null>;
}> = ({ ref, bridge, scene, canvasRef }) => {
  const views = useMemo(() => loadViews(bridge, scene), [bridge, scene]);
  const [selected, setSelected] = useState("");
  const [playing, setPlaying] = useState(false);
  const free = useViewState(s => s.free);
  const cursor = useRef(0);
  const params = useMemo(() => new URLSearchParams(location.search), []);
  const [immersive, setImmersive] = useState(() => params.get("screen") === "1");
  const initialView = useRef(false);
  const timeline = useRef<HTMLInputElement>(null);
  const readout = useRef<HTMLOutputElement>(null);

  const showTime = (seconds: number) => {
    if (!views || !timeline.current || !readout.current) return;
    timeline.current.value = String(Math.min(views.frames.length - 1, Math.round(seconds * views.fps)));
    const format = (value: number) =>
      Math.floor(value / 60) + ":" + String(Math.floor(value % 60)).padStart(2, "0");
    const text = format(seconds) + " / " + format(views.frames.length / views.fps);
    if (readout.current.value !== text) readout.current.value = text;
  };

  // Keep the live canvas mounted. Moving it to a dialog can drop its GPU
  // surface, invalidate editor input handlers and interrupt camera playback.
  useEffect(() => {
    const wrap = canvasRef.current?.parentElement;
    if (!immersive || !views || !wrap) return;
    const controls = wrap.querySelector(".vp-views");
    const aspect = views.aspect;
    wrap.classList.add("vp-immersive");
    if (aspect && Number.isFinite(aspect) && aspect > 0)
      wrap.style.setProperty("--vp-aspect", String(aspect));
    let timeout = 0;
    const wake = (event?: Event) => {
      if (event instanceof PointerEvent) wrap.classList.remove("vp-keyboard");
      wrap.classList.remove("vp-quiet");
      clearTimeout(timeout);
      timeout = window.setTimeout(() => wrap.classList.add("vp-quiet"), 2200);
    };
    const keyboard = (event: KeyboardEvent) => {
      if (useViewState.getState().flying || event.defaultPrevented) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setImmersive(false);
        return;
      }
      wrap.classList.add("vp-keyboard");
      wake();
      if (event.ctrlKey || event.metaKey || event.altKey || event.target instanceof HTMLSelectElement
          || event.target instanceof HTMLInputElement) return;
      if (event.code === "Space" && views.frames?.length && !(event.target instanceof HTMLButtonElement)) {
        event.preventDefault();
        if (!event.repeat) setPlaying(p => !p);
      }
    };
    wake();
    showTime(cursor.current);
    wrap.addEventListener("pointermove", wake);
    wrap.addEventListener("pointerdown", wake);
    controls?.addEventListener("focusin", wake);
    window.addEventListener("keydown", keyboard, true);
    return () => {
      clearTimeout(timeout);
      wrap.classList.remove("vp-immersive", "vp-quiet", "vp-keyboard");
      wrap.style.removeProperty("--vp-aspect");
      wrap.removeEventListener("pointermove", wake);
      wrap.removeEventListener("pointerdown", wake);
      controls?.removeEventListener("focusin", wake);
      window.removeEventListener("keydown", keyboard, true);
    };
  }, [immersive, views, canvasRef]);

  // A project can recommend supersampling for its scene views. Manual
  // viewport settings take precedence, and other tabs keep their own scale.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !views?.minimumDensity) return;
    canvas.dataset.minimumDensity = String(views.minimumDensity);
    return () => { delete canvas.dataset.minimumDensity; };
  }, [canvasRef, views]);

  const show = (pose: ViewPose, cut: boolean) => {
    try {
      bridge.previewCamera?.(pose, cut);
      return true;
    } catch (error) {
      useConsoleStore.getState().push(String(error), "error");
      return false;
    }
  };

  useEffect(() => {
    if (initialView.current || !views || !params.get("view")) return;
    initialView.current = true;
    const mark = views.bookmarks.find(b => b.id === params.get("view"));
    if (mark && show(mark.pose, true)) setSelected(mark.id);
  }, [params, views]);

  useEffect(() => {
    if (!playing || !views?.frames?.length) return;
    const { frames, fps } = views;
    const start = performance.now() - cursor.current * 1000;
    const canvas = canvasRef.current;
    let handle = 0;
    let lastFrame = -1;
    const pause = () => setPlaying(false);
    const unsubscribe = useViewState.subscribe(state => { if (state.free) pause(); });
    const tick = (now: number) => {
      cursor.current = Math.max(0, (now - start) / 1000);
      const position = cursor.current * fps;
      showTime(Math.min(cursor.current, frames.length / fps));
      const index = Math.min(frames.length - 1, Math.floor(position));
      const frame = frames[index];
      const cut = lastFrame < 0 || frames[lastFrame].shot !== frame.shot || (!!frame.cut && lastFrame !== index);
      if (cut) setSelected(frame.shot);
      lastFrame = index;
      if (!show(sample(frame, frames[index + 1], position - index), cut) || position >= frames.length) {
        cursor.current = 0;
        pause();
        return;
      }
      handle = requestAnimationFrame(tick);
    };
    handle = requestAnimationFrame(tick);
    canvas?.addEventListener("pointerdown", pause);
    canvas?.addEventListener("wheel", pause);
    return () => {
      cancelAnimationFrame(handle);
      unsubscribe();
      canvas?.removeEventListener("pointerdown", pause);
      canvas?.removeEventListener("wheel", pause);
    };
  }, [views, playing, canvasRef, bridge]);

  const choose = (key: string) => {
    setPlaying(false);
    cursor.current = 0;
    showTime(0);
    try {
      const entities = useEditorStore.getState().snapshot.scene?.entities ?? [];
      const pose = key ? views?.bookmarks.find(v => v.id === key)?.pose
        : bridge.maps ? bridge.maps.command<ViewPose>("main_camera")
        : entities.find(e => e.camera?.is_main)?.camera ?? entities.find(e => e.camera)?.camera;
      if (pose && show(pose, true)) setSelected(key);
    } catch (error) {
      useConsoleStore.getState().push(String(error), "error");
    }
  };
  // Both reset controls stop playback and clear the selected bookmark.
  useImperativeHandle(ref, () => ({ reset: () => choose("") }));
  if (!views) return null;
  const seek = (index: number) => {
    const frame = views.frames[index];
    if (!frame) return;
    setPlaying(false);
    cursor.current = index / views.fps;
    showTime(cursor.current);
    if (show(frame, true)) setSelected(frame.shot);
  };
  const controls = (
    <div className="vp-pill vp-views">
      <select id="view-bookmarks" aria-label="预览机位" value={free ? "__free" : selected} onChange={e => choose(e.target.value)}>
        {free && <option value="__free" disabled>自由视角</option>}
        <option value="">主相机</option>
        {views.bookmarks.map(b => <option key={b.id} value={b.id}>{b.label}</option>)}
      </select>
      {!!views.frames?.length && (
        <button id="play-views" type="button" aria-pressed={playing}
          onClick={() => setPlaying(p => !p)}>{playing ? "暂停" : cursor.current > 0 ? "继续" : "播放镜头"}</button>
      )}
      <button id="reset-views" type="button" title="回到场景主相机" onClick={() => choose("")}>复位</button>
      {immersive && !!views.frames?.length && (
        <div className="vp-timeline">
          <input ref={timeline} id="view-timeline" type="range" aria-label="预览镜头帧"
            min={0} max={views.frames.length - 1} step={1} defaultValue={0}
            onPointerDown={() => setPlaying(false)} onChange={e => seek(Number(e.target.value))} />
          <output ref={readout} aria-live="off" htmlFor="view-timeline" />
        </div>
      )}
      <button id="immersive-views" type="button" aria-pressed={immersive}
        title={immersive ? "退出沉浸预览 (Esc)" : "按项目画幅预览，移动鼠标显示控件"}
        onClick={() => { setImmersive(v => !v); canvasRef.current?.focus({ preventScroll: true }); }}>
        {immersive ? "退出 (Esc)" : "沉浸预览"}
      </button>
    </div>
  );
  const wrap = canvasRef.current?.parentElement;
  return immersive && wrap ? createPortal(<div className="vp-hud-tr">{controls}</div>, wrap)
    : <ToolMenu id="vt-views" label={"机位 · " + (free ? "自由视角" : views.bookmarks.find(b => b.id === selected)?.label ?? "主相机")} icon="camera">
        {controls}
      </ToolMenu>;
};
