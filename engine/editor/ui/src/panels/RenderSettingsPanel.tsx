import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import { POST_GROUPS, countEffects, effectDefaults, effectEnabled, type Parameter } from "@/core/postProcess";
import {
  LIGHTING_PATH_OPTIONS,
  type LightingPath,
  type PostProcessSettings as Settings,
} from "@/core/types";
import "@/styles/renderSettings.css";
import { showVolume } from "./volume/workspace";

interface SliderProps {
  field: Parameter;
  value: number;
  index?: number;
  change: (value: number, commit: boolean) => boolean;
  report: (message: string) => void;
}

function Slider({ field, value, index, change, report }: SliderProps) {
  const [key, label, min, max, step = 0.01, unit, logarithmic] = field;
  const id = "pp-" + key + (index === undefined ? "" : "-" + index);
  const channel = index === undefined ? "" : ["R", "G", "B", "总控"][index];
  const name = (label + " " + channel).trim();
  const [draft, setDraft] = useState<string | null>(null);
  const dragging = useRef(false);
  const pending = useRef<number | null>(null);
  const escape = useRef(false);
  const amount = logarithmic ? Math.log(value / min) / Math.log(max / min) : (value - min) / (max - min);

  const finishDrag = () => {
    dragging.current = false;
    if (pending.current !== null) change(pending.current, true);
    pending.current = null;
  };

  return (
    <div className="pp-field" data-channel={channel}>
      <label htmlFor={id} title={name}>
        {channel || label} {unit && <small>{unit}</small>}
      </label>
      <input
        id={id}
        type="range"
        aria-label={name}
        aria-valuetext={String(value) + (unit || "")}
        min={logarithmic ? 0 : min}
        max={logarithmic ? 1000 : max}
        step={logarithmic ? 1 : step}
        value={logarithmic ? Math.round(amount * 1000) : value}
        style={{ "--fill": amount * 100 + "%" } as React.CSSProperties}
        onPointerDown={(ev) => {
          if (ev.button !== 0) return;
          dragging.current = true;
          ev.currentTarget.setPointerCapture(ev.pointerId);
        }}
        onChange={(ev) => {
          const raw = ev.currentTarget.valueAsNumber;
          const next = logarithmic ? Number((Math.round(min * (max / min) ** (raw / 1000) / step) * step).toFixed(4)) : raw;
          if (change(next, !dragging.current) && dragging.current) pending.current = next;
        }}
        onPointerUp={finishDrag}
        onLostPointerCapture={finishDrag}
      />
      <input
        id={id + "-number"}
        type="number"
        min={min}
        max={max}
        step={step}
        value={draft ?? Number(value.toPrecision(6))}
        aria-label={name + "数值"}
        title={name + " " + min + " – " + max + (unit || "")}
        onChange={(ev) => setDraft(ev.target.value)}
        onFocus={(ev) => ev.target.select()}
        onKeyDown={(ev) => {
          if (ev.key === "Enter" || ev.key === "Escape") {
            escape.current = ev.key === "Escape";
            ev.currentTarget.blur();
          }
        }}
        onBlur={(ev) => {
          const next = ev.currentTarget.valueAsNumber;
          if (!escape.current && draft !== null) {
            if (!Number.isFinite(next) || next < min || next > max) {
              report(name + "应在 " + min + " 到 " + max + " 之间");
            } else {
              change(next, true);
            }
          }
          escape.current = false;
          setDraft(null);
        }}
      />
    </div>
  );
}

function validate(s: Settings): string | null {
  if (s.low_percent >= s.high_percent) return "低百分位必须小于高百分位";
  if (s.min_ev > s.max_ev) return "最低曝光不能高于最高曝光";
  if (s.focus_distance * 1000 <= s.focal_length) return "对焦距离必须大于焦距，请检查米与毫米的换算";
  return null;
}

