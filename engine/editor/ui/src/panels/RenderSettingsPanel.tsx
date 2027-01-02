import React, { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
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
import { DEFAULT_SUN_CASCADES, SunCascadesSettings } from "./SunCascadesSettings";

export const RenderSettingsPanel: React.FC<{ embedded?: boolean }> = ({ embedded = false }) => {
  const { bridge, ready, snapshot, syncFromBridge, activeTabId, activateTab, projectEpoch, isReadOnly, playStatus } =
    useEditorStore();
  const {
    lightingPath,
    sunCascades: sun,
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
  const maps = bridge?.maps;
  const editing = ready && playStatus === "editing";
  const sunDisabled = !editing || !maps || !sun?.writable || isReadOnly;

  useEffect(() => {
    if (!editing || !maps || !sun) return;
    return maps.watchSunCascades(sun, syncFromBridge, report);
  }, [editing, maps, projectEpoch, activeTabId, sun?.token, sun?.activeCount, sun?.writable, syncFromBridge]);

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
            <div className="ps-subhead-title">渲染管线与画质设置</div>
            <div className="ps-subhead-desc">
              配置光照路径、时域抗锯齿、环境遮蔽、反射与运动模糊开关；艺术视觉参数在 Volume Profile 中编辑。
            </div>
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
            画质与管线开关保存在项目渲染设置中；雾效、曝光、调色、泛光、景深与镜头参数请在 Volume Profile 中编辑。查看视图实际结果：
            <Button size="sm" variant="ghost" onClick={() => showVolume("debug")}>
              Volume Debugger
            </Button>
          </div>
        )}
      </div>

      <SunCascadesSettings
        value={sun?.value ?? DEFAULT_SUN_CASCADES}
        activeCount={editing ? sun?.activeCount ?? null : null}
        resetKey={`${projectEpoch}:${sun?.token ?? ""}`}
        disabled={sunDisabled}
        onCommit={value => {
          if (sunDisabled || !maps || !sun) return;
          try {
            maps.setSunCascades(sun.token, value);
            syncFromBridge();
            report(null);
          } catch (err) {
            report((err as Error).message);
          }
        }}
      />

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

              return (
                <ComponentCard
                  key={key}
                  title={label}
                  icon="sliders"
                  accentColor={enabled ? "var(--accent-hover)" : "var(--text-muted)"}
                  description={hint}
                  defaultCollapsed={!enabled}
                  expandWhen={enabled && (key === "ao" || fields.length > 0)}
                  headerPrefix={
                    <ToggleSwitch
                      id={`pp-${key}`}
                      label={label}
                      checked={enabled}
                      disabled={!ready}
                      onChange={(checked) => void update({ [key]: checked })}
                    />
                  }
                  headerActions={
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
                      {key === "ssr" && (
                        <PropertyRow label="质量" fieldKey="ssr_full_res">
                          <select
                            id="pp-ssr_full_res"
                            value={current.ssr_full_res ? "full" : "half"}
                            style={{ width: "100%", height: 24 }}
                            onChange={(ev) =>
                              void update({ ssr_full_res: ev.target.value === "full" })
                            }
                          >
                            <option value="half">半分辨率</option>
                            <option value="full">全分辨率</option>
                          </select>
                        </PropertyRow>
                      )}
                      {fields.length > 0 ? (
                        fields.map(renderParameter)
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
