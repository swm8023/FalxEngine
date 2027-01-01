/**
 * Unified Reflection Property Field IR & Three-Source Adapters.
 *
 * Zero React/DOM dependencies so unit tests execute directly under `node --test`.
 */
import {
  buildInspectorGroups,
  buildSurfaceOptionKeywords,
  detectSrgbMismatches,
  detectTextureDimMismatches,
  effectiveParamValue,
  isFieldOverridden,
} from "./materialSchema.ts";
import type {
  BehaviorProperty,
  ComponentType,
  ComponentValue,
  FieldHint,
  MaterialInspectionV2,
  ParamValue,
  PropertyUiMeta,
  ShaderEntrySchema,
  UiKeywordSchema,
  UiWidgetKind,
  VariantValue,
} from "./types.ts";

export type PropertySource = "component" | "behavior" | "material" | "asset";

export interface PropertyChoice {
  value: string | number;
  label: string;
}

export interface PropertyOverrideSlot {
  overridden: boolean;
  canToggle?: boolean;
  isRequiredMissing?: boolean;
  resetLabel?: string;
}

export interface PropertyDiagnosticSlot {
  level: "info" | "warn" | "error";
  message: string;
  actionId?: string;
  actionLabel?: string;
}

export interface PropertyFieldSpec {
  id: string;
  name: string;
  path: string[];
  source: PropertySource;
  /** Normalized semantic kind: float | int | bool | string | vec2 | vec3 | vec4 | quat | mat4 | bounds_aabb | bounds_sphere | color | asset:<Kind> | entity | component:<Key> | enum | bitflags | struct | object | array */
  valueKind: string;
  rawKind?: string;
  /** True when the Rust field is Option<T> and needs an OptionalFieldWrapper (non-asset/non-entity). */
  optional?: boolean;
  /** Element valueKind for array / Vec<T> fields (e.g. "string", "float", "int"). */
  elementKind?: string;
  label: string;
  group: string;
  groupOrder: number;
  order: number;
  tooltip?: string;
  unit?: string;
  widget: string;
  min?: number;
  max?: number;
  step?: number;
  speed?: number;
  logarithmic?: boolean;
  hdr?: boolean;
  choices?: PropertyChoice[];
  flags?: string[];
  mixChannels?: Array<{ label: string; min?: number | null; max?: number | null }>;
  assetKind?: string;
  nullable?: boolean;
  readOnly?: boolean;
  hidden?: boolean;
  visibleIf?: string;
  active?: boolean;
  defaultValue?: unknown;
  value?: unknown;
  customProps?: Record<string, unknown>;
  domId?: string;
  overrideState?: PropertyOverrideSlot;
  lockedReason?: string;
  diagnostic?: PropertyDiagnosticSlot;
  metaBadges?: string[];
  /** Extra source-specific payload (e.g. Material 2.0 item metadata for handlers). */
  sourceMeta?: Record<string, unknown>;
}

export interface PropertySectionSpec {
  name: string;
  order: number;
  fields: PropertyFieldSpec[];
}

const CHOICE_DISPLAY_LABELS: Record<string, string> = {
  persistent: "常驻域",
  auto_partition: "自动分桶",
  manual: "手动盒",
  auto: "自动",
  always_resident: "常驻",
  on_demand: "按需",
  distance: "世界距离",
  screen_size: "屏幕占比",
};

export function formatChoiceLabel(raw: string): string {
  return CHOICE_DISPLAY_LABELS[raw] ?? raw;
}

export function unwrapOptionKind(rawKind: string): { isOption: boolean; inner: string } {
  const compact = rawKind.replace(/\s+/g, "");
  if (compact.startsWith("Option<") && compact.endsWith(">")) {
    return { isOption: true, inner: compact.slice(7, -1) };
  }
  return { isOption: false, inner: compact };
}

export function isUnsignedIntKind(rawKind: string): boolean {
  const { inner } = unwrapOptionKind(rawKind);
  return /^u(?:8|16|32|64|size)$/.test(inner);
}

export function extractArrayElementKind(rawKind: string): string | undefined {
  const { inner } = unwrapOptionKind(rawKind);
  if (inner.startsWith("Vec<") && inner.endsWith(">")) {
    return normalizeValueKind(inner.slice(4, -1));
  }
  if (inner.endsWith("[]")) {
    return normalizeValueKind(inner.slice(0, -2));
  }
  return undefined;
}