export const RenderSettingsPanel: React.FC = () => {
  const { bridge, ready, snapshot, syncFromBridge, activeTabId, activateTab, projectEpoch } = useEditorStore();
  const {
    lightingPath,
    postProcess: settings,
    postProcessDefaults: defaults,
    postProcessBypass: bypass,
  } = snapshot;
  const lightingOption =
    LIGHTING_PATH_OPTIONS.find((opt) => opt.value === lightingPath) ?? LIGHTING_PATH_OPTIONS[0];
  const [error, report] = useState<string | null>(null);
  const [warning, setWarning] = useState<string | null>(null);
  const [preview, setPreview] = useState<Settings | null>(null);
  const previewing = useRef(false);
  const current = preview ?? settings;
  const close = useWorkbenchStore((s) => s.setRegionOpen);

  // Only poll the small renderer status while this panel is showing the live
  // scene. A frame can fall back after its settings transaction has finished.
  useEffect(() => {
    setWarning(null);
    if (!ready || !bridge || bypass || activeTabId !== "scene" || !countEffects(settings)) return;
    const timer = window.setInterval(() => setWarning(bridge.postProcessWarning()), 600);
    return () => window.clearInterval(timer);
  }, [bridge, ready, bypass, activeTabId, settings]);

  useEffect(() => {
    report(null);
    setPreview(null);
    return () => {
      const state = useEditorStore.getState();
      if (previewing.current && state.projectEpoch === projectEpoch && state.ready) {
        state.bridge?.setPostProcess(state.snapshot.postProcess, false);
      }
      previewing.current = false;
    };
  }, [projectEpoch]);

  const update = (patch: Partial<Settings>, commit = true): boolean => {
    if (!bridge || !ready) return false;
    const next = { ...current, ...patch };
    const message = validate(next);
    if (message) {
      report(message);
      return false;
    }
    try {
      bridge.setPostProcess(next, commit);
      previewing.current = !commit;
      setPreview(commit ? null : next);
      if (commit) syncFromBridge();
      report(null);
      return true;
    } catch (err) {
      report((err as Error).message);
      return false;
    }
  };

  const changeLightingPath = (next: LightingPath) => {
    if (!bridge || !ready) return;
    try {
      bridge.setLightingPath(next);
      syncFromBridge();
      report(null);
    } catch (err) {
      report((err as Error).message);
    }
  };

  const toggleBypass = () => {
    if (!bridge) return;
    try {
      bridge.setPostProcessBypass(!bypass);
      syncFromBridge();
      report(null);
    } catch (err) {
      report((err as Error).message);
    }
  };

  function parameter(field: Parameter) {
    const [key, label] = field;
    const value = current[key];
    if (typeof value === "number") {
      return <Slider key={key} field={field} value={value} report={report}
        change={(next, commit) => update({ [key]: next }, commit)} />;
    }
    return (
      <div className="pp-vector" key={key}>
        <div className="pp-vector-title">{label}</div>
        {value.map((v, index) => (
          <Slider key={index} field={field} index={index} value={v} report={report}
            change={(next, commit) => {
              const color = [...value];
              color[index] = next;
              return update({ [key]: color }, commit);
            }} />
        ))}
      </div>
    );
  }

  return (
    <section className="pp-panel" id="render-settings-panel" aria-label="项目设置 · 渲染">
      <div className="panel-header">
        <span className="panel-title">项目设置 · 渲染</span>
        <span className="panel-header-spacer" />
        <button className="btn ghost xs" id="pp-reset-all" onClick={() => update(defaults)}>全部重置</button>
        <button className="btn ghost xs icon-only" title="收起右侧面板" onClick={() => close("right", false)}>
          <Icon name="chevronRight" size="sm" />
        </button>
      </div>
      <div className="pp-pipeline">
        <div className="pp-field">
          <label htmlFor="render-lighting-path" title={lightingOption.summary}>
            光照路径
          </label>
          <select
            id="render-lighting-path"
            aria-label="光照路径"
            value={lightingPath}
            disabled={!ready}
            title={lightingOption.summary}
            onChange={(ev) => changeLightingPath(ev.target.value as LightingPath)}
          >
            {LIGHTING_PATH_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </div>
        <div className="pp-pipeline-hint">{lightingOption.summary}</div>
        {bridge?.volume && <div className="pp-pipeline-hint">
          后处理使用项目基线。查看视图的实际结果
          <button className="btn xs ghost" onClick={() => showVolume("debug")}>Volume Debugger</button>
        </div>}
      </div>
      <div className="pp-status">
        <div>
          <strong>后处理</strong>
          <span>已配置 {countEffects(current)} 项</span>
        </div>
        <button className="btn xs" id="pp-bypass" aria-pressed={bypass} disabled={!ready}
          title="临时关闭主场景的所有后处理，不影响保存与发布" onClick={toggleBypass}>
          <Icon name={bypass ? "eyeOff" : "eye"} size="sm" />
          {bypass ? "已旁路 · 恢复" : "临时旁路"}
        </button>
      </div>
      {activeTabId !== "scene" && (
        <button className="btn ghost xs" onClick={() => activateTab("scene")}>返回主场景查看效果 →</button>
      )}
      {error && <div role="alert" className="pp-error">{error}</div>}
      {warning && <div role="status" className="pp-error">当前设备已回退，工程配置保留。{warning}</div>}
      <nav className="pp-nav" aria-label="后处理分组">
        {POST_GROUPS.map(({ title }, i) => (
          <button className="btn ghost xs" key={title}
            onClick={() => document.getElementById("pp-group-" + i)?.scrollIntoView({ block: "start" })}>
            {title}
          </button>
        ))}
      </nav>
      <div className="pp-list" key={projectEpoch}>
        {POST_GROUPS.map(({ title, effects }, i) => (
          <section id={"pp-group-" + i} key={title}>
            <h3>{title}</h3>
            {effects.map((effect) => {
              const { key, label, fields, hint } = effect;
              const enabled = effectEnabled(current, key);
              return (
                <div className={"pp-effect" + (enabled ? " enabled" : "")} key={key}>
                  <div className="pp-heading">
                    <label htmlFor={"pp-" + key} title={hint}>{label}</label>
                    {key === "exposure_mode" ? (
                      <select id="pp-exposure_mode" value={current.exposure_mode}
                        onChange={(e) => update({ exposure_mode: e.target.value as Settings["exposure_mode"] })}>
                        <option value="camera">沿用相机</option>
                        <option value="manual">手动曝光</option>
                        <option value="auto">自动曝光</option>
                      </select>
                    ) : (
                      <input type="checkbox" role="switch" id={"pp-" + key} checked={enabled}
                        onChange={(e) => update({ [key]: e.target.checked })} />
                    )}
                    <button className="btn ghost xs icon-only" id={"pp-reset-" + key}
                      title={"恢复" + label + "默认值"} onClick={() => update(effectDefaults(effect, defaults))}>
                      <Icon name="undo" size="sm" />
                    </button>
                  </div>
                  {enabled && (
                    <div className="pp-body">
                      {key === "ao" && (
                        <div className="pp-field">
                          <label htmlFor="pp-ao_full_res">质量</label>
                          <select id="pp-ao_full_res" value={current.ao_full_res ? "full" : "half"}
                            onChange={(ev) => update({ ao_full_res: ev.target.value === "full" })}>
                            <option value="half">半分辨率</option>
                            <option value="full">全分辨率</option>
                          </select>
                        </div>
                      )}
                      {fields.filter(([field]) =>
                        key !== "exposure_mode" || current.exposure_mode === "auto" || field === "exposure_ev"
                      ).map(parameter)}
                    </div>
                  )}
                </div>
              );
            })}
          </section>
        ))}
      </div>
    </section>
  );
};
