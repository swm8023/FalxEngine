import React, { useRef, useState } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { Popover, Tooltip, type PopoverPlacement } from "@/components/ui";
import { nativeStatus, prepareToLeave, renderDocCommand, sendHost } from "@/core/nativeEngine";
import { useConsoleStore } from "@/core/consoleStore";
import { confirmDialog } from "@/core/dialogStore";
import { toast } from "@/core/toastStore";
import { useEditorStore } from "@/core/editorStore";
import { useViewState } from "@/core/navigation";
import { useViewportTools, tools, views } from "@/core/viewportTools";
import { DEBUG_VIEW_OPTIONS, type DebugViewMode } from "@/core/types";
import { NavigationSettings } from "./NavigationSettings";
import "./sceneToolbar.css";

const set = useViewportTools.setState;
const toolIcons: IconName[] = ["select", "move", "rotate", "scale"];
const toolKeys = "QWER";

export function ToolMenu({
  id,
  label,
  icon,
  text,
  children,
  active = false,
  placement = "bottom-start",
  hidePrimaryIcon = false,
}: {
  id: string;
  label: string;
  icon: IconName;
  text?: string;
  children: React.ReactNode;
  active?: boolean;
  placement?: PopoverPlacement;
  hidePrimaryIcon?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const btnRef = useRef<HTMLButtonElement>(null);

  return (
    <>
      <Tooltip content={label} placement="bottom" disabled={open}>
        <button
          ref={btnRef}
          id={id}
          type="button"
          className="vt-btn"
          aria-label={label}
          aria-haspopup="menu"
          aria-expanded={open}
          data-active={active}
          onClick={() => setOpen((v) => !v)}
        >
          {!hidePrimaryIcon && <Icon name={icon} size="md" className="vt-icon" />}
          {text && <span className="vt-btn-text">{text}</span>}
          <Icon name="chevronDown" size="sm" className="vt-down" />
        </button>
      </Tooltip>
      <Popover
        id={id + "-menu"}
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") btnRef.current?.focus({ preventScroll: true });
        }}
        anchorEl={btnRef.current}
        placement={placement}
        className="vt-menu"
        aria-label={label}
        onClick={(e) => {
          if ((e.target as Element).closest("button")) setOpen(false);
        }}
      >
        {children}
      </Popover>
    </>
  );
}

