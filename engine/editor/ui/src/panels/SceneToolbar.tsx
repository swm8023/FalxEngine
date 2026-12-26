import React, { useRef } from "react";
import { nativeStatus, prepareToLeave, renderDocCommand, sendHost } from "@/core/nativeEngine";
import { useConsoleStore } from "@/core/consoleStore";
import { useEditorStore } from "@/core/editorStore";
import { useViewState } from "@/core/navigation";
import { useViewportTools, tools, views } from "@/core/viewportTools";
import { NavigationSettings } from "./NavigationSettings";
import "./sceneToolbar.css";

const icons = {
  planes: "M3 4h18v16H3zM8 4v16M16 4v16M3 12h18",
  cube: "M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10",
  select: "M4 3l16 9-7 1 4.5 6-3.5 2.5-4.3-6.2L6 20Z",
  move: "M12 2v20M2 12h20M9 5l3-3 3 3M9 19l3 3 3-3M5 9l-3 3 3 3M19 9l3 3-3 3",
  rotate: "M3 11a9 9 0 1 1 2 7M3 4v7h7M12 11v2",
  scale: "M3 14h7v7H3zM14 3h7v7h-7zM10 14l4-4M8 4H4v4M16 20h4v-4",
  focus:
    "M3 9V5a2 2 0 0 1 2-2h4M15 3h4a2 2 0 0 1 2 2v4M21 15v4a2 2 0 0 1-2 2h-4M9 21H5a2 2 0 0 1-2-2v-4M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Z",
  fly: "M21 3L2 11l8 3 3 8zM10 14L21 3",
  lock: "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
  down: "M6 9l6 6 6-6",
  eye: "M2 12Q12-4 22 12Q12 28 2 12ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Z",
  camera: "M3 7h4l2-3h6l2 3h4v13H3zM16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0Z",
  globe: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM2 12h20M12 2Q4 12 12 22Q20 12 12 2Z",
  snap: "M3 4h5v10a4 4 0 1 0 8 0V4h5v10a9 9 0 1 1-18 0zM3 8h5M16 8h5",
  local: "M4 20L19 5M15 5h4v4M4 4v16h16M1 7l3-3 3 3M17 17l3 3-3 3",
  play: "M7 5l12 7-12 7Z",
  pause: "M7 5h4v14H7zM13 5h4v14h-4z",
  stop: "M6 6h12v12H6z",
};
type Glyph = keyof typeof icons;
function Glyph({ name }: { name: Glyph }) {
  return (
    <svg aria-hidden="true" className={"vt-icon vt-" + name} viewBox="0 0 24 24">
      <path d={icons[name]} />
    </svg>
  );
}
const set = useViewportTools.setState;
const glyphs: Glyph[] = ["select", "move", "rotate", "scale"];
const key = "QWER";

function RenderDocTools() {
  const [busy, setBusy] = React.useState(false);
  const ready = useEditorStore((s) => s.ready);
  const status = nativeStatus();
  if (!status || !ready) return null;
  const log = useConsoleStore.getState().push;
  const missing = !status.installed && !status.renderdoc;
  const tip = missing ? "请安装 RenderDoc 到 Program Files/RenderDoc 后重启"
    : status.renderdoc ? "RenderDoc 抓取场景帧"
    : status.preference ? "RenderDoc 接入失败，重启后重试" : "启用 RenderDoc 并重启";
  async function restart(enabled: boolean) {
    if (enabled && !status?.installed) {
      log("未找到 RenderDoc，请安装到 Program Files/RenderDoc 后重试", "warn");
      return;
    }
    if (!window.confirm(enabled
      ? "启用 RenderDoc 并重启编辑器？启用后可能影响性能。重启后需要重新定位画面，再点击一次抓帧。"
      : "关闭 RenderDoc 并重启编辑器？")) return;
    if (await prepareToLeave("重启")) sendHost("restart", { enabled });
  }
  async function action(op: "capture" | "recent" | "folder") {
    if (busy) return;
    if (op === "capture" && !status?.renderdoc) return restart(true);
    setBusy(true);
    try {
      const path = await renderDocCommand(op);
      if (path) log("RenderDoc 已保存 " + path);
    } catch (err) {
      log("RenderDoc · " + (err as Error).message, "error");
    } finally { setBusy(false); }
  }
  return <div className="vt-renderdoc">
    <button type="button" id="vt-capture" disabled={busy || missing}
      data-tip={tip} aria-description={tip}
      aria-label="RenderDoc 抓帧" onClick={() => void action("capture")}>
      <svg className="vt-icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h5l2-3h4l2 3h5v14H3z M16 13a4 4 0 1 1-8 0 4 4 0 0 1 8 0"/></svg>
      {busy ? "抓帧中" : "抓帧"}
    </button>
    <ToolMenu id="vt-renderdoc-options" label="RenderDoc 选项" icon="down" active={status.renderdoc}>
      {status.preference && <button disabled={busy} onClick={() => void restart(false)}>关闭并重启</button>}
      <button disabled={busy || missing} onClick={() => void action("recent")}>打开最近抓帧</button>
      <button disabled={busy} onClick={() => void action("folder")}>打开抓帧目录</button>
    </ToolMenu>
  </div>;
}