export function normalizeValueKind(rawKind: string, meta?: PropertyUiMeta | null): string {
  const { inner: k } = unwrapOptionKind(rawKind);
  if (meta?.color || k === "color") return "color";
  if (meta?.widget === "quat" || k === "quat" || k === "Quat") return "quat";
  if (meta?.widget === "mat4" || k === "mat4" || k === "Mat4" || k === "[f32;16]" || k === "[f64;16]") {
    return "mat4";
  }
  if (k === "([f32;3],[f32;3])" || k === "([f64;3],[f64;3])" || k === "aabb" || k === "Aabb") {
    return "bounds_aabb";
  }
  if (k === "([f32;3],f32)" || k === "([f64;3],f64)" || k === "sphere" || k === "BoundingSphere") {
    return "bounds_sphere";
  }
  if (k === "bool") return "bool";
  if (k === "String" || k === "string" || k === "&str") return "string";
  if (k === "int" || /^[iu](?:8|16|32|64|size)$/.test(k)) return "int";
  if (k === "float" || /^f(?:32|64)$/.test(k)) return "float";
  if (k === "vec2" || k === "[f32;2]" || k === "[f64;2]") return "vec2";
  if (k === "vec3" || k === "[f32;3]" || k === "[f64;3]") return "vec3";
  if (k === "vec4" || k === "[f32;4]" || k === "[f64;4]") return "vec4";
  if (k === "entity") return "entity";
  if (k.startsWith("component(") && k.endsWith(")")) return k;
  if (k === "AssetUid" || k === "asset") return "asset";
  if (k.startsWith("asset:")) return k;
  if (k.startsWith("hard_asset:") || k.startsWith("soft_asset:")) return k.slice(5);
  if (k.startsWith("Vec<") || k.endsWith("[]")) return "array";
  if (k === "struct" || k === "object" || (k.startsWith("(") && k.endsWith(")"))) return "struct";
  return k;
}

export function extractAssetKind(rawKind: string, valueKind: string): string | undefined {
  const { inner } = unwrapOptionKind(rawKind);
  if (valueKind.startsWith("asset:")) return valueKind.slice(6);
  if (inner.startsWith("asset:")) return inner.slice(6);
  if (inner.startsWith("hard_asset:") || inner.startsWith("soft_asset:")) return inner.slice(11);
  if (valueKind === "asset" || inner === "AssetUid") return "";
  return undefined;
}

export function resolveWidgetKey(field: Pick<PropertyFieldSpec, "widget" | "valueKind" | "hdr" | "choices" | "flags" | "min" | "max" | "mixChannels">): string {
  if (field.widget && field.widget !== "default") return field.widget;
  if (field.mixChannels && field.mixChannels.length > 0) return "mix_vec";
  if (field.flags && field.flags.length > 0) return "bitflags";
  if (field.choices && field.choices.length > 0) {
    return field.choices.length <= 4 && field.choices.every((c) => c.label.length <= 6)
      ? "segmented"
      : "select";
  }
  if (field.valueKind === "color") return field.hdr ? "color_hdr" : "color";
  if (field.valueKind === "asset" || field.valueKind.startsWith("asset:")) return "asset_ref";
  if (field.valueKind === "entity" || field.valueKind.startsWith("component(")) return "entity_ref";
  if (field.valueKind === "bool") return "toggle";
  if (field.valueKind === "vec2" || field.valueKind === "vec3" || field.valueKind === "vec4") return "vector";
  if (field.valueKind === "quat") return "quat";
  if (field.valueKind === "mat4") return "mat4";
  if (field.valueKind === "bounds_aabb") return "bounds_aabb";
  if (field.valueKind === "bounds_sphere") return "bounds_sphere";
  if (field.valueKind === "array") return "array";
  if (field.valueKind === "struct" || field.valueKind === "object") return "struct";
  if (field.valueKind === "int") {
    if (field.min !== undefined && field.max !== undefined) return "slider";
    return "int";
  }
  if (field.valueKind === "float") {
    if (field.min !== undefined && field.max !== undefined) return "slider";
    return "drag";
  }
  return "text";
}

