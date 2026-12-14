import React, { useRef } from "react";
import { useEditorStore } from "@/core/editorStore";
import { defaults, speeds, useNavigation, useViewState } from "@/core/navigation";
import { Icon } from "@/components/Icon";

export const NavigationSettings: React.FC<{ onReset: () => void }> = ({ onReset }) => {
  const prefs = useNavigation();
  const { free, flying } = useViewState();
  const panel = useRef<HTMLDivElement>(null);
  const hasCamera = useEditorStore(s => s.snapshot.scene?.entities.some(e => e.camera));
  const reset = () => {
    onReset();
    panel.current?.hidePopover();
  };
  return (
    <>
      <button id="nav-settings" type="button" className="btn xs" aria-label="视口相机设置"
        title="视口相机设置 · 右键 + WASD 漫游" popoverTarget="nav-panel"
        onClick={event => {
          const rect = event.currentTarget.getBoundingClientRect();
          const el = panel.current!;
          el.style.left = Math.max(4, Math.min(rect.left, window.innerWidth - 292)) + "px";
          el.style.top = Math.max(4, Math.min(rect.bottom + 5, window.innerHeight - 324)) + "px";
        }}>
        <Icon name="camera" size="sm" />{flying ? "漫游" : free ? "自由视角" : "视口"} · {prefs.speed} m/s
        <Icon name="chevronDown" size="sm" />
      </button>
      <div ref={panel} id="nav-panel" popover="auto" role="dialog" aria-label="视口相机设置">
        <div className="nav-row">
          <strong>视口相机</strong>
          <button className="btn ghost xs" onClick={() => useNavigation.setState(defaults)}>恢复默认设置</button>
        </div>
        <label className="nav-row">移动速度
          <select id="nav-speed" value={prefs.speed} onChange={e => useNavigation.setState({ speed: +e.target.value })}>
            {speeds.map(n => <option key={n} value={n}>{n} m/s</option>)}
          </select>
        </label>
        {([
          ["sensitivity", "鼠标灵敏度", 0.1, 3, 0.1],
          ["acceleration", "加速时间", 0, 1, 0.05],
          ["smoothing", "移动平滑", 0, 0.3, 0.01],
        ] as const).map(([key, label, min, max, step]) => (
          <label className="nav-row" key={key}>{label}
            <input type="range" min={min} max={max} step={step} value={prefs[key]} aria-label={label}
              onChange={e => useNavigation.setState({ [key]: +e.target.value })} />
            <span>{key === "sensitivity" ? prefs[key].toFixed(1) + "×" : prefs[key] ? Math.round(prefs[key] * 1000) + " ms" : "关"}</span>
          </label>
        ))}
        <label className="nav-row">反转 Y 轴
          <input id="nav-invert" type="checkbox" checked={prefs.invert}
            onChange={e => useNavigation.setState({ invert: e.target.checked })} />
        </label>
        <div className="nav-help">
          右键 + WASD 漫游 · Q 下降 · E 上升<br />
          Shift 三倍速 · 按住右键滚轮调速 · Esc 取消<br />
          Alt + 左键环绕 · 中键平移 · F 聚焦选中项
        </div>
        <button id="nav-reset-view" className="btn xs" disabled={!hasCamera} onClick={reset}>
          <Icon name="resetCam" size="sm" />回到主相机
        </button>
      </div>
    </>
  );
};