export function ToolMenu({
  id,
  label,
  icon,
  text,
  children,
  active = false,
}: {
  id: string;
  label: string;
  icon: Glyph;
  text?: string;
  children: React.ReactNode;
  active?: boolean;
}) {
  const pop = useRef<HTMLDivElement>(null);
  return (
    <>
      <button
        id={id}
        type="button"
        aria-label={label}
        data-tip={label}
        data-active={active}
        popoverTarget={id + "-menu"}
        onClick={(event) => {
          const box = event.currentTarget.getBoundingClientRect();
          const panel = pop.current!;
          panel.style.left = Math.max(6, Math.min(box.left, window.innerWidth - 228)) + "px";
          panel.style.top = Math.max(4, Math.min(box.bottom + 5, window.innerHeight - 330)) + "px";
        }}
      >
        <Glyph name={icon} />
        {text && <span>{text}</span>}
        <Glyph name="down" />
      </button>
      <div
        ref={pop}
        popover="auto"
        id={id + "-menu"}
        className="vt-menu"
        aria-label={label}
        onClick={(e) => {
          if ((e.target as Element).closest("button")) pop.current?.hidePopover();
        }}
      >
        {children}
      </div>
    </>
  );
}

function SnapSettings() {
  const s = useViewportTools();
  const steps = [
    ["moveStep", "移动 (m)", [0.01, 0.05, 0.1, 0.25, 0.5, 1, 5]],
    ["angleStep", "旋转 (°)", [1, 5, 10, 15, 30, 45, 90]],
    ["scaleStep", "缩放", [0.01, 0.05, 0.1, 0.25, 0.5, 1]],
  ] as const;
  return (
    <>
      <label>
        启用吸附
        <input type="checkbox" checked={s.snap} onChange={(e) => set({ snap: e.target.checked })} />
      </label>
      {steps.map(([field, name, values]) => (
        <label key={field}>
          {name}
          <select value={s[field]} onChange={(e) => set({ [field]: +e.target.value, snap: true })}>
            {values.map((v) => (
              <option key={v}>{v}</option>
            ))}
          </select>
        </label>
      ))}
      <small>按住 Shift 临时关闭吸附并微调</small>
    </>
  );
}
function SpaceSettings() {
  const { local, center } = useViewportTools();
  return (
    <>
      <label>
        坐标空间
        <select value={+local} onChange={(e) => set({ local: !!+e.target.value })}>
          <option value="0">世界</option>
          <option value="1">局部</option>
        </select>
      </label>
      <label>
        变换中心
        <select value={+center} onChange={(e) => set({ center: !!+e.target.value })}>
          <option value="0">轴心</option>
          <option value="1">包围盒中心</option>
        </select>
      </label>
    </>
  );
}