const OPTIONAL_FIELD_NAMED_DEFAULTS: Record<string, unknown> = {
  lod_range: 128,
  split_threshold: 64,
  represents_group: 1,
  parent_group: 0,
  load_range: 128,
  unload_range: 144,
};

export function defaultValueForOptionalField(field: PropertyFieldSpec): unknown {
  if (field.defaultValue !== undefined && field.defaultValue !== null) {
    return field.defaultValue;
  }
  if (Object.prototype.hasOwnProperty.call(OPTIONAL_FIELD_NAMED_DEFAULTS, field.name)) {
    return OPTIONAL_FIELD_NAMED_DEFAULTS[field.name];
  }
  if (field.choices && field.choices.length > 0) return field.choices[0].value;
  switch (field.valueKind) {
    case "bounds_aabb":
      return [[-10, -10, -10], [10, 10, 10]];
    case "bounds_sphere":
      return [[0, 0, 0], 10];
    case "quat":
      return [0, 0, 0, 1];
    case "mat4":
      return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
    case "vec2":
      return [0, 0];
    case "vec3":
      return [0, 0, 0];
    case "vec4":
      return [0, 0, 0, 0];
    case "color":
      return [1, 1, 1];
    case "array":
      return [];
    case "bool":
      return false;
    case "string":
      return "";
    case "int":
    case "float": {
      const lo = field.min ?? -Infinity;
      const hi = field.max ?? Infinity;
      const seed = lo > 0 ? lo : 0;
      return Math.max(lo, Math.min(hi, seed));
    }
    default:
      return "";
  }
}

