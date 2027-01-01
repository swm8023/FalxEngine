import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { ComponentCard } from "@/components/properties/ComponentCard";
import { DragNumberInput } from "@/components/properties/DragNumberInput";
import { PropertyRow, PropertySheet } from "@/components/properties/PropertySheet";
import { SegmentedControl, SelectInput, ToggleSwitch } from "@/components/properties/SelectAndFlags";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { promptDialog } from "@/core/dialogStore";
import { toast } from "@/core/toastStore";
import {
  applyRenderStateOverride,
  applyTextureBinding,
  cloneAuthoring,
  detectGhostTextures,
  diagnosticItems,
  filterAssignableMaterialShaders,
  groupMaterialShaders,
  isFieldOverridden,
  resetFieldToParent,
  resolveActiveReflection,
  resolveMaterialShaderSchema,
  type SrgbMismatchIssue,
} from "@/core/materialSchema";
import {
  filterPropertySections,
  groupPropertyFields,
  materialSchemaToPropertyFields,
  materialSurfaceOptionFields,
  type PropertyFieldSpec,
} from "@/core/propertySchema";
import { customizationRegistry } from "@/core/propertyRegistry";
import type {
  MaterialBlendMode,
  MaterialCullMode,
  MaterialDepthCompare,
  MaterialInspectionV2,
  MaterialSamplerDesc,
  MaterialTomlV2,
  ParamValue,
  VariantValue,
} from "@/core/types";

const WRAP_CHOICES = [
  { value: "repeat", label: "Repeat" },
  { value: "clamp_to_edge", label: "Clamp" },
  { value: "mirror_repeat", label: "Mirror" },
];

const FILTER_CHOICES = [
  { value: "linear", label: "Linear" },
  { value: "nearest", label: "Nearest" },
];

const BLEND_CHOICES = [
  { value: "opaque", label: "不透明 (Opaque)" },
  { value: "mask", label: "遮罩裁切 (Mask)" },
  { value: "blend", label: "半透明 (Blend)" },
  { value: "additive", label: "叠加发光 (Additive)" },
  { value: "premultiply", label: "预乘透明 (Premultiply)" },
];

const CULL_CHOICES = [
  { value: "back", label: "背面" },
  { value: "front", label: "正面" },
  { value: "none", label: "双面" },
];

const DEPTH_TEST_CHOICES = [
  { value: "less_equal", label: "LessEqual" },
  { value: "less", label: "Less" },
  { value: "equal", label: "Equal" },
  { value: "always", label: "Always" },
  { value: "greater_equal", label: "GreaterEqual" },
  { value: "greater", label: "Greater" },
  { value: "never", label: "Never" },
];

function wrapPlainToParamValue(paramType: ParamValue["type"], plain: unknown): ParamValue {
  switch (paramType) {
    case "f32":
      return { type: "f32", value: Number(plain ?? 0) };
    case "i32":
      return { type: "i32", value: Math.round(Number(plain ?? 0)) };
    case "u32":
      return { type: "u32", value: Math.max(0, Math.round(Number(plain ?? 0))) >>> 0 };
    case "bool":
      return { type: "bool", value: Boolean(plain) };
    case "vec2": {
      const a = Array.isArray(plain) ? plain.map(Number) : [0, 0];
      return { type: "vec2", value: [a[0] ?? 0, a[1] ?? 0] };
    }
    case "vec3": {
      const a = Array.isArray(plain) ? plain.map(Number) : [0, 0, 0];
      return { type: "vec3", value: [a[0] ?? 0, a[1] ?? 0, a[2] ?? 0] };
    }
    case "vec4": {
      const a = Array.isArray(plain) ? plain.map(Number) : [0, 0, 0, 1];
      return { type: "vec4", value: [a[0] ?? 0, a[1] ?? 0, a[2] ?? 0, a[3] ?? 1] };
    }
    case "mat4":
      return { type: "mat4", value: Array.isArray(plain) ? plain.map(Number) : new Array(16).fill(0) };
  }
}