export function SceneToolbar({
  canvasRef,
  reset,
  quality,
  children,
}: {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
  reset: () => void;
  quality: React.ReactNode;
  children: React.ReactNode;
}) {
  const s = useViewportTools();
  const flight = useViewState((v) => v.flying);
  const flying = !!flight;
  const locked = flight === "locked";
  const bridge = useEditorStore((v) => v.bridge);
  const selected = useEditorStore((v) => v.selectedEntityId);
  const playStatus = useEditorStore((v) => v.playStatus);
  const startPlay = useEditorStore((v) => v.startPlay);
  const togglePausePlay = useEditorStore((v) => v.togglePausePlay);
  const stopPlay = useEditorStore((v) => v.stopPlay);
  const isPlaying = playStatus !== "editing";
  const choose = (tool: number) => set({ tool, clean: false });
  const focus = () => {
    const canvas = canvasRef.current;
    if (canvas && selected !== null) bridge?.focusEntity?.(selected, canvas.clientWidth / canvas.clientHeight);
  };
  const displays = [
    ["outline", "选中轮廓"],
    ["axes", "方向轴"],
    ["grid", "参考网格"],
    ["lights", "灯光辅助"],
    ["cameras", "相机视锥"],
    ["clean", "隐藏辅助 (G)"],
  ] as const;
  const space = (s.local ? "局部" : "世界") + " · " + (s.center ? "中心" : "轴心");
  const step = s.tool === 2 ? s.angleStep + "°" : s.tool === 3 ? String(s.scaleStep) : s.moveStep + " m";
  return (
    <div className="vt-shell">
      <div className="vt-bar" role="toolbar" aria-label="场景工具栏">
        {tools.map((name, i) => (
          <button
            key={name}
            type="button"
            id={"tool-" + key[i]}
            className="vt-tool"
            aria-label={name}
            data-tip={name + " (" + key[i] + ")"}
            aria-keyshortcuts={key[i]}
            aria-pressed={!flying && !isPlaying && s.tool === i}
            disabled={flying || isPlaying}
            onClick={() => choose(i)}
          >
            <Glyph name={glyphs[i]} />
          </button>
        ))}
        <ToolMenu id="vt-compact" label="切换工具" icon={glyphs[s.tool]} active>
          {tools.map((t, i) => (
            <button key={t} onClick={() => choose(i)}>
              <Glyph name={glyphs[i]} />
              {t}
              <kbd>{key[i]}</kbd>
            </button>
          ))}
          <hr />
          <SpaceSettings />
          <SnapSettings />
        </ToolMenu>
        <i className="vt-wide" />
        <ToolMenu id="vt-space" label={space} icon={s.local ? "local" : "globe"} active={s.local || s.center}>
          <SpaceSettings />
        </ToolMenu>
        <ToolMenu
          id="vt-snap"
          label={"吸附 · " + (s.snap ? step : "关闭")}
          icon="snap"
          active={s.snap}
          text={s.snap ? step : undefined}
        >
          <SnapSettings />
        </ToolMenu>
        <i />
        <button
          id="vt-focus"
          className="vt-square"
          type="button"
          aria-label="聚焦"
          data-tip="聚焦 (F)"
          disabled={selected === null || flying || isPlaying}
          onClick={focus}
        >
          <Glyph name="focus" />
        </button>
        <i />
        <div className="vt-flight">
          <button
            id="vt-fly"
            aria-label="锁定漫游"
            aria-pressed={locked}
            disabled={isPlaying}
            data-tip={locked ? "退出漫游 (Esc)" : "锁定漫游 · Esc 退出"}
            onClick={() => canvasRef.current?.dispatchEvent(new Event("falx-fly"))}
          >
            <Glyph name={locked ? "lock" : "fly"} />
            {locked && "漫游中"}
          </button>
          <NavigationSettings onReset={reset} />
        </div>
        <i />
        <div className="vt-play-group" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
          {!isPlaying ? (
            <button
              id="vt-play"
              type="button"
              aria-label="运行场景 (Play)"
              data-tip="原地运行当前场景 (PIE)"
              style={{ color: "#4ade80", display: "inline-flex", alignItems: "center", gap: 4, padding: "0 8px" }}
              onClick={() => void startPlay()}
            >
              <Glyph name="play" />
              <span>Play</span>
            </button>
          ) : (
            <>
              <button
                id="vt-pause"
                type="button"
                aria-label={playStatus === "paused" ? "继续运行" : "暂停运行"}
                aria-pressed={playStatus === "paused"}
                disabled={playStatus === "starting" || playStatus === "faulted"}
                data-tip={playStatus === "paused" ? "继续运行 (Resume)" : "暂停运行 (Pause)"}
                style={{ display: "inline-flex", alignItems: "center", gap: 4, padding: "0 8px" }}
                onClick={togglePausePlay}
              >
                <Glyph name={playStatus === "paused" ? "play" : "pause"} />
                <span>{playStatus === "paused" ? "Resume" : "Pause"}</span>
              </button>
              <button
                id="vt-stop"
                type="button"
                aria-label="停止运行 (Stop)"
                data-tip="停止 Play Mode 并恢复编辑场景 (Shift+Esc)"
                style={{ color: "#f87171", display: "inline-flex", alignItems: "center", gap: 4, padding: "0 8px" }}
                onClick={stopPlay}
              >
                <Glyph name="stop" />
                <span>Stop</span>
              </button>
              <span
                id="vt-play-status"
                data-status={playStatus}
                style={{
                  fontSize: 11,
                  padding: "2px 6px",
                  borderRadius: 4,
                  background:
                    playStatus === "faulted"
                      ? "rgba(239,68,68,0.22)"
                      : playStatus === "paused"
                      ? "rgba(250,204,21,0.2)"
                      : "rgba(74,222,128,0.18)",
                  color:
                    playStatus === "faulted"
                      ? "#fca5a5"
                      : playStatus === "paused"
                      ? "#fde047"
                      : "#86efac",
                }}
              >
                {playStatus === "starting" ? "正在准备" : playStatus === "faulted" ? "行为异常" : playStatus === "paused" ? "已暂停" : "运行中"}
              </span>
            </>
          )}
        </div>
        <div className="vt-gap" />
        <RenderDocTools />
        <ToolMenu
          id="vt-projection"
          label="投影与标准视图"
          icon={s.projection ? "planes" : "cube"}
          text={views[s.projection]}
          active={s.projection !== 0}
        >
          {views.map((view, i) => (
            <button key={view} aria-pressed={s.projection === i} onClick={() => bridge?.setProjection?.(i)}>
              {view}
              <small>{i ? "正交" : ""}</small>
            </button>
          ))}
        </ToolMenu>
        <ToolMenu id="vt-display" label="视口显示" icon="eye">
          {displays.map(([k, name]) => (
            <label key={k}>
              {name}
              <input
                type="checkbox"
                checked={s[k]}
                onChange={(e) => set({ clean: false, [k]: e.target.checked })}
              />
            </label>
          ))}
          <hr />
          <label>画质{quality}</label>
        </ToolMenu>
        {children}
      </div>
    </div>
  );
}