/** Evaluates simple `@visible_if` expressions against a record of values. */
export function evalPropertyVisibleIf(
  expr: string | null | undefined,
  context: Record<string, unknown>
): boolean {
  if (!expr || !expr.trim()) return true;
  const trimmed = expr.trim();
  if (trimmed.includes("||")) {
    return trimmed.split("||").some((part) => evalPropertyVisibleIf(part, context));
  }
  if (trimmed.includes("&&")) {
    return trimmed.split("&&").every((part) => evalPropertyVisibleIf(part, context));
  }
  if (trimmed.startsWith("!")) {
    return !evalPropertyVisibleIf(trimmed.slice(1), context);
  }
  const cmpMatch = trimmed.match(/^([A-Za-z0-9_.]+)\s*(==|!=|>=|<=|>|<)\s*(.+)$/);
  if (cmpMatch) {
    const [, lhs, op, rawRhs] = cmpMatch;
    const actual = context[lhs];
    const rhsStr = rawRhs.trim().replace(/^["']|["']$/g, "");
    if (op === "==" || op === "!=") {
      const equal = String(actual ?? false) === rhsStr;
      return op === "==" ? equal : !equal;
    }
    const lhsNum = Number(actual);
    const rhsNum = Number(rhsStr);
    if (!Number.isFinite(lhsNum) || !Number.isFinite(rhsNum)) return false;
    if (op === ">") return lhsNum > rhsNum;
    if (op === ">=") return lhsNum >= rhsNum;
    if (op === "<") return lhsNum < rhsNum;
    if (op === "<=") return lhsNum <= rhsNum;
  }
  const val = context[trimmed];
  if (typeof val === "boolean") return val;
  if (typeof val === "number") return val !== 0;
  if (typeof val === "string") return val.length > 0 && val !== "false" && val !== "0";
  return Boolean(val);
}

function buildFieldFromMeta(
  source: PropertySource,
  idPrefix: string,
  name: string,
  path: string[],
  rawKind: string,
  value: unknown,
  defaultValue: unknown,
  meta: PropertyUiMeta | FieldHint | null | undefined,
  fallbackOrder: number
): PropertyFieldSpec {
  const { isOption } = unwrapOptionKind(rawKind);
  const valueKind = normalizeValueKind(rawKind, meta);
  const assetKind = extractAssetKind(rawKind, valueKind);
  const elementKind = valueKind === "array" ? extractArrayElementKind(rawKind) : undefined;
  const choices: PropertyChoice[] | undefined =
    meta?.choices && meta.choices.length > 0
      ? meta.choices.map((c) => ({ value: c, label: formatChoiceLabel(c) }))
      : undefined;
  const flags = meta?.flags && meta.flags.length > 0 ? [...meta.flags] : undefined;
  const explicitWidget = meta?.widget?.trim() || "";
  const nullable = Boolean(meta?.nullable) || isOption;
  const handlesNullNatively =
    valueKind === "asset" ||
    valueKind.startsWith("asset:") ||
    valueKind === "entity" ||
    valueKind.startsWith("component(");
  const optional = isOption && !handlesNullNatively ? true : undefined;
  const effectiveMin = meta?.min ?? (isUnsignedIntKind(rawKind) ? 0 : undefined);

  const draft: PropertyFieldSpec = {
    id: `${idPrefix}:${name}`,
    name,
    path,
    source,
    valueKind,
    rawKind,
    optional,
    elementKind,
    label: (meta?.label && meta.label.trim()) || name,
    group: (meta?.group && meta.group.trim()) || "属性",
    groupOrder: meta?.group_order ?? 100,
    order: meta?.order ?? fallbackOrder,
    tooltip: meta?.tooltip?.trim() || undefined,
    unit: meta?.unit?.trim() || undefined,
    widget: explicitWidget || "default",
    min: effectiveMin,
    max: meta?.max ?? undefined,
    step: meta?.step ?? undefined,
    speed: meta?.speed ?? undefined,
    logarithmic: meta?.logarithmic || undefined,
    hdr: meta?.hdr || undefined,
    choices,
    flags,
    assetKind,
    nullable,
    readOnly: meta?.read_only || undefined,
    hidden: meta?.hidden || undefined,
    visibleIf: meta?.visible_if?.trim() || undefined,
    active: true,
    defaultValue,
    value,
    customProps: meta?.custom_props ?? undefined,
  };
  draft.widget = resolveWidgetKey(draft);
  return draft;
}

/** Source Adapter 1: Rust ECS Component (`ComponentType` + live values) → Unified `PropertyFieldSpec[]`. */
export function componentToPropertyFields(
  type: ComponentType,
  data: ComponentValue,
  defaults?: ComponentValue
): PropertyFieldSpec[] {
  const hintMap = new Map<string, FieldHint>((type.hints ?? []).map((h) => [h.field, h]));
  return type.fields.map(([name, rawKind], index) => {
    const hint = hintMap.get(name);
    const val = data[name];
    const defVal = defaults?.[name];
    const field = buildFieldFromMeta(
      "component",
      `comp:${type.key}`,
      name,
      [name],
      rawKind,
      val,
      defVal,
      hint,
      (index + 1) * 10
    );
    if (defVal !== undefined && val !== undefined && JSON.stringify(val) !== JSON.stringify(defVal)) {
      field.overrideState = {
        overridden: true,
        canToggle: false,
        resetLabel: "恢复默认值",
      };
    }
    return field;
  });
}

/** Source Adapter 2: Rust Behavior (`BehaviorProperty[]` + overrides) → Unified `PropertyFieldSpec[]`. */
export function behaviorToPropertyFields(
  bindingKey: string | number,
  properties: BehaviorProperty[],
  overrides: ComponentValue
): PropertyFieldSpec[] {
  return properties.map((prop, index) => {
    const hasOverride = Object.prototype.hasOwnProperty.call(overrides, prop.name);
    const current = hasOverride ? overrides[prop.name] : prop.default;
    const field = buildFieldFromMeta(
      "behavior",
      `bhv:${bindingKey}`,
      prop.name,
      ["overrides", prop.name],
      prop.kind,
      current,
      prop.default,
      prop.ui,
      (index + 1) * 10
    );
    field.overrideState = {
      overridden: hasOverride,
      canToggle: false,
      isRequiredMissing: !hasOverride && prop.default == null,
      resetLabel: prop.default == null ? "清除参数" : "恢复脚本默认值",
    };
    return field;
  });
}

function paramTyToValueKind(ty: string, widget: UiWidgetKind): string {
  if (typeof widget === "object" && "color" in widget) return "color";
  if (ty === "f32") return "float";
  if (ty === "i32" || ty === "u32") return "int";
  return ty;
}

function paramValueToPlain(val: ParamValue): unknown {
  return val.value;
}

/** Source Adapter 3: Shader/Material 2.0 (`ShaderEntrySchema` + `MaterialInspectionV2`) → Unified `PropertyFieldSpec[]`. */
export function materialSchemaToPropertyFields(
  shader: ShaderEntrySchema | null | undefined,
  inspection: MaterialInspectionV2,
  showInactive = false
): PropertyFieldSpec[] {
  if (!shader) return [];
  const { authoring, resolved, effective_lock_static_switches } = inspection;
  const isChild = Boolean(authoring.parent);
  const switchesLocked = effective_lock_static_switches || shader.lock_static_switches;
  const groups = buildInspectorGroups(
    shader,
    resolved.keywords,
    resolved.render_state,
    switchesLocked,
    showInactive
  );
  const srgbMismatches = detectSrgbMismatches(shader, inspection.texture_diagnostics);
  const srgbBySlot = new Map(srgbMismatches.map((m) => [m.slot, m]));
  const dimMismatches = detectTextureDimMismatches(shader, inspection.texture_diagnostics);
  const dimBySlot = new Map(dimMismatches.map((m) => [m.slot, m]));
  const fields: PropertyFieldSpec[] = [];

  for (const grp of groups) {
    for (const item of grp.items) {
      if (item.kind === "param") {
        const { schema, layout, active } = item;
        const val = effectiveParamValue(resolved.params, layout);
        const overridden = isChild && isFieldOverridden(inspection, "param", layout.name);
        const extra = schema.ui_meta ?? undefined;
        const valueKind = paramTyToValueKind(layout.ty, schema.widget);
        let widget = extra?.widget?.trim() || "default";
        let min = extra?.min ?? undefined;
        let max = extra?.max ?? undefined;
        let hdr: boolean | undefined = extra?.hdr || undefined;
        let choices: PropertyChoice[] | undefined = extra?.choices?.length
          ? extra.choices.map((c) => ({ value: c, label: c }))
          : undefined;
        let mixChannels: PropertyFieldSpec["mixChannels"];
        let flags = extra?.flags?.length ? [...extra.flags] : undefined;

        if (widget === "default") {
          if (typeof schema.widget === "object" && "slider" in schema.widget) {
            widget = "slider";
            min = schema.widget.slider.min;
            max = schema.widget.slider.max;
          } else if (typeof schema.widget === "object" && "color" in schema.widget) {
            hdr = schema.widget.color.hdr;
            widget = hdr ? "color_hdr" : "color";
          } else if (typeof schema.widget === "object" && "enum" in schema.widget) {
            choices = schema.widget.enum.labels.map((lbl, idx) => ({ value: idx, label: lbl }));
            widget = choices.length <= 4 ? "segmented" : "select";
          } else if (schema.widget === "channel_mask") {
            widget = "channel_mask";
            flags = ["R", "G", "B", "A"];
          } else if (typeof schema.widget === "object" && "mix_vec" in schema.widget) {
            widget = "mix_vec";
            mixChannels = schema.widget.mix_vec.channels;
          }
        }

        const field: PropertyFieldSpec = {
          id: `mat:param:${layout.name}`,
          name: layout.name,
          path: ["params", layout.name],
          source: "material",
          valueKind,
          rawKind: layout.ty,
          label: extra?.label?.trim() || schema.display_name,
          group: grp.name,
          groupOrder: grp.order,
          order: schema.order,
          tooltip: extra?.tooltip?.trim() || schema.tooltip || undefined,
          unit: extra?.unit?.trim() || undefined,
          widget,
          min,
          max,
          step: extra?.step ?? (layout.ty === "f32" ? undefined : 1),
          speed: extra?.speed ?? (layout.ty === "f32" ? 0.01 : 1),
          logarithmic: extra?.logarithmic || undefined,
          hdr,
          choices,
          flags,
          mixChannels,
          readOnly: extra?.read_only || undefined,
          hidden: schema.hidden || extra?.hidden || undefined,
          visibleIf: schema.visible_if ?? extra?.visible_if ?? undefined,
          active,
          defaultValue: layout.default_value?.value,
          value: paramValueToPlain(val),
          customProps: extra?.custom_props ?? undefined,
          domId: `mat2-param-${layout.name}`,
          overrideState: isChild
            ? { overridden, canToggle: true, resetLabel: "重置为父材质值" }
            : undefined,
          sourceMeta: { materialKind: "param", paramType: val.type, paramValue: val },
        };
        field.widget = resolveWidgetKey(field);
        fields.push(field);
      } else if (item.kind === "texture") {
        const { schema, layout, active } = item;
        const currentUid = resolved.textures[layout.name] ?? null;
        const diag = inspection.texture_diagnostics[layout.name];
        const mismatch = srgbBySlot.get(layout.name);
        const dimMismatch = dimBySlot.get(layout.name);
        const overridden = isChild && isFieldOverridden(inspection, "texture", layout.name);
        const badges: string[] = [
          `${(layout.expected_srgb ?? layout.srgb) ? "sRGB" : "Linear"} · ${layout.dim.toUpperCase()}`,
        ];
        if (diag) {
          badges.push(
            diag.dimension === "d2_array"
              ? `实际: ${diag.effective_format} (${diag.layers ?? 1}层)`
              : `实际: ${diag.effective_format}`
          );
        }
        if (!currentUid) badges.push(`Fallback: ${layout.default_fallback ?? layout.fallback ?? "white"}`);
        if (schema.bind_keyword) badges.push(`BIND: ${schema.bind_keyword}`);
        const hints = schema.channel_hints.filter(Boolean).join(" · ");
        if (hints) badges.push(`[${hints}]`);

        fields.push({
          id: `mat:tex:${layout.name}`,
          name: layout.name,
          path: ["textures", layout.name],
          source: "material",
          valueKind: "asset:Texture",
          rawKind: "asset:Texture",
          label: schema.display_name,
          group: grp.name,
          groupOrder: grp.order,
          order: schema.order,
          tooltip: schema.tooltip || undefined,
          widget: "asset_ref",
          assetKind: "Texture",
          nullable: true,
          hidden: schema.hidden || undefined,
          visibleIf: schema.visible_if ?? undefined,
          active,
          value: currentUid,
          domId: `mat2-tex-${layout.name}`,
          overrideState: isChild
            ? { overridden, canToggle: true, resetLabel: "重置为父材质贴图" }
            : undefined,
          diagnostic: dimMismatch
            ? {
                level: "error",
                message: `贴图维度不匹配：Shader 槽位需要 ${dimMismatch.expectedDim.toUpperCase()}，当前贴图为 ${dimMismatch.actualDim.toUpperCase()}${dimMismatch.expectedDim === "d2_array" ? "（请在贴图导入设置中配置 array_layers ≥ 2）" : ""}`,
              }
            : mismatch
            ? {
                level: "warn",
                message: `色彩空间不匹配：Shader 期望 ${mismatch.expectedSrgb ? "sRGB" : "Linear"}，贴图实际为 ${mismatch.actualSrgb ? "sRGB" : "Linear"} (${mismatch.effectiveFormat})`,
                actionId: `fix-srgb:${layout.name}`,
                actionLabel: "一键修复 .meta",
              }
            : undefined,
          metaBadges: badges,
          sourceMeta: {
            materialKind: "texture",
            textureDim: layout.dim,
            bindKeyword: schema.bind_keyword ?? null,
            fallbackLabel: layout.default_fallback ?? layout.fallback ?? "white",
            mismatch,
            dimMismatch,
          },
        });
      } else {
        fields.push(
          buildKeywordPropertyField(
            item.schema,
            item.locked,
            item.active,
            grp.name,
            grp.order,
            inspection,
            isChild
          )
        );
      }
    }
  }
  return fields;
}

function buildKeywordPropertyField(
  schema: UiKeywordSchema,
  locked: boolean,
  active: boolean,
  groupName: string,
  groupOrder: number,
  inspection: MaterialInspectionV2,
  isChild: boolean
): PropertyFieldSpec {
  const val: VariantValue = inspection.resolved.keywords[schema.name] ?? schema.default_value;
  const isBool = typeof schema.default_value === "boolean";
  const overridden = isChild && isFieldOverridden(inspection, "keyword", schema.name);
  const choices: PropertyChoice[] | undefined = !isBool
    ? schema.options && schema.options.length > 0
      ? schema.options.map((opt) => ({ value: String(opt.value), label: opt.label || opt.name }))
      : schema.allowed_values.map((v) => ({ value: String(v), label: String(v) }))
    : undefined;
  const widget = isBool
    ? "toggle"
    : choices && choices.length <= 4 && choices.every((c) => c.label.length <= 6)
      ? "segmented"
      : "select";
  return {
    id: `mat:kw:${schema.name}`,
    name: schema.name,
    path: ["keywords", schema.name],
    source: "material",
    valueKind: isBool ? "bool" : "enum",
    rawKind: isBool ? "bool" : "keyword",
    label: schema.display_name,
    group: groupName,
    groupOrder,
    order: schema.order,
    tooltip: schema.tooltip || undefined,
    widget,
    choices,
    readOnly: locked || undefined,
    hidden: schema.hidden || undefined,
    visibleIf: schema.visible_if ?? undefined,
    active,
    defaultValue: schema.default_value,
    value: isBool ? Boolean(val) : String(val),
    domId: `mat2-kw-${schema.name}`,
    overrideState:
      isChild && !locked
        ? { overridden, canToggle: true, resetLabel: "重置为父材质开关" }
        : undefined,
    lockedReason: locked ? "祖先材质或 Shader 已锁定静态开关" : undefined,
    sourceMeta: {
      materialKind: "keyword",
      allowedValues: schema.allowed_values,
      surfaceOption: Boolean(schema.surface_option),
    },
  };
}

/** Builds unified `PropertyFieldSpec[]` for `@surface_option` keywords shown inside the top Surface Options card. */
export function materialSurfaceOptionFields(
  shader: ShaderEntrySchema | null | undefined,
  inspection: MaterialInspectionV2,
  showInactive = false
): PropertyFieldSpec[] {
  if (!shader) return [];
  const { authoring, resolved, effective_lock_static_switches } = inspection;
  const isChild = Boolean(authoring.parent);
  const switchesLocked = effective_lock_static_switches || shader.lock_static_switches;
  const items = buildSurfaceOptionKeywords(
    shader,
    resolved.keywords,
    resolved.render_state,
    switchesLocked,
    showInactive
  );
  return items.map((item) =>
    buildKeywordPropertyField(
      item.schema,
      item.locked,
      item.active,
      "表面选项",
      0,
      inspection,
      isChild
    )
  );
}

/** Groups fields into ordered sections, sorting groups by `groupOrder` and fields by `order`. */
export function groupPropertyFields(fields: PropertyFieldSpec[]): PropertySectionSpec[] {
  const map = new Map<string, PropertySectionSpec>();
  for (const field of fields) {
    const key = field.group || "属性";
    let sec = map.get(key);
    if (!sec) {
      sec = { name: key, order: field.groupOrder, fields: [] };
      map.set(key, sec);
    } else if (field.groupOrder < sec.order) {
      sec.order = field.groupOrder;
    }
    sec.fields.push(field);
  }
  const sections = Array.from(map.values()).filter((s) => s.fields.length > 0);
  sections.sort((a, b) => a.order - b.order || a.name.localeCompare(b.name));
  for (const sec of sections) {
    sec.fields.sort((a, b) => a.order - b.order || a.name.localeCompare(b.name));
  }
  return sections;
}

/** Filters grouped sections by search query; matching the component title/key preserves all fields. */
export function filterPropertySections(
  sections: PropertySectionSpec[],
  rawQuery: string,
  componentLabel = "",
  componentKey = ""
): { matchedComponent: boolean; sections: PropertySectionSpec[] } {
  const query = rawQuery.trim().toLowerCase();
  if (!query) return { matchedComponent: false, sections };
  const hay = `${componentLabel} ${componentKey}`.toLowerCase();
  if (hay.includes(query)) {
    return { matchedComponent: true, sections };
  }
  const matched: PropertySectionSpec[] = [];
  for (const sec of sections) {
    const secHit = sec.name.toLowerCase().includes(query);
    const fields = secHit
      ? sec.fields
      : sec.fields.filter((f) =>
          `${f.label} ${f.name} ${f.tooltip ?? ""}`.toLowerCase().includes(query)
        );
    if (fields.length > 0) {
      matched.push({ ...sec, fields });
    }
  }
  return { matchedComponent: false, sections: matched };
}
