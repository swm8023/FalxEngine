import React, { useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Popover, Tooltip } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { defaults, speeds, useNavigation, useViewState } from "@/core/navigation";

export const NavigationSettings: React.FC<{ onReset: () => void }> = ({ onReset }) => {
  const prefs = useNavigation();
  const flying = useViewState((v) => !!v.flying);
  const [open, setOpen] = useState(false);
  const btnRef = useRef<HTMLButtonElement>(null);
  const hasCamera = useEditorStore((s) => s.snapshot.scene?.entities.some((e) => e.camera));

  const reset = () => {
    onReset();
    setOpen(false);
  };

  return (
    <>
      <Tooltip content="漫游速度与相机设置" placement="bottom" disabled={open || flying}>
        <button
          ref={btnRef}
          id="nav-settings"
          type="button"
          className="vt-btn vt-nav-btn"
          aria-label="视口相机设置"
          aria-expanded={open}
          disabled={flying}
          onClick={() => setOpen((v) => !v)}
        >
          <span>{prefs.speed} m/s</span>
          <Icon name="chevronDown" size="sm" className="vt-down" />
        </button>
      </Tooltip>
      <Popover
        id="nav-panel"
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") btnRef.current?.focus({ preventScroll: true });
        }}
        anchorEl={btnRef.current}
        placement="bottom-start"
        className="vt-menu nav-popover"
        role="dialog"
        aria-label="视口相机设置"
      >
        <div className="nav-row">
          <strong>视口相机</strong>
          <button
            type="button"
            className="btn ghost xs"
            onClick={() => useNavigation.setState(defaults)}
          >
            恢复默认设置
          </button>
        </div>
        <label className="nav-row">
          移动速度
          <select
            id="nav-speed"
            value={prefs.speed}
            onChange={(e) => useNavigation.setState({ speed: +e.target.value })}
          >
            {speeds.map((n) => (
              <option key={n} value={n}>
                {n} m/s
              </option>
            ))}
          </select>
        </label>
        {(
          [
            ["sensitivity", "鼠标灵敏度", 0.1, 3, 0.1],
            ["acceleration", "加速时间", 0, 1, 0.05],
            ["smoothing", "移动平滑", 0, 0.3, 0.01],
          ] as const
        ).map(([key, label, min, max, step]) => (
          <label className="nav-row" key={key}>
            {label}
            <input
              type="range"
              min={min}
              max={max}
              step={step}
              value={prefs[key]}
              aria-label={label}
              onChange={(e) => useNavigation.setState({ [key]: +e.target.value })}
            />
            <span>
              {key === "sensitivity"
                ? prefs[key].toFixed(1) + "×"
                : prefs[key]
                ? Math.round(prefs[key] * 1000) + " ms"
                : "关"}
            </span>
          </label>
        ))}
        <label className="nav-row">
          反转 Y 轴
          <input
            id="nav-invert"
            type="checkbox"
            checked={prefs.invert}
            onChange={(e) => useNavigation.setState({ invert: e.target.checked })}
          />
        </label>
        <div className="nav-help">
          按住右键漫游 · 点击纸飞机锁定 · Esc 退出
          <br />
          WASD 移动 · Q/E 升降 · Shift 加速 · 滚轮调速
          <br />
          Alt + 左键环绕 · 中键平移 · F 聚焦选中项
        </div>
        <button
          id="nav-reset-view"
          type="button"
          className="btn xs"
          disabled={!hasCamera}
          onClick={reset}
        >
          <Icon name="camera" size="sm" />
          <span>回到主相机</span>
        </button>
      </Popover>
    </>
  );
};
