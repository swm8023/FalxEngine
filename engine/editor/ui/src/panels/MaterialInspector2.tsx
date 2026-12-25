import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { ScrubberInput } from "@/components/ScrubberInput";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import {
  applyTextureBinding,
  buildInspectorGroups,
  cloneAuthoring,
  detectGhostTextures,
  detectSrgbMismatches,
  effectiveParamValue,
  filterSurfaceShaders,
  groupSurfaceShaders,
  isFieldOverridden,
  resetFieldToParent,
  resolveActiveReflection,
  sliceMixVecChannels,
  updateMixVecChannel,
  type SchemaControlItem,
} from "@/core/materialSchema";
import type {
  MaterialBlendMode,
  MaterialCullMode,
  MaterialDepthCompare,
  MaterialInspectionV2,
  MaterialTomlV2,
  ParamValue,
  UiWidgetKind,
  VariantValue,
} from "@/core/types";

const rgbToHex = (rgb: number[]) =>
  "#" +
  rgb
    .slice(0, 3)
    .map((v) => Math.round(Math.max(0, Math.min(1, v)) * 255).toString(16).padStart(2, "0"))
    .join("");

const hexToRgb = (hex: string): [number, number, number] => [
  parseInt(hex.slice(1, 3), 16) / 255,
  parseInt(hex.slice(3, 5), 16) / 255,
  parseInt(hex.slice(5, 7), 16) / 255,
];

const CollapsibleCard: React.FC<{
  title: string;
  badge?: string;
  defaultCollapsed?: boolean;
  children: React.ReactNode;
}> = ({ title, badge, defaultCollapsed = false, children }) => {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  return (
    <div className={`prop-card${collapsed ? " collapsed" : ""}`}>
      <div className="prop-card-head" onClick={() => setCollapsed((v) => !v)}>
        <Icon name={collapsed ? "chevronRight" : "chevronDown"} size="sm" />
        <span className="prop-card-title">{title}</span>
        {badge && <span className="prop-card-badge">{badge}</span>}
      </div>
      {!collapsed && <div className="prop-card-body">{children}</div>}
    </div>
  );
};