function RenderDocTools() {
  const [busy, setBusy] = useState(false);
  const ready = useEditorStore((s) => s.ready);
  const status = nativeStatus();
  if (!status || !ready) return null;
  const log = useConsoleStore.getState().push;
  const missing = !status.installed && !status.renderdoc;
  const tip = missing
    ? "请安装 RenderDoc 到 Program Files/RenderDoc 后重启"
    : status.renderdoc
    ? "RenderDoc 抓取场景帧"
    : status.preference
    ? "RenderDoc 接入失败，重启后重试"
    : "启用 RenderDoc 并重启";

  async function restart(enabled: boolean) {
    if (enabled && !status?.installed) {
      log("未找到 RenderDoc，请安装到 Program Files/RenderDoc 后重试", "warn");
      toast.warn("未找到 RenderDoc，请安装到 Program Files/RenderDoc 后重试");
      return;
    }
    const confirmed = await confirmDialog({
      title: enabled ? "启用 RenderDoc 并重启" : "关闭 RenderDoc 并重启",
      message: enabled
        ? "启用 RenderDoc 并重启编辑器？启用后可能影响性能。重启后需要重新定位画面，再点击一次抓帧。"
        : "关闭 RenderDoc 并重启编辑器？",
      confirmLabel: "重启编辑器",
      cancelLabel: "取消",
    });
    if (!confirmed) return;
    if (await prepareToLeave("重启")) sendHost("restart", { enabled });
  }

  async function action(op: "capture" | "recent" | "folder") {
    if (busy) return;
    if (op === "capture" && !status?.renderdoc) return restart(true);
    setBusy(true);
    try {
      const path = await renderDocCommand(op);
      if (path) {
        log("RenderDoc 已保存 " + path);
        toast.ok("RenderDoc 已保存抓帧");
      }
    } catch (err) {
      const msg = "RenderDoc · " + (err as Error).message;
      log(msg, "error");
      toast.error(msg);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="vt-renderdoc">
      <Tooltip content={tip} placement="bottom">
        <button
          type="button"
          id="vt-capture"
          className="vt-btn"
          disabled={busy || missing}
          data-tip={tip}
          aria-description={tip}
          aria-label="RenderDoc 抓帧"
          onClick={() => void action("capture")}
        >
          <Icon name="renderdoc" size="md" className="vt-icon" />
          <span className="vt-btn-text">{busy ? "抓帧中" : "抓帧"}</span>
        </button>
      </Tooltip>
      <ToolMenu
        id="vt-renderdoc-options"
        label="RenderDoc 选项"
        icon="chevronDown"
        hidePrimaryIcon
        placement="bottom-end"
        active={status.renderdoc}
      >
        {status.preference && (
          <button type="button" disabled={busy} onClick={() => void restart(false)}>
            关闭并重启
          </button>
        )}
        <button type="button" disabled={busy || missing} onClick={() => void action("recent")}>
          打开最近抓帧
        </button>
        <button type="button" disabled={busy} onClick={() => void action("folder")}>
          打开抓帧目录
        </button>
      </ToolMenu>
    </div>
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
        <input
          type="checkbox"
          checked={s.snap}
          onChange={(e) => set({ snap: e.target.checked })}
        />
      </label>
      {steps.map(([field, name, values]) => (
        <label key={field}>
          {name}
          <select
            value={s[field]}
            onChange={(e) => set({ [field]: +e.target.value, snap: true })}
          >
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
  const debugViewMode = useEditorStore((v) => v.debugViewMode);
  const setDebugViewMode = useEditorStore((v) => v.setDebugViewMode);
  const isPlaying = playStatus !== "editing";
  const choose = (tool: number) => set({ tool, clean: false });

  const focus = () => {
    const canvas = canvasRef.current;
    if (canvas && selected !== null) {
      bridge?.focusEntity?.(selected, canvas.clientWidth / canvas.clientHeight);
    }
  };

  const displays = [
    ["outline", "选中轮廓"],
    ["axes", "方向轴"],
    ["grid", "参考网格"],
    ["lights", "灯光辅助"],
    ["cameras", "相机视锥"],
    ["physics", "物理调试"],
    ["clean", "隐藏辅助 (G)"],
  ] as const;

  const space = (s.local ? "局部" : "世界") + " · " + (s.center ? "中心" : "轴心");
  const step =
    s.tool === 2 ? s.angleStep + "°" : s.tool === 3 ? String(s.scaleStep) : s.moveStep + " m";

  return (
    <div className="vt-shell">
      <div className="vt-bar" role="toolbar" aria-label="场景工具栏">
        {tools.map((name, i) => (
          <Tooltip key={name} content={name} shortcut={toolKeys[i]} placement="bottom">
            <button
              type="button"
              id={"tool-" + toolKeys[i]}
              className="vt-btn vt-tool"
              aria-label={name}
              aria-keyshortcuts={toolKeys[i]}
              aria-pressed={!flying && !isPlaying && s.tool === i}
              disabled={flying || isPlaying}
              onClick={() => choose(i)}
            >
              <Icon name={toolIcons[i]} size="md" className="vt-icon" />
            </button>
          </Tooltip>
        ))}

        <ToolMenu id="vt-compact" label="切换工具" icon={toolIcons[s.tool]} active>
          {tools.map((t, i) => (
            <button key={t} type="button" onClick={() => choose(i)}>
              <span className="vt-menu-item-left">
                <Icon name={toolIcons[i]} size="sm" />
                <span>{t}</span>
              </span>
              <kbd className="menu-kbd">{toolKeys[i]}</kbd>
            </button>
          ))}
          <hr />
          <SpaceSettings />
          <SnapSettings />
        </ToolMenu>

        <i className="vt-sep vt-wide" />

        <ToolMenu
          id="vt-space"
          label={space}
          icon={s.local ? "locate" : "globe"}
          text={s.local ? "局部" : "世界"}
          active={s.local || s.center}
        >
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

        <i className="vt-sep" />

        <Tooltip content="聚焦选中实体" shortcut="F" placement="bottom">
          <button
            id="vt-focus"
            className="vt-btn vt-square"
            type="button"
            aria-label="聚焦"
            disabled={selected === null || flying || isPlaying}
            onClick={focus}
          >
            <Icon name="focus" size="md" className="vt-icon" />
          </button>
        </Tooltip>

        <i className="vt-sep" />

        <div className="vt-flight">
          <Tooltip
            content={locked ? "退出漫游" : "锁定漫游"}
            shortcut="Esc"
            placement="bottom"
          >
            <button
              id="vt-fly"
              type="button"
              className="vt-btn"
              aria-label="锁定漫游"
              aria-pressed={locked}
              disabled={isPlaying}
              onClick={() => canvasRef.current?.dispatchEvent(new Event("falx-fly"))}
            >
              <Icon name={locked ? "lock" : "fly"} size="md" className="vt-icon" />
              {locked && <span className="vt-btn-text">漫游中</span>}
            </button>
          </Tooltip>
          <NavigationSettings onReset={reset} />
        </div>

        <div className="vt-gap" />

        <RenderDocTools />

        <select
          id="viewport-debug-view"
          className="vt-debug-select"
          aria-label="GBuffer / 材质调试视图"
          title="切换视口 GBuffer / 材质属性调试视图"
          value={debugViewMode}
          onChange={(ev) => setDebugViewMode(ev.target.value as DebugViewMode)}
        >
          {DEBUG_VIEW_OPTIONS.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>

        <ToolMenu
          id="vt-projection"
          label="投影与标准视图"
          icon={s.projection ? "planes" : "cube"}
          text={views[s.projection]}
          active={s.projection !== 0}
          placement="bottom-end"
        >
          {views.map((view, i) => (
            <button
              key={view}
              type="button"
              aria-pressed={s.projection === i}
              onClick={() => bridge?.setProjection?.(i)}
            >
              <span>{view}</span>
              <small>{i ? "正交" : ""}</small>
            </button>
          ))}
        </ToolMenu>

        <ToolMenu id="vt-display" label="视口显示" icon="eye" active={s.physics && !s.clean} placement="bottom-end">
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
