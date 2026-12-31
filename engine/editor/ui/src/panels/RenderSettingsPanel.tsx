import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { ColorInput } from "@/components/properties/ColorInput";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { PropertyRow } from "@/components/properties/PropertySheet";
import { ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { SliderInput } from "@/components/properties/SliderInput";
import { Badge, Banner, Button } from "@/components/ui";
import { useEditorStore } from "@/core/editorStore";
import { useWorkbenchStore } from "@/core/workbenchStore";
import {
  POST_GROUPS,
  countEffects,
  effectDefaults,
  effectEnabled,
  type Parameter,
} from "@/core/postProcess";
import {
  LIGHTING_PATH_OPTIONS,
  type LightingPath,
  type PostProcessSettings as Settings,
} from "@/core/types";
import "@/styles/renderSettings.css";
import { showVolume } from "./volume/workspace";

function validate(s: Settings): string | null {
  if (s.low_percent >= s.high_percent) return "低百分位必须小于高百分位";
  if (s.min_ev > s.max_ev) return "最低曝光不能高于最高曝光";
  if (s.focus_distance * 1000 <= s.focal_length) return "对焦距离必须大于焦距，请检查米与毫米的换算";
  return null;
}

const RGB_CHANNELS = ["R", "G", "B", "总控"] as const;

export const RenderSettingsPanel: React.FC<{ embedded?: boolean }> = ({ embedded = false }) => {
  const { bridge, ready, snapshot, syncFromBridge, activeTabId, activateTab, projectEpoch } =
    useEditorStore();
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

  const cancelPreview = () => {
    if (!previewing.current) return;
    previewing.current = false;
    setPreview(null);
    bridge?.setPostProcess(settings, false);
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

  function renderParameter(field: Parameter) {
    const [key, label, min, max, step = 0.01, unit, logarithmic] = field;
    const value = current[key];

    if (typeof value === "number") {
      const baseId = `pp-${key}`;
      return (
        <PropertyRow
          key={key}
          label={label}
          fieldKey={key}
          unit={unit}
          showLabelUnit={Boolean(unit)}
          rowClass="stack-narrow"
        >
          <SliderInput
            id={baseId}
            numberInputId={`${baseId}-number`}
            label={label}
            value={value}
            min={min}
            max={max}
            step={step}
            logarithmic={Boolean(logarithmic)}
            disabled={!ready}
            onPreview={(next) => void update({ [key]: next }, false)}
            onCommit={(next) => void update({ [key]: next }, true)}
            onCancel={cancelPreview}
          />
        </PropertyRow>
      );
    }

    // 3-channel RGB color vectors (fog_color, exterior_color, flare_tint) use unified HDR ColorInput.
    if (value.length === 3) {
      return (
        <PropertyRow
          key={key}
          label={label}
          fieldKey={key}
          typeLabel="color"
          rowClass="stack-xs"
        >
          <ColorInput
            id={`pp-${key}`}
            label={label}
            value={value}
            hdr={max > 1}
            maxChannel={max}
            disabled={!ready}
            onPreview={(next) => void update({ [key]: next.slice(0, 3) }, false)}
            onCommit={(next) => void update({ [key]: next.slice(0, 3) }, true)}
            onCancel={cancelPreview}
          />
        </PropertyRow>
      );
    }

    // 4-channel RGB + Master grading vectors render inside a compact subbox with unified SliderInputs.
    return (
      <div className="struct-subbox pp-grading-box" key={key}>
        <div className="subbox-head">
          <span className="subbox-title">{label}</span>
          <span className="subbox-sub">RGB + 总控</span>
        </div>
        <div className="subbox-body">
          {value.map((v, index) => {
            const chLabel = RGB_CHANNELS[index] ?? String(index);
            const sliderId = `pp-${key}-${index}`;
            const updateCh = (next: number, commit: boolean) => {
              const nextVec = [...value];
              nextVec[index] = next;
              update({ [key]: nextVec }, commit);
            };
            return (
              <PropertyRow
                key={index}
                label={chLabel}
                compactLabel
                rowClass="stack-narrow"
                fieldKey={`${key}.${index}`}
              >
                <SliderInput
                  id={sliderId}
                  numberInputId={`${sliderId}-number`}
                  label={`${label} ${chLabel}`}
                  value={v}
                  min={min}
                  max={max}
                  step={step}
                  disabled={!ready}
                  onPreview={(n) => updateCh(n, false)}
                  onCommit={(n) => updateCh(n, true)}
                  onCancel={cancelPreview}
                />
              </PropertyRow>
            );
          })}
        </div>
      </div>
    );
  }

  return (
    <section className="pp-panel" id="render-settings-panel" aria-label="项目设置 · 渲染">
      {!embedded && (
        <div className="panel-header">
          <span className="panel-title">项目设置 · 渲染</span>
          <span className="panel-header-spacer" />
          <Button variant="ghost" size="sm" id="pp-reset-all" onClick={() => update(defaults)}>
            全部重置
          </Button>
          <Button
            variant="ghost"
            size="sm"
            iconOnly
            title="收起右侧面板"
            onClick={() => close("right", false)}
          >
            <Icon name="chevronRight" size="sm" />
          </Button>
        </div>
      )}
      {embedded && (
        <div className="ps-subhead">
          <div>
            <div className="ps-subhead-title">渲染管线与后处理</div>
            <div className="ps-subhead-desc">配置光照路径、抗锯齿、阴影、泛光与色调映射基线。</div>
          </div>
          <Button variant="ghost" size="sm" id="pp-reset-all" onClick={() => update(defaults)}>
            <Icon name="reset" size="sm" />
            <span>全部重置</span>
          </Button>
        </div>
      )}

      <div className="pp-pipeline">
        <PropertyRow label="光照路径" fieldKey="lighting_path" description={lightingOption.summary}>
          <select
            id="render-lighting-path"
            aria-label="光照路径"
            value={lightingPath}
            disabled={!ready}
            title={lightingOption.summary}
            style={{ width: "100%", height: 24 }}
            onChange={(ev) => changeLightingPath(ev.target.value as LightingPath)}
          >
            {LIGHTING_PATH_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </PropertyRow>
        <div className="pp-pipeline-hint">{lightingOption.summary}</div>
        {bridge?.volume && (
          <div className="pp-pipeline-hint">
            后处理使用项目基线。查看视图的实际结果：
            <Button size="sm" variant="ghost" onClick={() => showVolume("debug")}>
              Volume Debugger
            </Button>
          </div>
        )}
      </div>

      <div className="pp-status">
        <div className="pp-status-title">
          <strong>后处理</strong>
          <Badge tone={countEffects(current) > 0 ? "accent" : undefined}>
            已配置 {countEffects(current)} 项
          </Badge>
        </div>
        <Button
          size="sm"
          id="pp-bypass"
          variant={bypass ? "primary" : "default"}
          aria-pressed={bypass}
          disabled={!ready}
          title="临时关闭主场景的所有后处理，不影响保存与发布"
          onClick={toggleBypass}
        >
          <Icon name={bypass ? "eyeOff" : "eye"} size="sm" />
          <span>{bypass ? "已旁路 · 恢复" : "临时旁路"}</span>
        </Button>
      </div>

      {activeTabId !== "scene" && (
        <div className="pp-alert-wrap">
          <Button size="sm" variant="ghost" onClick={() => activateTab("scene")}>
            返回主场景查看效果 →
          </Button>
        </div>
      )}
      {error && (
        <div className="pp-alert-wrap">
          <Banner tone="error">{error}</Banner>
        </div>
      )}
      {warning && (
        <div className="pp-alert-wrap">
          <Banner tone="warn">当前设备已回退，工程配置保留。{warning}</Banner>
        </div>
      )}

      <nav className="pp-nav" aria-label="后处理分组">
        {POST_GROUPS.map(({ title }, i) => (
          <Button
            size="sm"
            variant="ghost"
            key={title}
            onClick={() => document.getElementById("pp-group-" + i)?.scrollIntoView({ block: "start" })}
          >
            {title}
          </Button>
        ))}
      </nav>

      <div className="pp-list" key={projectEpoch}>
        {POST_GROUPS.map(({ title, effects }, i) => (
          <section id={"pp-group-" + i} key={title} className="pp-group-section">
            <h3>{title}</h3>
            {effects.map((effect) => {
              const { key, label, fields, hint } = effect;
              const enabled = effectEnabled(current, key);
              const visibleFields = fields.filter(
                ([field]) =>
                  key !== "exposure_mode" || current.exposure_mode === "auto" || field === "exposure_ev"
              );

              return (
                <ComponentCard
                  key={key}
                  title={label}
                  icon="sliders"
                  accentColor={enabled ? "var(--accent-hover)" : "var(--text-muted)"}
                  description={hint}
                  defaultCollapsed={!enabled}
                  expandWhen={enabled && visibleFields.length > 0}
                  headerPrefix={
                    key === "exposure_mode" ? undefined : (
                      <ToggleSwitch
                        id={`pp-${key}`}
                        label={label}
                        checked={enabled}
                        disabled={!ready}
                        onChange={(checked) => void update({ [key]: checked })}
                      />
                    )
                  }
                  headerActions={
                    <>
                      {key === "exposure_mode" && (
                        <select
                          id="pp-exposure_mode"
                          aria-label="曝光模式"
                          value={current.exposure_mode}
                          style={{ height: 20, fontSize: 11 }}
                          onChange={(e) =>
                            void update({
                              exposure_mode: e.target.value as Settings["exposure_mode"],
                            })
                          }
                        >
                          <option value="camera">沿用相机</option>
                          <option value="manual">手动曝光</option>
                          <option value="auto">自动曝光</option>
                        </select>
                      )}
                      <Button
                        variant="ghost"
                        size="micro"
                        id={`pp-reset-${key}`}
                        title={`恢复${label}默认值`}
                        aria-label={`恢复${label}默认值`}
                        onClick={() => void update(effectDefaults(effect, defaults))}
                      >
                        <Icon name="undo" size="sm" />
                      </Button>
                    </>
                  }
                >
                  {enabled ? (
                    <>
                      {key === "ao" && (
                        <PropertyRow label="质量" fieldKey="ao_full_res">
                          <select
                            id="pp-ao_full_res"
                            value={current.ao_full_res ? "full" : "half"}
                            style={{ width: "100%", height: 24 }}
                            onChange={(ev) =>
                              void update({ ao_full_res: ev.target.value === "full" })
                            }
                          >
                            <option value="half">半分辨率</option>
                            <option value="full">全分辨率</option>
                          </select>
                        </PropertyRow>
                      )}
                      {visibleFields.length > 0 ? (
                        visibleFields.map(renderParameter)
                      ) : (
                        <div className="pp-pipeline-hint">{hint || "该效果已启用，无额外参数。"}</div>
                      )}
                    </>
                  ) : (
                    <div className="pp-pipeline-hint">{hint || "开启左侧开关以配置参数。"}</div>
                  )}
                </ComponentCard>
              );
            })}
          </section>
        ))}
      </div>
    </section>
  );
};