export const MaterialInspector2: React.FC<{
  uid: string;
  embedded?: boolean;
  searchQuery?: string;
  showDescriptions?: boolean;
}> = ({ uid, embedded = false, searchQuery = "", showDescriptions = false }) => {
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
  const [readyUid, setReadyUid] = useState("");
  const shaderUid = inspection?.resolved.shader_uid;
  useEffect(() => {
    if (shaderUid) return bridge?.retainSurfaceShader?.(shaderUid);
  }, [bridge, shaderUid]);
  useEffect(() => {
    let current = true;
    void bridge?.queryAssets?.("/assets", "", "ShaderLibrary")
      .then(() => { if (current) syncFromBridge(); })
      .catch(err => { if (current) pushLog(err.message, "error"); });
    return () => { current = false; };
  }, [bridge, pushLog, syncFromBridge]);
  useEffect(() => {
    if (!bridge) return;
    let current = true;
    setInspection(null);
    void Promise.resolve(bridge.readAssetDocument?.(uid)).then(() => {
      if (!current) return;
      setReadyUid(uid);
      if (embedded) syncFromBridge();
    }).catch(err => {
      if (current) pushLog(err.message, "error");
    });
    return () => { current = false; };
  }, [bridge, embedded, uid, pushLog, syncFromBridge]);
  const [showInactive, setShowInactive] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);

  const pendingMatRef = useRef<MaterialTomlV2 | null>(null);
  const rafRef = useRef<number>(0);

  useEffect(() => {
    if (!bridge || readyUid !== uid) return;
    if (shaderSchemas.shaders.length === 0) refreshShaderSchemas();
    try {
      setInspection(bridge.inspectMaterial(uid));
    } catch (err) {
      pushLog((err as Error).message, "error");
    }
  }, [bridge, uid, readyUid, stateVersion, shaderSchemas.shaders.length, refreshShaderSchemas, pushLog]);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
    };
  }, [uid]);

  const shader = useMemo(
    () => resolveMaterialShaderSchema(shaderSchemas.shaders, inspection?.resolved.shader_uid),
    [inspection, shaderSchemas.shaders]
  );

  const applyUpdate = (
    nextAuthoring: MaterialTomlV2 | null,
    options: { commit: boolean; cancelPreview?: boolean }
  ) => {
    if (!bridge) return;
    try {
      bridge.updateMaterial(uid, nextAuthoring, options);
      const nextInspection = bridge.inspectMaterial(uid);
      setInspection(nextInspection);
      if (options.commit && nextInspection) {
        void bridge.ensureMaterialVariant?.(
          nextInspection.resolved.shader_uid,
          nextInspection.resolved.keywords,
          nextInspection.resolved.render_state
        );
      }
      if (options.commit || options.cancelPreview) {
        syncFromBridge();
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
    applyUpdate(next, { commit: true });
  };

  const previewCoalesced = (next: MaterialTomlV2) => {
    pendingMatRef.current = next;
    if (!rafRef.current) {
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const latest = pendingMatRef.current;
        pendingMatRef.current = null;
        if (latest) applyUpdate(latest, { commit: false });
      });
    }
  };

  const cancelPreview = () => {
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    pendingMatRef.current = null;
    applyUpdate(null, { commit: false, cancelPreview: true });
  };

  const groupedSections = useMemo(() => {
    if (!inspection) return [];
    const fields = materialSchemaToPropertyFields(shader, inspection, showInactive);
    const grouped = groupPropertyFields(fields);
    return searchQuery.trim()
      ? filterPropertySections(grouped, searchQuery).sections
      : grouped;
  }, [shader, inspection, showInactive, searchQuery]);

  if (!inspection) {
    return <div className="empty-state">无法加载 Material 2.0 检查信息</div>;
  }

  const { authoring, resolved, inheritance_chain, effective_lock_static_switches } = inspection;
  const isChild = Boolean(authoring.parent);
  const selectableShaders = filterAssignableMaterialShaders(shaderSchemas.shaders, snapshot.assets);
  const shaderGroups = groupMaterialShaders(selectableShaders);
  const currentShaderSelectable = selectableShaders.some((s) => s.uid === resolved.shader_uid);
  const currentShaderSchema = shaderSchemas.shaders.find((s) => s.uid === resolved.shader_uid);
  const currentDomain = currentShaderSchema?.domain ?? shader?.domain ?? "surface";
  const isPostProcess = currentDomain === "post_process";
  const nonAssignableWarning =
    !currentShaderSelectable &&
    Boolean(currentShaderSchema) &&
    ((currentDomain !== "surface" && currentDomain !== "post_process") ||
      Boolean(currentShaderSchema?.hidden));
  const asset = snapshot.assets.find((a) => a.uid === uid);
  const activeError = shaderErrors[resolved.shader_uid];
  const switchesLocked = effective_lock_static_switches || Boolean(shader?.lock_static_switches);

  const { capabilities, activeTextureNames } = resolveActiveReflection(
    shader,
    resolved.keywords,
    resolved.render_state
  );
  const ghostTextures = detectGhostTextures(
    authoring,
    shader,
    resolved.keywords,
    resolved.render_state
  );

  const surfaceOptionFields = materialSurfaceOptionFields(shader, inspection, showInactive);
  const materialCustomization = shader
    ? customizationRegistry.getCustomization("material", shader.name) ??
      customizationRegistry.getCustomization("material", shader.uid)
    : undefined;

  const setParam = (name: string, val: ParamValue, isPreview = false) => {
    const next = cloneAuthoring(authoring);
    next.params = next.params ?? {};
    next.params[name] = val;
    if (isPreview) previewCoalesced(next);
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
    val: NonNullable<MaterialTomlV2["render_state"]>[K],
    isPreview = false
  ) => {
    const next = applyRenderStateOverride(authoring, key, val);
    if (isPreview) previewCoalesced(next);
    else commit(next);
  };

  const setSamplerDesc = (name: string, desc: MaterialSamplerDesc, isPreview = false) => {
    const next = cloneAuthoring(authoring);
    next.samplers = next.samplers ?? {};
    next.samplers[name] = desc;
    if (isPreview) previewCoalesced(next);
    else commit(next);
  };

  const handleFieldChange = (field: PropertyFieldSpec, nextPlain: unknown, isPreview: boolean) => {
    const kind = field.sourceMeta?.materialKind;
    if (kind === "param") {
      const pType = field.sourceMeta?.paramType as ParamValue["type"];
      setParam(field.name, wrapPlainToParamValue(pType, nextPlain), isPreview);
    } else if (kind === "texture") {
      const bindKw = (field.sourceMeta?.bindKeyword as string | null) ?? null;
      const uidVal = (nextPlain as string | null) || null;
      commit(applyTextureBinding(authoring, field.name, uidVal, bindKw, switchesLocked));
    } else if (kind === "keyword") {
      const allowed = (field.sourceMeta?.allowedValues as VariantValue[] | undefined) ?? [];
      if (field.valueKind === "bool") {
        setKeyword(field.name, Boolean(nextPlain));
      } else {
        const raw = String(nextPlain);
        const matched = allowed.find((v) => String(v) === raw);
        setKeyword(field.name, matched ?? raw);
      }
    }
  };

  const handleResetField = (field: PropertyFieldSpec) => {
    const kind = field.sourceMeta?.materialKind as "param" | "texture" | "keyword" | undefined;
    if (kind) commit(resetFieldToParent(authoring, kind, field.name));
  };

  const handleToggleOverride = (field: PropertyFieldSpec, nextOn: boolean) => {
    const kind = field.sourceMeta?.materialKind as "param" | "texture" | "keyword" | undefined;
    if (!kind) return;
    if (!nextOn) {
      commit(resetFieldToParent(authoring, kind, field.name));
      return;
    }
    if (kind === "param") {
      const pVal = field.sourceMeta?.paramValue as ParamValue | undefined;
      if (pVal) setParam(field.name, pVal, false);
    } else if (kind === "texture") {
      const bindKw = (field.sourceMeta?.bindKeyword as string | null) ?? null;
      commit(
        applyTextureBinding(
          authoring,
          field.name,
          (field.value as string | null) ?? null,
          bindKw,
          switchesLocked
        )
      );
    } else if (kind === "keyword") {
      const allowed = (field.sourceMeta?.allowedValues as VariantValue[] | undefined) ?? [];
      if (field.valueKind === "bool") {
        setKeyword(field.name, Boolean(field.value));
      } else {
        const raw = String(field.value);
        const matched = allowed.find((v) => String(v) === raw);
        setKeyword(field.name, matched ?? raw);
      }
    }
  };

  const handleDiagnosticAction = (field: PropertyFieldSpec, actionId: string) => {
    if (!bridge || !actionId.startsWith("fix-srgb:") || busyAction !== null) return;
    const mismatch = field.sourceMeta?.mismatch as SrgbMismatchIssue | undefined;
    if (!mismatch) return;
    setBusyAction(actionId);
    void bridge
      .fixTextureSrgb(mismatch.textureUid, mismatch.expectedSrgb)
      .then(() => {
        syncFromBridge();
        setInspection(bridge.inspectMaterial(uid));
        pushLog(
          `已一键修复贴图 ${mismatch.packagePath} 为 ${mismatch.expectedSrgb ? "sRGB" : "Linear"}`,
          "info"
        );
      })
      .catch((err) => pushLog((err as Error).message, "error"))
      .finally(() => setBusyAction(null));
  };

  const shaderChoices = shaderGroups.flatMap((group) =>
    group.options.map((s) => ({
      value: s.uid,
      label: `[${group.groupLabel}] ${s.label}`,
    }))
  );
  const fallbackShaderPlaceholder = !currentShaderSelectable
    ? currentShaderSchema
      ? `${currentShaderSchema.name} [${currentShaderSchema.domain ?? "system"}${currentShaderSchema.hidden ? " · hidden" : ""}]`
      : shader?.name || resolved.shader_uid.slice(0, 12)
    : undefined;

  const renderStateRowProps = (key: keyof NonNullable<MaterialTomlV2["render_state"]>, currentVal: unknown) =>
    isChild
      ? {
          overridden: isFieldOverridden(inspection, "render_state", key),
          canToggleOverride: true,
          onToggleOverride: (on: boolean) => {
            if (on) setRenderStateField(key, currentVal as never);
            else commit(resetFieldToParent(authoring, "render_state", key));
          },
          onReset: () => commit(resetFieldToParent(authoring, "render_state", key)),
          resetLabel: "重置为父材质渲染状态",
        }
      : {};

  return (
    <>
      {!embedded && (
        <div className="ins-hero">
          <div className="ins-hero-icon" style={{ color: "var(--kind-material)" }}>
            <Icon name="circle" />
          </div>
          <div className="ins-hero-main">
            <strong>{asset?.packagePath.split("/").at(-1) || "Material 2.0"}</strong>
            <span className="ins-hero-sub">{asset?.sourceFile || uid}</span>
          </div>
        </div>
      )}

      {activeError && (
        <div role="alert" className="prop-diagnostic error" style={{ flexDirection: "column", alignItems: "flex-start", gap: 6 }}>
          <strong>
            Shader 编译错误（已安全回退 DefaultMaterial · {diagnosticItems(activeError.diagnostic).length} 项）
          </strong>
          {diagnosticItems(activeError.diagnostic).map((item, idx) => (
            <div key={idx} style={{ width: "100%" }}>
              <div style={{ fontFamily: "var(--font-mono)", fontSize: 10.5 }}>
                {item.file}:{item.line}:{item.column}
              </div>
              <div>{item.message}</div>
              {item.snippet && (
                <pre style={{ margin: "3px 0 0", padding: "4px 6px", background: "rgba(0,0,0,0.25)", borderRadius: 4, fontSize: 10, fontFamily: "var(--font-mono)", overflowX: "auto" }}>
                  {item.snippet}
                </pre>
              )}
            </div>
          ))}
        </div>
      )}

      {/* Section 1: Surface Options & Inheritance */}
      {(() => {
        const mq = searchQuery.trim().toLowerCase();
        const surfaceOptionMatched =
          surfaceOptionFields.length > 0 &&
          filterPropertySections(groupPropertyFields(surfaceOptionFields), searchQuery).sections.length > 0;
        const showRS = (terms: string) =>
          !mq || "surface options render state 渲染状态".includes(mq) || terms.includes(mq);
        const surfaceHeaderMatched =
          !mq ||
          "surface options 表面 继承 shader 着色器 锁定 子材质 实例 render state 渲染状态".includes(mq) ||
          surfaceOptionMatched ||
          showRS("blend 混合模式 opaque mask transparent alpha") ||
          showRS("cull 面剔除 背面 正面 双面") ||
          showRS("depth_write 深度写入 zwrite") ||
          showRS("depth_test 深度比较 ztest") ||
          showRS("queue_offset 队列偏移 sort");
        if (!surfaceHeaderMatched) return null;
        return (
          <ComponentCard
            title={isPostProcess ? "Post-Process Options" : "Surface Options"}
            subtitle={isPostProcess ? "后处理与继承" : "表面与继承"}
            icon={isPostProcess ? "sparkles" : "sliders"}
            accentColor="var(--kind-material)"
            badge={
              isPostProcess
                ? `${isChild ? "Instance" : "Post"} · ${currentShaderSchema?.post_stage ?? "before_tonemap"} #${currentShaderSchema?.post_order ?? 100}`
                : isChild
                ? "Instance"
                : "Master"
            }
            defaultCollapsed={embedded}
            forceExpanded={Boolean(mq)}
          >
            {(!mq || "surface options post process shader 着色器 表面 后处理 继承".includes(mq)) && (
              <PropertyRow
                label="Shader"
                fieldKey="shader"
                description={
                  isPostProcess
                    ? "母材质绑定的 2.0 后处理 Shader（eval_post）；可挂载在相机后处理栈或 Volume custom_post 组中，不可赋给 3D 网格槽位。"
                    : "母材质绑定的 2.0 Surface 或 Post-Process Shader；子材质实例自动继承母材质 Shader。"
                }
                showDescription={showDescriptions}
              >
                <SelectInput
                  id="mat-shader"
                  label="Shader"
                  disabled={isChild}
                  value={resolved.shader_uid}
                  choices={shaderChoices}
                  placeholder={fallbackShaderPlaceholder}
                  searchable
                  onChange={(val) => {
                    const next = cloneAuthoring(authoring);
                    next.shader = String(val);
                    commit(next);
                  }}
                />
              </PropertyRow>
            )}

            {nonAssignableWarning && (
              <div role="alert" className="prop-diagnostic warn">
                <span>
                  当前材质引用了不可分配或隐藏着色器（domain={currentShaderSchema?.domain ?? "unknown"}），请从上方列表切换为合法 Surface 或 Post-Process Shader。
                </span>
              </div>
            )}

            {(!mq || "surface options 继承链 继承 母材质 实例".includes(mq)) && (
              <PropertyRow
                label="继承链"
                description="点击上游母材质可快速跳转查看或编辑基准参数。"
                showDescription={showDescriptions}
              >
                <div style={{ display: "flex", gap: 4, flexWrap: "wrap", alignItems: "center", fontSize: 11 }}>
                  {inheritance_chain.map((node, idx) => {
                    const targetAsset = snapshot.assets.find((a) => a.uid === node.uid);
                    return (
                      <React.Fragment key={node.uid}>
                        {idx > 0 && <span style={{ color: "var(--text-muted)" }}>→</span>}
                        <button
                          type="button"
                          className="btn ghost xs"
                          disabled={node.uid === uid || !targetAsset}
                          onClick={() => targetAsset && openAssetTab(targetAsset)}
                          style={{ padding: "1px 5px", fontSize: 11, height: 20 }}
                        >
                          {node.package_path.split("/").at(-1) || node.uid.slice(0, 8)}
                          {node.lock_static_switches ? <Icon name="lock" size="sm" /> : null}
                        </button>
                      </React.Fragment>
                    );
                  })}
                </div>
              </PropertyRow>
            )}

            {!isChild && (!mq || "surface options 锁定子材质开关 lock_static_switches 静态开关".includes(mq)) && (
              <PropertyRow
                label="锁定子材质开关"
                fieldKey="lock_static_switches"
                description="开启后子材质实例不可覆写任何静态 Shader 关键字，避免变体膨胀。"
                showDescription={showDescriptions}
              >
                <ToggleSwitch
                  id="mat2-lock-switches"
                  label="锁定子材质开关"
                  checked={Boolean(authoring.lock_static_switches)}
                  onChange={(checked) => {
                    const next = cloneAuthoring(authoring);
                    next.lock_static_switches = checked;
                    commit(next);
                  }}
                />
              </PropertyRow>
            )}

            {(!mq || "surface options 创建子材质实例 子材质".includes(mq)) && (
              <div style={{ display: "flex", gap: 6, marginBlock: 2 }}>
                <button
                  id="mat2-create-child"
                  type="button"
                  className="btn xs"
                  onClick={() => {
                    if (!bridge) return;
                    void (async () => {
                      const baseName = (asset?.packagePath.split("/").at(-1) || "mat") + "_inst";
                      const name = await promptDialog({
                        title: "创建子材质实例",
                        label: "输入子材质实例名称",
                        defaultValue: baseName,
                        validate: (v) => (v.trim() ? null : "名称不能为空"),
                      });
                      if (!name) return;
                      const folder = asset?.sourceFile.includes("/")
                        ? asset.sourceFile.slice(0, asset.sourceFile.lastIndexOf("/"))
                        : "assets/materials";
                      try {
                        const childUid = bridge.createMaterialInstance(folder, name.trim(), uid);
                        syncFromBridge();
                        const created = useEditorStore.getState().snapshot.assets.find((a) => a.uid === childUid);
                        if (created) openAssetTab(created);
                        pushLog(`已创建子材质实例 ${name.trim()}（继承自 ${asset?.packagePath}）`, "info");
                        toast.ok(`已创建子材质实例 ${name.trim()}`);
                      } catch (err) {
                        const msg = (err as Error).message;
                        pushLog(msg, "error");
                        toast.error(msg);
                      }
                    })();
                  }}
                >
                  <Icon name="plus" size="sm" />
                  创建子材质实例
                </button>
              </div>
            )}

            {surfaceOptionFields.length > 0 && (!mq || surfaceOptionMatched) && (
              <PropertySheet
                source="material"
                targetKey={shader?.name || uid}
                componentLabel="Surface Options"
                fields={surfaceOptionFields}
                values={Object.fromEntries(surfaceOptionFields.map((f) => [f.name, f.value]))}
                searchQuery={searchQuery}
                showDescriptions={showDescriptions}
                customization={materialCustomization}
                hideSingleDefaultGroupHeader
                onPreview={(field, next) => handleFieldChange(field, next, true)}
                onCommit={(field, next) => handleFieldChange(field, next, false)}
                onCancel={() => cancelPreview()}
                onResetField={handleResetField}
                onToggleOverride={handleToggleOverride}
                onDiagnosticAction={handleDiagnosticAction}
              />
            )}

            {!isPostProcess && showRS("blend 混合模式 opaque mask transparent alpha") && (
              <PropertyRow
                label="混合模式"
                fieldKey="render_state.blend"
                rowClass="stack-xs"
                description="决定表面参与延迟不透明、AlphaMask 镂空还是前向半透明混合队列。"
                showDescription={showDescriptions}
                {...renderStateRowProps("blend", resolved.render_state.blend)}
              >
                <SelectInput
                  id="mat-alpha"
                  label="混合模式"
                  value={resolved.render_state.blend}
                  choices={BLEND_CHOICES}
                  onChange={(v) => setRenderStateField("blend", String(v) as MaterialBlendMode)}
                />
              </PropertyRow>
            )}

            {!isPostProcess && showRS("cull 面剔除 背面 正面 双面") && (
              <PropertyRow
                label="面剔除"
                fieldKey="render_state.cull"
                rowClass="stack-narrow"
                description="光栅化背面/正面剔除或双面渲染设置（动态零编译切换）。"
                showDescription={showDescriptions}
                {...renderStateRowProps("cull", resolved.render_state.cull)}
              >
                <SegmentedControl
                  id="mat2-cull"
                  label="面剔除"
                  value={resolved.render_state.cull}
                  choices={CULL_CHOICES}
                  onChange={(v) => setRenderStateField("cull", String(v) as MaterialCullMode)}
                />
              </PropertyRow>
            )}

            {!isPostProcess && showRS("depth_write 深度写入 zwrite") && (
              <PropertyRow
                label="深度写入"
                fieldKey="render_state.depth_write"
                description="是否将片段深度写入深度缓冲；半透明材质通常关闭。"
                showDescription={showDescriptions}
                {...renderStateRowProps("depth_write", resolved.render_state.depth_write)}
              >
                <ToggleSwitch
                  id="mat2-depth-write"
                  label="深度写入"
                  checked={resolved.render_state.depth_write}
                  onChange={(v) => setRenderStateField("depth_write", v)}
                />
              </PropertyRow>
            )}

            {!isPostProcess && showRS("depth_test 深度比较 ztest") && (
              <PropertyRow
                label="深度比较"
                fieldKey="render_state.depth_test"
                rowClass="stack-xs"
                description="深度测试比较函数（默认 LessEqual）。"
                showDescription={showDescriptions}
                {...renderStateRowProps("depth_test", resolved.render_state.depth_test)}
              >
                <SelectInput
                  id="mat2-depth-test"
                  label="深度比较"
                  value={resolved.render_state.depth_test}
                  choices={DEPTH_TEST_CHOICES}
                  onChange={(v) => setRenderStateField("depth_test", String(v) as MaterialDepthCompare)}
                />
              </PropertyRow>
            )}

            {!isPostProcess && showRS("queue_offset 队列偏移 sort") && (
              <PropertyRow
                label="队列偏移"
                fieldKey="render_state.queue_offset"
                description="同渲染桶内的绘制排序微调偏移量。"
                showDescription={showDescriptions}
                {...renderStateRowProps("queue_offset", resolved.render_state.queue_offset)}
              >
                <DragNumberInput
                  id="mat2-queue-offset"
                  label="队列偏移"
                  integer
                  value={resolved.render_state.queue_offset}
                  step={1}
                  onPreview={(v) => setRenderStateField("queue_offset", Math.round(v), true)}
                  onCommit={(v) => setRenderStateField("queue_offset", Math.round(v), false)}
                  onCancel={cancelPreview}
                />
              </PropertyRow>
            )}
          </ComponentCard>
        );
      })()}

      {/* Section 2: Unified Reflection-Driven Surface Inputs */}
      {!shader ? (
        <div className="prop-diagnostic info" data-shader-schema-loading={resolved.shader_uid}>
          <span>正在加载着色器反射 Schema（{resolved.shader_uid.slice(0, 12)}…）</span>
        </div>
      ) : (
        <>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "2px 4px" }}>
            <span style={{ fontSize: 11, color: "var(--text-secondary)", fontWeight: 500 }}>
              反射参数 ({shader.name})
            </span>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: 11, cursor: "pointer", color: "var(--text-secondary)" }}>
              <input
                id="mat2-show-inactive"
                type="checkbox"
                checked={showInactive}
                onChange={(e) => setShowInactive(e.target.checked)}
              />
              显示未激活参数
            </label>
          </div>

          {groupedSections.map((section) => (
            <ComponentCard
              key={section.name}
              title={section.name}
              icon="sparkles"
              accentColor="var(--kind-material)"
              badge={String(section.fields.length)}
              forceExpanded={Boolean(searchQuery.trim())}
            >
              <PropertySheet
                source="material"
                targetKey={shader.name || uid}
                componentLabel={section.name}
                fields={section.fields}
                values={Object.fromEntries(section.fields.map((f) => [f.name, f.value]))}
                searchQuery={searchQuery}
                showDescriptions={showDescriptions}
                customization={materialCustomization}
                hideSingleDefaultGroupHeader
                onPreview={(field, next) => handleFieldChange(field, next, true)}
                onCommit={(field, next) => handleFieldChange(field, next, false)}
                onCancel={() => cancelPreview()}
                onResetField={handleResetField}
                onToggleOverride={handleToggleOverride}
                onDiagnosticAction={handleDiagnosticAction}
              />
            </ComponentCard>
          ))}

          {shader.layout.samplers.length > 0 && (
            <ComponentCard
              title="自定义采样器"
              subtitle="@material_sampler"
              icon="sliders"
              accentColor="var(--kind-texture)"
              badge={String(shader.layout.samplers.length)}
              defaultCollapsed={embedded}
              forceExpanded={Boolean(searchQuery.trim())}
            >
              {shader.layout.samplers.map((samp) => {
                const cur: MaterialSamplerDesc = resolved.samplers[samp.name] ?? samp.default_desc;
                const overridden = isChild && isFieldOverridden(inspection, "sampler", samp.name);
                const updateSamp = (patch: Partial<MaterialSamplerDesc>, isPreview = false) =>
                  setSamplerDesc(samp.name, { ...cur, ...patch }, isPreview);
                return (
                  <div key={samp.name} className="struct-subbox" data-sampler={samp.name}>
                    <div className="subbox-head">
                      <span className="subbox-title">
                        {samp.name} · @binding({samp.binding})
                      </span>
                      {overridden && (
                        <button
                          type="button"
                          className="prop-reset-btn"
                          title="重置为父材质采样器"
                          onClick={() => commit(resetFieldToParent(authoring, "sampler", samp.name))}
                        >
                          ↺
                        </button>
                      )}
                    </div>
                    <div className="subbox-body">
                      <PropertyRow label="寻址 U / V / W" compactLabel>
                        <div style={{ display: "grid", gridTemplateColumns: "repeat(3, 1fr)", gap: 4 }}>
                          <SelectInput label={`${samp.name} U`} value={cur.wrap_u} choices={WRAP_CHOICES} onChange={(v) => updateSamp({ wrap_u: String(v) as MaterialSamplerDesc["wrap_u"] })} />
                          <SelectInput label={`${samp.name} V`} value={cur.wrap_v} choices={WRAP_CHOICES} onChange={(v) => updateSamp({ wrap_v: String(v) as MaterialSamplerDesc["wrap_v"] })} />
                          <SelectInput label={`${samp.name} W`} value={cur.wrap_w} choices={WRAP_CHOICES} onChange={(v) => updateSamp({ wrap_w: String(v) as MaterialSamplerDesc["wrap_w"] })} />
                        </div>
                      </PropertyRow>
                      <PropertyRow label="过滤 Min / Mag / Mip" compactLabel>
                        <div style={{ display: "grid", gridTemplateColumns: "repeat(3, 1fr)", gap: 4 }}>
                          <SelectInput label={`${samp.name} Min`} value={cur.min_filter} choices={FILTER_CHOICES} onChange={(v) => updateSamp({ min_filter: String(v) as MaterialSamplerDesc["min_filter"] })} />
                          <SelectInput label={`${samp.name} Mag`} value={cur.mag_filter} choices={FILTER_CHOICES} onChange={(v) => updateSamp({ mag_filter: String(v) as MaterialSamplerDesc["mag_filter"] })} />
                          <SelectInput label={`${samp.name} Mip`} value={cur.mip_filter} choices={FILTER_CHOICES} onChange={(v) => updateSamp({ mip_filter: String(v) as MaterialSamplerDesc["mip_filter"] })} />
                        </div>
                      </PropertyRow>
                      <PropertyRow label="各向异性 (Aniso)" compactLabel>
                        <DragNumberInput
                          label={`${samp.name} Anisotropy`}
                          integer
                          min={1}
                          max={16}
                          step={1}
                          value={cur.anisotropy}
                          onPreview={(v) => updateSamp({ anisotropy: Math.max(1, Math.min(16, Math.round(v))) }, true)}
                          onCommit={(v) => updateSamp({ anisotropy: Math.max(1, Math.min(16, Math.round(v))) }, false)}
                          onCancel={cancelPreview}
                        />
                      </PropertyRow>
                    </div>
                  </div>
                );
              })}
            </ComponentCard>
          )}
        </>
      )}

      {/* Section 3: Diagnostics & Ghost Textures */}
      {(() => {
        const dq = searchQuery.trim().toLowerCase();
        const diagMatch =
          !dq ||
          "diagnostics 反射 变体 诊断 shadingmodel ubo 贴图槽 shadow predepth velocity 路由 幽灵 ghost".includes(dq);
        if (!diagMatch) return null;
        return (
          <ComponentCard
            title="Diagnostics"
            subtitle="反射与变体诊断"
            icon="activity"
            accentColor="var(--text-secondary)"
            badge={capabilities?.shading_model || shader?.shading_model || "v2"}
            defaultCollapsed={embedded}
            forceExpanded={Boolean(dq)}
          >
            <PropertyRow label="ShadingModel">
              <span className="ins-kv-mono">
                {capabilities?.shading_model || shader?.shading_model || "default_lit"}
                {capabilities?.supports_deferred ? " (Deferred)" : " (Forward)"}
              </span>
            </PropertyRow>
            <PropertyRow label="UBO / 贴图槽">
              <span className="ins-kv-mono">
                {shader?.layout.stride_bytes ?? 0} B · {activeTextureNames.size}/{shader?.layout.textures.length ?? 0} 贴图 (上限 16)
              </span>
            </PropertyRow>
            {capabilities && (
              <>
                <PropertyRow label="Shadow / PreDepth">
                  <span className="ins-kv-muted">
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
                </PropertyRow>
                <PropertyRow label="Velocity 路由">
                  <span className="ins-kv-muted">
                    {capabilities.can_fallback_default_velocity ? "✓ Default 复用" : "★ Custom Velocity"}
                  </span>
                </PropertyRow>
              </>
            )}
            {ghostTextures.length > 0 && (
              <div className="prop-diagnostic warn" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
                <div>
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
          </ComponentCard>
        );
      })()}
    </>
  );
};