export const MaterialInspector2: React.FC<{
  uid: string;
  embedded?: boolean;
  showDescriptions?: boolean;
}> = ({ uid, embedded = false, showDescriptions: _showDescriptions = false }) => {
  const {
    bridge,
    snapshot,
    stateVersion,
    shaderSchemas,
    shaderErrors,
    syncFromBridge,
    refreshShaderSchemas,
    openAssetTab,
  } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);
  const [inspection, setInspection] = useState<MaterialInspectionV2 | null>(null);
  const [showInactive, setShowInactive] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);

  const pendingMatRef = useRef<MaterialTomlV2 | null>(null);
  const rafRef = useRef<number>(0);
  const syncTimerRef = useRef<number>(0);

  useEffect(() => {
    if (!bridge) return;
    if (shaderSchemas.shaders.length === 0) refreshShaderSchemas();
    try {
      setInspection(bridge.inspectMaterial(uid));
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  }, [bridge, uid, stateVersion, shaderSchemas.shaders.length, refreshShaderSchemas, pushLog]);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      if (syncTimerRef.current) window.clearTimeout(syncTimerRef.current);
    };
  }, [uid]);

  const shader = useMemo(() => {
    if (!inspection) return null;
    return (
      shaderSchemas.shaders.find((s) => s.uid === inspection.resolved.shader_uid) ??
      shaderSchemas.shaders.find((s) => s.name === "StandardLit") ??
      shaderSchemas.shaders[0] ??
      null
    );
  }, [inspection, shaderSchemas.shaders]);

  const applyUpdate = (nextAuthoring: MaterialTomlV2, syncNow: boolean) => {
    if (!bridge) return;
    try {
      bridge.updateMaterial(uid, nextAuthoring);
      setInspection(bridge.inspectMaterial(uid));
      if (syncNow) {
        if (syncTimerRef.current) {
          window.clearTimeout(syncTimerRef.current);
          syncTimerRef.current = 0;
        }
        syncFromBridge();
      } else {
        if (syncTimerRef.current) window.clearTimeout(syncTimerRef.current);
        syncTimerRef.current = window.setTimeout(() => {
          syncTimerRef.current = 0;
          syncFromBridge();
        }, 120);
      }
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  };

  const commit = (next: MaterialTomlV2) => {
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    pendingMatRef.current = null;
    applyUpdate(next, true);
  };

  const commitCoalesced = (next: MaterialTomlV2) => {
    pendingMatRef.current = next;
    if (!rafRef.current) {
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const latest = pendingMatRef.current;
        pendingMatRef.current = null;
        if (latest) applyUpdate(latest, false);
      });
    }
  };

  if (!inspection) {
    return <div className="empty-state">无法加载 Material 2.0 检查信息</div>;
  }

  const { authoring, resolved, inheritance_chain, effective_lock_static_switches } = inspection;
  const isChild = Boolean(authoring.parent);
  const textures = snapshot.assets.filter((a) => a.kind === "Texture");
  const selectableShaders = filterSurfaceShaders(shaderSchemas.shaders, snapshot.assets);
  const shaderGroups = groupSurfaceShaders(selectableShaders);
  const currentShaderSelectable = selectableShaders.some((s) => s.uid === resolved.shader_uid);
  const currentShaderSchema = shaderSchemas.shaders.find((s) => s.uid === resolved.shader_uid);
  const nonSurfaceWarning =
    !currentShaderSelectable &&
    Boolean(currentShaderSchema) &&
    ((currentShaderSchema?.domain ?? "surface") !== "surface" || Boolean(currentShaderSchema?.hidden));
  const asset = snapshot.assets.find((a) => a.uid === uid);
  const activeError = shaderErrors[resolved.shader_uid];

  const { capabilities, activeTextureNames } = resolveActiveReflection(
    shader,
    resolved.keywords,
    resolved.render_state
  );
  const groups = shader
    ? buildInspectorGroups(
        shader,
        resolved.keywords,
        resolved.render_state,
        effective_lock_static_switches || shader.lock_static_switches,
        showInactive
      )
    : [];
  const ghostTextures = detectGhostTextures(authoring, shader, resolved.keywords, resolved.render_state);
  const srgbMismatches = detectSrgbMismatches(shader, inspection.texture_diagnostics);
  const srgbMismatchBySlot = new Map(srgbMismatches.map((m) => [m.slot, m]));

  const setParam = (name: string, val: ParamValue, drag = false) => {
    const next = cloneAuthoring(authoring);
    next.params = next.params ?? {};
    next.params[name] = val;
    if (drag) commitCoalesced(next);
    else commit(next);
  };

  const setKeyword = (name: string, val: VariantValue) => {
    const next = cloneAuthoring(authoring);
    next.keywords = next.keywords ?? {};
    next.keywords[name] = val;
    commit(next);
  };

  const setRenderStateField = <K extends keyof NonNullable<MaterialTomlV2["render_state"]>>(
    key: K,
    val: NonNullable<MaterialTomlV2["render_state"]>[K]
  ) => {
    const next = cloneAuthoring(authoring);
    next.render_state = { ...(next.render_state ?? {}), [key]: val };
    if (key === "blend") {
      const isMask = val === "mask";
      next.keywords = { ...(next.keywords ?? {}), USE_ALPHA_MASK: isMask };
    }
    commit(next);
  };

  const renderOverrideControls = (
    category: "param" | "texture" | "keyword" | "render_state",
    key: string,
    enableDefault: () => void
  ) => {
    if (!isChild) return null;
    const overridden = isFieldOverridden(inspection, category, key);
    return (
      <span style={{ display: "inline-flex", alignItems: "center", gap: 4, marginRight: 4 }}>
        <input
          type="checkbox"
          title={overridden ? "已覆写父材质（取消勾选重置为继承）" : "继承父材质（勾选以覆写）"}
          checked={overridden}
          onChange={(e) => {
            if (e.target.checked) {
              enableDefault();
            } else {
              commit(resetFieldToParent(authoring, category, key));
            }
          }}
        />
        {overridden && (
          <button
            type="button"
            className="btn ghost xs"
            title="重置为父材质值 (Reset to Parent)"
            onClick={() => commit(resetFieldToParent(authoring, category, key))}
            style={{ padding: "0 4px", fontSize: 10 }}
          >
            ↺
          </button>
        )}
      </span>
    );
  };

  const renderParamWidget = (item: Extract<SchemaControlItem, { kind: "param" }>) => {
    const { schema, layout, active } = item;
    const val = effectiveParamValue(resolved.params, layout);
    const overridden = isChild && isFieldOverridden(inspection, "param", layout.name);
    const widget: UiWidgetKind = schema.widget;
    const dimStyle: React.CSSProperties = !active
      ? { opacity: 0.5, borderLeft: "2px dashed var(--border-subtle)", paddingLeft: 6 }
      : overridden
      ? { borderLeft: "2px solid var(--accent-primary, #38bdf8)", paddingLeft: 6 }
      : {};

    const labelNode = (
      <span className="field-label" title={schema.tooltip || layout.name} style={{ display: "flex", alignItems: "center" }}>
        {renderOverrideControls("param", layout.name, () => setParam(layout.name, val))}
        <span>{schema.display_name}</span>
      </span>
    );

    if (typeof widget === "object" && "color" in widget && (val.type === "vec4" || val.type === "vec3")) {
      const rgba = val.type === "vec4" ? val.value : [val.value[0], val.value[1], val.value[2], 1.0];
      const maxC = widget.color.hdr ? Math.max(1, rgba[0], rgba[1], rgba[2]) : 1;
      const normalized = [rgba[0] / maxC, rgba[1] / maxC, rgba[2] / maxC];
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <input
              id={`mat2-param-${layout.name}`}
              type="color"
              value={rgbToHex(normalized)}
              onChange={(e) => {
                const [r, g, b] = hexToRgb(e.target.value);
                if (val.type === "vec4") {
                  setParam(layout.name, { type: "vec4", value: [r * maxC, g * maxC, b * maxC, rgba[3]] });
                } else {
                  setParam(layout.name, { type: "vec3", value: [r * maxC, g * maxC, b * maxC] });
                }
              }}
            />
            {val.type === "vec4" && (
              <ScrubberInput
                id={`mat2-param-${layout.name}-a`}
                axis="a"
                value={rgba[3]}
                step={0.01}
                onChange={(a) =>
                  setParam(layout.name, { type: "vec4", value: [rgba[0], rgba[1], rgba[2], Math.max(0, Math.min(1, a))] }, true)
                }
              />
            )}
            {widget.color.hdr && (
              <ScrubberInput
                id={`mat2-param-${layout.name}-hdr`}
                axis="I"
                value={maxC}
                step={0.1}
                onChange={(intensity) => {
                  const scale = Math.max(0, intensity);
                  if (val.type === "vec4") {
                    setParam(layout.name, { type: "vec4", value: [normalized[0] * scale, normalized[1] * scale, normalized[2] * scale, rgba[3]] }, true);
                  } else {
                    setParam(layout.name, { type: "vec3", value: [normalized[0] * scale, normalized[1] * scale, normalized[2] * scale] }, true);
                  }
                }}
              />
            )}
          </div>
        </div>
      );
    }

    if (typeof widget === "object" && "slider" in widget && (val.type === "f32" || val.type === "i32" || val.type === "u32")) {
      const step = val.type === "f32" ? Math.max(0.001, (widget.slider.max - widget.slider.min) / 100) : 1;
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <div className="range-row">
            <input
              id={`mat2-param-${layout.name}`}
              type="range"
              min={widget.slider.min}
              max={widget.slider.max}
              step={step}
              value={val.value}
              onChange={(e) => {
                const n = Number(e.target.value);
                setParam(layout.name, { type: val.type, value: val.type === "f32" ? n : Math.round(n) } as ParamValue, true);
              }}
            />
            <span className="range-val">{val.type === "f32" ? val.value.toFixed(2) : val.value}</span>
          </div>
        </div>
      );
    }

    if (typeof widget === "object" && "enum" in widget && (val.type === "u32" || val.type === "i32")) {
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <select
            id={`mat2-param-${layout.name}`}
            value={val.value}
            onChange={(e) => setParam(layout.name, { type: val.type, value: Number(e.target.value) } as ParamValue)}
          >
            {widget.enum.labels.map((lbl, idx) => (
              <option key={lbl} value={idx}>
                {lbl}
              </option>
            ))}
          </select>
        </div>
      );
    }

    if (widget === "channel_mask" && (val.type === "u32" || val.type === "i32")) {
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <div style={{ display: "flex", gap: 6 }}>
            {(["R", "G", "B", "A"] as const).map((ch, bit) => {
              const on = Boolean(val.value & (1 << bit));
              return (
                <label key={ch} style={{ display: "inline-flex", alignItems: "center", gap: 2, fontSize: 11 }}>
                  <input
                    type="checkbox"
                    checked={on}
                    onChange={(e) => {
                      const nextMask = e.target.checked ? val.value | (1 << bit) : val.value & ~(1 << bit);
                      setParam(layout.name, { type: val.type, value: nextMask } as ParamValue);
                    }}
                  />
                  {ch}
                </label>
              );
            })}
          </div>
        </div>
      );
    }

    if (typeof widget === "object" && "mix_vec" in widget) {
      const comps = sliceMixVecChannels(val);
      return (
        <div key={layout.name} style={{ ...dimStyle, marginBottom: 6 }}>
          <div className="field-grid" style={{ marginBottom: 2 }}>
            {labelNode}
            <span style={{ fontSize: 10, color: "var(--text-muted)" }}>MIXVEC</span>
          </div>
          {widget.mix_vec.channels.map((ch, idx) => (
            <div key={`${layout.name}-${idx}`} className="field-grid" style={{ paddingLeft: 10 }}>
              <span className="field-label" style={{ fontSize: 11 }}>{ch.label}</span>
              <ScrubberInput
                id={`mat2-param-${layout.name}-${idx}`}
                axis={["x", "y", "z", "w"][idx] || String(idx)}
                value={comps[idx] ?? 0}
                step={0.01}
                onChange={(n) => {
                  const clamped =
                    ch.min != null && ch.max != null ? Math.max(ch.min, Math.min(ch.max, n)) : n;
                  setParam(layout.name, updateMixVecChannel(val, idx, clamped), true);
                }}
              />
            </div>
          ))}
        </div>
      );
    }

    if (val.type === "bool") {
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <input
            id={`mat2-param-${layout.name}`}
            type="checkbox"
            checked={val.value}
            onChange={(e) => setParam(layout.name, { type: "bool", value: e.target.checked })}
          />
        </div>
      );
    }

    if (val.type === "vec2" || val.type === "vec3" || val.type === "vec4") {
      const axes = ["x", "y", "z", "w"] as const;
      return (
        <div key={layout.name} className="vec3-row" style={dimStyle}>
          {labelNode}
          {val.value.map((comp, idx) => (
            <ScrubberInput
              key={axes[idx]}
              id={`mat2-param-${layout.name}-${axes[idx]}`}
              axis={axes[idx]}
              value={comp}
              step={0.01}
              onChange={(n) => setParam(layout.name, updateMixVecChannel(val, idx, n), true)}
            />
          ))}
        </div>
      );
    }

    if (val.type === "f32" || val.type === "i32" || val.type === "u32") {
      return (
        <div key={layout.name} className="field-grid" style={dimStyle}>
          {labelNode}
          <ScrubberInput
            id={`mat2-param-${layout.name}`}
            axis="v"
            value={val.value}
            step={val.type === "f32" ? 0.01 : 1}
            onChange={(n) =>
              setParam(
                layout.name,
                { type: val.type, value: val.type === "f32" ? n : Math.round(n) } as ParamValue,
                true
              )
            }
          />
        </div>
      );
    }

    return null;
  };

  const renderTextureWidget = (item: Extract<SchemaControlItem, { kind: "texture" }>) => {
    const { schema, layout, active } = item;
    const currentUid = resolved.textures[layout.name] ?? null;
    const diag = inspection.texture_diagnostics[layout.name];
    const mismatch = srgbMismatchBySlot.get(layout.name);
    const overridden = isChild && isFieldOverridden(inspection, "texture", layout.name);
    const switchesLocked = effective_lock_static_switches || Boolean(shader?.lock_static_switches);
    const hints = schema.channel_hints.filter(Boolean).join(" · ");

    return (
      <div
        key={layout.name}
        style={{
          marginBottom: 8,
          opacity: active ? 1 : 0.65,
          borderLeft: overridden ? "2px solid var(--accent-primary, #38bdf8)" : undefined,
          paddingLeft: overridden ? 6 : undefined,
        }}
      >
        <div className="field-grid">
          <span className="field-label" title={schema.tooltip || layout.name} style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("texture", layout.name, () =>
              commit(applyTextureBinding(authoring, layout.name, currentUid, schema.bind_keyword, switchesLocked))
            )}
            <span>{schema.display_name}</span>
          </span>
          <select
            id={`mat2-tex-${layout.name}`}
            value={currentUid || ""}
            onChange={(e) => {
              const nextUid = e.target.value || null;
              commit(applyTextureBinding(authoring, layout.name, nextUid, schema.bind_keyword, switchesLocked));
            }}
          >
            <option value="">(回退: {layout.default_fallback ?? layout.fallback ?? "white"})</option>
            {textures.map((t) => (
              <option key={t.uid} value={t.uid}>
                {t.packagePath}
              </option>
            ))}
          </select>
        </div>
        <div style={{ fontSize: 10.5, color: "var(--text-muted)", marginLeft: 4, display: "flex", gap: 6, flexWrap: "wrap" }}>
          <span>{(layout.expected_srgb ?? layout.srgb) ? "sRGB" : "Linear"} · {layout.dim.toUpperCase()}</span>
          {diag && <span>实际: {diag.effective_format}</span>}
          {!currentUid && <span>Fallback: {layout.default_fallback ?? layout.fallback ?? "white"}</span>}
          {schema.bind_keyword && <span>BIND: {schema.bind_keyword}</span>}
          {hints && <span>[{hints}]</span>}
        </div>
        {mismatch && (
          <div
            style={{
              marginTop: 4,
              padding: "4px 6px",
              borderRadius: 4,
              background: "rgba(251, 146, 60, 0.14)",
              border: "1px solid rgba(251, 146, 60, 0.45)",
              fontSize: 11,
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
            }}
          >
            <span>
              色彩空间不匹配：Shader 期望 {mismatch.expectedSrgb ? "sRGB" : "Linear"}，贴图实际为{" "}
              {mismatch.actualSrgb ? "sRGB" : "Linear"} ({mismatch.effectiveFormat})
            </span>
            <button
              type="button"
              className="btn xs"
              disabled={busyAction !== null}
              onClick={() => {
                if (!bridge) return;
                setBusyAction(`srgb:${layout.name}`);
                void bridge
                  .fixTextureSrgb(mismatch.textureUid, mismatch.expectedSrgb)
                  .then(() => {
                    syncFromBridge();
                    setInspection(bridge.inspectMaterial(uid));
                    pushLog(`已一键修复贴图 ${mismatch.packagePath} 为 ${mismatch.expectedSrgb ? "sRGB" : "Linear"}`, "info");
                  })
                  .catch((err) => pushLog((err as Error).message, "error"))
                  .finally(() => setBusyAction(null));
              }}
            >
              一键修复 .meta
            </button>
          </div>
        )}
      </div>
    );
  };

  const renderKeywordWidget = (item: Extract<SchemaControlItem, { kind: "keyword" }>) => {
    const { schema, locked } = item;
    const val = resolved.keywords[schema.name] ?? schema.default_value;
    const isBool = typeof schema.default_value === "boolean";
    const overridden = isChild && isFieldOverridden(inspection, "keyword", schema.name);
    return (
      <div
        key={schema.name}
        className="field-grid"
        style={overridden ? { borderLeft: "2px solid var(--accent-primary, #38bdf8)", paddingLeft: 6 } : undefined}
      >
        <span className="field-label" title={schema.tooltip || schema.name} style={{ display: "flex", alignItems: "center" }}>
          {!locked && renderOverrideControls("keyword", schema.name, () => setKeyword(schema.name, val))}
          <span>{schema.display_name}</span>
          {locked && (
            <span style={{ marginLeft: 4, fontSize: 10, color: "var(--text-muted)" }} title="祖先材质或 Shader 锁定了静态开关">
              🔒
            </span>
          )}
        </span>
        {isBool ? (
          <input
            id={`mat2-kw-${schema.name}`}
            type="checkbox"
            disabled={locked}
            checked={Boolean(val)}
            onChange={(e) => setKeyword(schema.name, e.target.checked)}
          />
        ) : (
          <select
            id={`mat2-kw-${schema.name}`}
            disabled={locked}
            value={String(val)}
            onChange={(e) => {
              const raw = e.target.value;
              const matched = schema.allowed_values.find((v) => String(v) === raw);
              setKeyword(schema.name, matched ?? raw);
            }}
          >
            {schema.allowed_values.map((v) => (
              <option key={String(v)} value={String(v)}>
                {String(v)}
              </option>
            ))}
          </select>
        )}
      </div>
    );
  };

  return (
    <>
      <div className="ins-hero">
        <div className="ins-hero-icon" style={{ color: "var(--kind-material)" }}>
          <Icon name="circle" />
        </div>
        <div className="ins-hero-main">
          <strong>{asset?.packagePath.split("/").at(-1) || "Material 2.0"}</strong>
          <span className="ins-hero-sub">{asset?.sourceFile || uid}</span>
        </div>
      </div>

      {activeError && (
        <div
          role="alert"
          style={{
            marginBottom: 8,
            padding: "8px 10px",
            borderRadius: 6,
            background: "rgba(239, 68, 68, 0.14)",
            border: "1px solid rgba(239, 68, 68, 0.45)",
            fontSize: 11.5,
          }}
        >
          <strong>Shader 编译错误（已安全回退 DefaultMaterial）</strong>
          <div style={{ fontFamily: "var(--font-mono)", marginTop: 3 }}>
            {activeError.diagnostic.file}:{activeError.diagnostic.line}:{activeError.diagnostic.column}
          </div>
          <div style={{ marginTop: 2 }}>{activeError.diagnostic.message}</div>
        </div>
      )}

      {/* Section 1: Surface Options & Inheritance */}
      <CollapsibleCard title="Surface Options · 表面与继承选项" badge={isChild ? "Instance" : "Master"}>
        <div className="field-grid">
          <span className="field-label">Shader</span>
          <select
            id="mat-shader"
            disabled={isChild}
            value={resolved.shader_uid}
            onChange={(e) => {
              const next = cloneAuthoring(authoring);
              next.shader = e.target.value;
              commit(next);
            }}
          >
            {shaderGroups.map((group) => (
              <optgroup key={group.groupLabel} label={group.groupLabel}>
                {group.options.map((s) => (
                  <option key={s.uid} value={s.uid}>
                    {s.label}
                  </option>
                ))}
              </optgroup>
            ))}
            {!currentShaderSelectable && (
              <option value={resolved.shader_uid} disabled>
                {currentShaderSchema
                  ? `${currentShaderSchema.name} [${currentShaderSchema.domain ?? "system"}${currentShaderSchema.hidden ? " · hidden" : ""}]`
                  : shader?.name || resolved.shader_uid.slice(0, 12)}
              </option>
            )}
          </select>
        </div>

        {nonSurfaceWarning && (
          <div
            role="alert"
            style={{
              marginBottom: 8,
              padding: "5px 8px",
              borderRadius: 4,
              background: "rgba(250, 204, 21, 0.14)",
              border: "1px solid rgba(250, 204, 21, 0.45)",
              fontSize: 11,
            }}
          >
            当前材质引用了非 Surface 或隐藏着色器（domain={currentShaderSchema?.domain ?? "unknown"}），请从上方列表切换为合法 Surface Shader。
          </div>
        )}

        <div className="field-grid">
          <span className="field-label">继承链</span>
          <div style={{ display: "flex", gap: 4, flexWrap: "wrap", alignItems: "center", fontSize: 11 }}>
            {inheritance_chain.map((node, idx) => {
              const targetAsset = snapshot.assets.find((a) => a.uid === node.uid);
              return (
                <React.Fragment key={node.uid}>
                  {idx > 0 && <span>→</span>}
                  <button
                    type="button"
                    className="btn ghost xs"
                    disabled={node.uid === uid || !targetAsset}
                    onClick={() => targetAsset && openAssetTab(targetAsset)}
                    style={{ padding: "1px 4px", fontSize: 11 }}
                  >
                    {node.package_path.split("/").at(-1) || node.uid.slice(0, 8)}
                    {node.lock_static_switches ? " 🔒" : ""}
                  </button>
                </React.Fragment>
              );
            })}
          </div>
        </div>

        {!isChild && (
          <div className="field-grid">
            <span className="field-label" title="开启后子材质实例不可覆写任何静态 Shader 关键字">
              锁定子材质开关
            </span>
            <input
              id="mat2-lock-switches"
              type="checkbox"
              checked={Boolean(authoring.lock_static_switches)}
              onChange={(e) => {
                const next = cloneAuthoring(authoring);
                next.lock_static_switches = e.target.checked;
                commit(next);
              }}
            />
          </div>
        )}

        <div style={{ display: "flex", gap: 6, marginBottom: 8 }}>
          <button
            id="mat2-create-child"
            type="button"
            className="btn xs"
            onClick={() => {
              if (!bridge) return;
              const baseName = (asset?.packagePath.split("/").at(-1) || "mat") + "_inst";
              const name = window.prompt("输入子材质实例名称", baseName);
              if (!name) return;
              const folder = asset?.sourceFile.includes("/")
                ? asset.sourceFile.slice(0, asset.sourceFile.lastIndexOf("/"))
                : "assets/materials";
              try {
                const childUid = bridge.createMaterialInstance(folder, name, uid);
                syncFromBridge();
                const created = useEditorStore.getState().snapshot.assets.find((a) => a.uid === childUid);
                if (created) openAssetTab(created);
                pushLog(`已创建子材质实例 ${name}（继承自 ${asset?.packagePath}）`, "info");
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
            }}
          >
            + 创建子材质实例
          </button>
        </div>

        <div className="field-grid">
          <span className="field-label" style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("render_state", "blend", () => setRenderStateField("blend", resolved.render_state.blend))}
            <span>混合模式</span>
          </span>
          <select
            id="mat-alpha"
            value={resolved.render_state.blend}
            onChange={(e) => setRenderStateField("blend", e.target.value as MaterialBlendMode)}
          >
            <option value="opaque">不透明 (Opaque)</option>
            <option value="mask">遮罩裁切 (Mask)</option>
            <option value="blend">半透明 (Blend)</option>
            <option value="additive">叠加发光 (Additive)</option>
            <option value="premultiply">预乘透明 (Premultiply)</option>
          </select>
        </div>

        <div className="field-grid">
          <span className="field-label" style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("render_state", "cull", () => setRenderStateField("cull", resolved.render_state.cull))}
            <span>面剔除</span>
          </span>
          <select
            id="mat2-cull"
            value={resolved.render_state.cull}
            onChange={(e) => setRenderStateField("cull", e.target.value as MaterialCullMode)}
          >
            <option value="back">背面剔除 (Back)</option>
            <option value="front">正面剔除 (Front)</option>
            <option value="none">双面渲染 (None)</option>
          </select>
        </div>

        <div className="field-grid">
          <span className="field-label" style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("render_state", "depth_write", () =>
              setRenderStateField("depth_write", resolved.render_state.depth_write)
            )}
            <span>深度写入</span>
          </span>
          <input
            id="mat2-depth-write"
            type="checkbox"
            checked={resolved.render_state.depth_write}
            onChange={(e) => setRenderStateField("depth_write", e.target.checked)}
          />
        </div>

        <div className="field-grid">
          <span className="field-label" style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("render_state", "depth_test", () =>
              setRenderStateField("depth_test", resolved.render_state.depth_test)
            )}
            <span>深度比较</span>
          </span>
          <select
            id="mat2-depth-test"
            value={resolved.render_state.depth_test}
            onChange={(e) => setRenderStateField("depth_test", e.target.value as MaterialDepthCompare)}
          >
            <option value="less_equal">LessEqual</option>
            <option value="less">Less</option>
            <option value="always">Always</option>
            <option value="greater_equal">GreaterEqual</option>
            <option value="greater">Greater</option>
            <option value="never">Never</option>
          </select>
        </div>

        <div className="field-grid">
          <span className="field-label" style={{ display: "flex", alignItems: "center" }}>
            {renderOverrideControls("render_state", "queue_offset", () =>
              setRenderStateField("queue_offset", resolved.render_state.queue_offset)
            )}
            <span>队列偏移</span>
          </span>
          <ScrubberInput
            id="mat2-queue-offset"
            axis="Q"
            value={resolved.render_state.queue_offset}
            step={1}
            onChange={(v) => setRenderStateField("queue_offset", Math.round(v))}
          />
        </div>
      </CollapsibleCard>

      {/* Section 2: Auto-Generated Surface Inputs */}
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "2px 4px", marginBottom: 4 }}>
        <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
          反射自动生成参数 ({shader?.name || "Unknown"})
        </span>
        <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 11, cursor: "pointer" }}>
          <input
            id="mat2-show-inactive"
            type="checkbox"
            checked={showInactive}
            onChange={(e) => setShowInactive(e.target.checked)}
          />
          显示未激活参数
        </label>
      </div>

      {groups.map((group) => (
        <CollapsibleCard key={group.name} title={group.name} badge={`${group.items.length}`}>
          {group.items.map((item) => {
            if (item.kind === "param") return renderParamWidget(item);
            if (item.kind === "texture") return renderTextureWidget(item);
            return renderKeywordWidget(item);
          })}
        </CollapsibleCard>
      ))}

      {/* Section 3: Diagnostics & Ghost Textures */}
      <CollapsibleCard title="Diagnostics · 反射与变体诊断" badge={capabilities?.shading_model || shader?.shading_model || "v2"}>
        <div className="field-grid">
          <span className="field-label">ShadingModel</span>
          <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
            {capabilities?.shading_model || shader?.shading_model || "default_lit"}
            {capabilities?.supports_deferred ? " (Deferred)" : " (Forward)"}
          </span>
        </div>
        <div className="field-grid">
          <span className="field-label">UBO 步长 / 贴图槽</span>
          <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
            {shader?.layout.stride_bytes ?? 0} B · {activeTextureNames.size}/{shader?.layout.textures.length ?? 0} 贴图 (上限 16)
          </span>
        </div>
        {capabilities && (
          <>
            <div className="field-grid">
              <span className="field-label">Shadow / PreDepth</span>
              <span style={{ fontSize: 11 }}>
                {capabilities.can_fallback_default_shadow_depth
                  ? "✓ Default 复用"
                  : `★ Custom (${[
                      capabilities.has_wpo && "WPO",
                      capabilities.has_alpha_clip && "AlphaClip",
                      capabilities.has_pdo && "PDO",
                      capabilities.is_transparent && "Transparent",
                    ]
                      .filter(Boolean)
                      .join("+")})`}
              </span>
            </div>
            <div className="field-grid">
              <span className="field-label">Velocity 路由</span>
              <span style={{ fontSize: 11 }}>
                {capabilities.can_fallback_default_velocity ? "✓ Default 复用" : "★ Custom Velocity"}
              </span>
            </div>
          </>
        )}
        {ghostTextures.length > 0 && (
          <div
            style={{
              marginTop: 6,
              padding: "6px 8px",
              borderRadius: 5,
              background: "rgba(250, 204, 21, 0.12)",
              border: "1px solid rgba(250, 204, 21, 0.4)",
              fontSize: 11,
            }}
          >
            <div style={{ marginBottom: 4 }}>
              检测到 {ghostTextures.length} 个未激活的幽灵贴图引用：
              <code>{ghostTextures.map((g) => g.slot).join(", ")}</code>
            </div>
            <button
              id="mat2-clean-ghosts"
              type="button"
              className="btn xs"
              disabled={busyAction !== null}
              onClick={() => {
                if (!bridge) return;
                setBusyAction("clean-ghosts");
                void bridge
                  .cleanGhostTextures(uid, Array.from(activeTextureNames))
                  .then((removed) => {
                    syncFromBridge();
                    setInspection(bridge.inspectMaterial(uid));
                    pushLog(`已清理幽灵贴图引用: ${removed.join(", ")}`, "info");
                  })
                  .catch((err) => pushLog((err as Error).message, "error"))
                  .finally(() => setBusyAction(null));
              }}
            >
              一键清理幽灵贴图引用
            </button>
          </div>
        )}
      </CollapsibleCard>
    </>
  );
};
