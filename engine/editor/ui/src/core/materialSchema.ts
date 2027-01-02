/**
 * Pure reflection-driven Material 2.0 UI schema engine.
 *
 * Zero React/DOM dependencies so unit tests execute directly under `node --test`.
 */
import type {
  AssetRecord,
  MaterialInspectionV2,
  MaterialParamLayout,
  MaterialRenderState,
  MaterialTextureLayout,
  MaterialTomlV2,
  ParamValue,
  ShaderCapabilities,
  ShaderCompileDiagnostic,
  ShaderDiagnosticItem,
  ShaderDomain,
  ShaderEntrySchema,
  ShaderVariantSummary,
  TextureSlotDiagnostic,
  UiCustomDataField,
  UiKeywordSchema,
  UiParamSchema,
  UiTextureSchema,
  VariantValue,
} from "./types.ts";

export interface SchemaGroupSection {
  name: string;
  order: number;
  items: SchemaControlItem[];
}

export type SchemaControlItem =
  | {
      kind: "param";
      order: number;
      schema: UiParamSchema;
      layout: MaterialParamLayout;
      active: boolean;
      visible: boolean;
    }
  | {
      kind: "texture";
      order: number;
      schema: UiTextureSchema;
      layout: MaterialTextureLayout;
      active: boolean;
      visible: boolean;
    }
  | {
      kind: "keyword";
      order: number;
      schema: UiKeywordSchema;
      locked: boolean;
      active: boolean;
    };

export interface SurfaceOptionKeywordItem {
  schema: UiKeywordSchema;
  locked: boolean;
  active: boolean;
}

export interface GhostTextureIssue {
  slot: string;
  textureUid: string;
}

export interface SrgbMismatchIssue {
  slot: string;
  textureUid: string;
  packagePath: string;
  expectedSrgb: boolean;
  actualSrgb: boolean;
  effectiveFormat: string;
}

export interface TextureDimMismatchIssue {
  slot: string;
  textureUid: string;
  packagePath: string;
  expectedDim: "d2" | "cube" | "d2_array" | "d3";
  actualDim: "d2" | "cube" | "d2_array";
  layers: number;
}

export function cloneAuthoring(mat: MaterialTomlV2): MaterialTomlV2 {
  return {
    schema_version: mat.schema_version ?? 2,
    uid: mat.uid,
    shader: mat.shader ?? null,
    parent: mat.parent ?? null,
    lock_static_switches: Boolean(mat.lock_static_switches),
    render_state: { ...(mat.render_state ?? {}) },
    params: structuredClone(mat.params ?? {}),
    textures: { ...(mat.textures ?? {}) },
    samplers: structuredClone(mat.samplers ?? {}),
    keywords: { ...(mat.keywords ?? {}) },
  };
}

/** Evaluates simple `@visible_if` expressions like `USE_WIND`, `!USE_UNLIT`, `SHADING_MODEL == ClearCoat`, `blend == mask`. */
export function evalVisibleIf(
  expr: string | null | undefined,
  keywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState,
  shaderKeywords?: UiKeywordSchema[]
): boolean {
  if (!expr || !expr.trim()) return true;
  const trimmed = expr.trim();
  if (trimmed.includes("||")) {
    return trimmed
      .split("||")
      .some((part) => evalVisibleIf(part, keywords, renderState, shaderKeywords));
  }
  if (trimmed.includes("&&")) {
    return trimmed
      .split("&&")
      .every((part) => evalVisibleIf(part, keywords, renderState, shaderKeywords));
  }
  if (trimmed.startsWith("!")) {
    return !evalVisibleIf(trimmed.slice(1), keywords, renderState, shaderKeywords);
  }
  const eqMatch = trimmed.match(/^([A-Za-z0-9_]+)\s*(==|!=)\s*(.+)$/);
  if (eqMatch) {
    const [, lhs, op, rawRhs] = eqMatch;
    const actual = resolveSymbol(lhs, keywords, renderState);
    const rhs = rawRhs.trim().replace(/^["']|["']$/g, "");
    let expected = rhs;
    const kwSchema = shaderKeywords?.find((k) => k.name === lhs);
    if (kwSchema?.options && kwSchema.options.length > 0) {
      const opt = kwSchema.options.find((o) => o.name === rhs || o.label === rhs);
      if (opt) expected = String(opt.value);
    }
    const equal = String(actual ?? false) === expected;
    return op === "==" ? equal : !equal;
  }
  const val = resolveSymbol(trimmed, keywords, renderState);
  if (typeof val === "boolean") return val;
  if (typeof val === "number") return val !== 0;
  if (typeof val === "string") return val.length > 0 && val !== "false" && val !== "0";
  return false;
}

function resolveSymbol(
  name: string,
  keywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): VariantValue | undefined {
  if (name in keywords) return keywords[name];
  if (renderState) {
    if (name === "USE_ALPHA_MASK") return renderState.blend === "mask";
    if (name === "DOUBLE_SIDED") return renderState.cull === "none";
    if (name === "blend") return renderState.blend;
    if (name === "cull") return renderState.cull;
    if (name === "depth_write") return renderState.depth_write;
  }
  return undefined;
}

/** Builds the normalized static keyword map needed to compile/match a material's active variant. */
export function buildVariantCompileTuple(
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): Record<string, VariantValue> {
  const merged: Record<string, VariantValue> = {
    ...(shader?.default_keywords ?? {}),
    ...effectiveKeywords,
  };
  if (renderState) {
    merged.USE_ALPHA_MASK = renderState.blend === "mask";
    merged.DOUBLE_SIDED = renderState.cull === "none";
  }
  const allowed = new Set<string>();
  for (const list of Object.values(shader?.inferred_pass_keywords ?? {})) {
    for (const k of list) allowed.add(k);
  }
  for (const k of Object.keys(shader?.default_keywords ?? {})) allowed.add(k);
  allowed.add("USE_ALPHA_MASK");
  allowed.add("DOUBLE_SIDED");
  const out: Record<string, VariantValue> = {};
  for (const key of Object.keys(merged).sort()) {
    if (allowed.size === 0 || allowed.has(key)) {
      out[key] = merged[key];
    }
  }
  return out;
}

/**
 * Returns `true` when the shader's currently loaded primary variants (`forward` / `gbuffer`)
 * already contain an exact match for the material's active static keyword tuple.
 */
export function hasCompiledVariant(
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): boolean {
  if (!shader || shader.variants.length === 0) return false;
  const merged = buildVariantCompileTuple(shader, effectiveKeywords, renderState);
  const primaryPasses = shader.variants.filter(
    (v) =>
      v.pass === "forward" ||
      v.pass === "gbuffer" ||
      v.pass === "custom_post" ||
      v.role === "forward_opaque" ||
      v.role === "deferred" ||
      v.role === "custom_post"
  );
  const pool = primaryPasses.length > 0 ? primaryPasses : shader.variants;
  const inferred = shader.inferred_pass_keywords ?? {};
  return pool.some((variant) => {
    const scope = inferred[variant.pass];
    const keys = scope && scope.length > 0 ? scope : Object.keys(variant.values);
    for (const k of keys) {
      if (k === "USE_PLANAR_CLIP") continue;
      const expected = merged[k] ?? shader.default_keywords?.[k];
      const compiled = variant.values[k] ?? shader.default_keywords?.[k];
      if (expected !== undefined && compiled !== expected) return false;
    }
    return true;
  });
}

/** Finds the best matching compiled forward/gbuffer variant for the material's active keywords. */
export function matchActiveVariant(
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): ShaderVariantSummary | null {
  if (!shader || shader.variants.length === 0) return null;
  const merged: Record<string, VariantValue> = {
    ...(shader.default_keywords ?? {}),
    ...effectiveKeywords,
  };
  if (renderState?.blend === "mask") merged.USE_ALPHA_MASK = true;
  if (renderState) merged.DOUBLE_SIDED = renderState.cull === "none";
  const primaryPasses = shader.variants.filter(
    (v) =>
      v.pass === "forward" ||
      v.pass === "gbuffer" ||
      v.pass === "custom_post" ||
      v.role === "forward_opaque" ||
      v.role === "deferred" ||
      v.role === "custom_post"
  );
  const pool = primaryPasses.length > 0 ? primaryPasses : shader.variants;
  let best: ShaderVariantSummary | null = null;
  let bestScore = -1;
  for (const variant of pool) {
    let score = variant.pass === "forward" ? 2 : 1;
    let exact = true;
    for (const [k, v] of Object.entries(variant.values)) {
      const actual = merged[k];
      if (actual === v) {
        score += 10;
      } else {
        exact = false;
      }
    }
    if (exact) score += 100;
    if (score > bestScore) {
      bestScore = score;
      best = variant;
    }
  }
  return best;
}

/** Computes compiler-reflected active param & texture name sets for the current variant. */
export function resolveActiveReflection(
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): {
  variant: ShaderVariantSummary | null;
  capabilities: ShaderCapabilities | null;
  activeParamNames: Set<string>;
  activeTextureNames: Set<string>;
} {
  if (!shader) {
    return {
      variant: null,
      capabilities: null,
      activeParamNames: new Set(),
      activeTextureNames: new Set(),
    };
  }
  const variant = matchActiveVariant(shader, effectiveKeywords, renderState);
  const caps = variant?.capabilities ?? null;
  const activeParamNames = new Set<string>();
  const activeTextureNames = new Set<string>();
  if (caps && caps.active_params.length > 0) {
    for (const idx of caps.active_params) {
      const p = shader.layout.params[idx];
      if (p) activeParamNames.add(p.name);
    }
  } else {
    for (const p of shader.layout.params) activeParamNames.add(p.name);
  }
  if (caps) {
    for (const idx of caps.active_textures) {
      const t = shader.layout.textures[idx];
      if (t) activeTextureNames.add(t.name);
    }
  } else {
    for (const t of shader.layout.textures) activeTextureNames.add(t.name);
  }
  return { variant, capabilities: caps, activeParamNames, activeTextureNames };
}

// Layout and edits must evaluate layer gates against the same defaults, even
// when the material contains only a sparse subset of the shader's keywords.
function textureConditions(
  shader: ShaderEntrySchema,
  effectiveKeywords: Record<string, VariantValue>,
  state: MaterialRenderState
) {
  const keywords = { ...shader.default_keywords, ...effectiveKeywords };
  // resolveSymbol reads these derived flags from the effective render state.
  delete keywords.USE_ALPHA_MASK;
  delete keywords.DOUBLE_SIDED;
  return (slot: UiTextureSchema, enabledKey?: string) => {
    if (!slot.visible_if) return true;
    const scope = enabledKey ? { ...keywords, [enabledKey]: true } : keywords;
    return evalVisibleIf(slot.visible_if, scope, state, shader.ui_schema?.keywords);
  };
}

/**
 * Groups & orders all reflected params, textures, and keywords from `ShaderUiSchema` + `MaterialLayout`.
 * Respects `active_params`, `active_textures`, `visible_if`, and `showInactive`.
 */
export function buildInspectorGroups(
  shader: ShaderEntrySchema,
  effectiveKeywords: Record<string, VariantValue>,
  renderState: MaterialRenderState,
  effectiveLockStaticSwitches: boolean,
  showInactive = false
): SchemaGroupSection[] {
  const ui = shader.ui_schema;
  const { activeParamNames, activeTextureNames } = resolveActiveReflection(
    shader,
    effectiveKeywords,
    renderState
  );

  const groupOrder = new Map<string, number>();
  for (const g of ui?.groups ?? []) {
    groupOrder.set(g.name, g.order);
  }
  const sections = new Map<string, SchemaGroupSection>();
  const ensureSection = (name: string): SchemaGroupSection => {
    const key = name || "表面输入";
    let sec = sections.get(key);
    if (!sec) {
      sec = { name: key, order: groupOrder.get(key) ?? 100, items: [] };
      sections.set(key, sec);
    }
    return sec;
  };

  const shaderKeywords = ui?.keywords ?? [];
  const paramSchemaMap = new Map((ui?.params ?? []).map((p) => [p.name, p]));
  for (let i = 0; i < shader.layout.params.length; i++) {
    const layout = shader.layout.params[i];
    const schema: UiParamSchema = paramSchemaMap.get(layout.name) ?? {
      name: layout.name,
      display_name: layout.name,
      group: "表面输入",
      order: i * 10,
      tooltip: "",
      hidden: false,
      visible_if: null,
      widget: "default",
    };
    if (schema.hidden && !showInactive) continue;
    const condOk = evalVisibleIf(schema.visible_if, effectiveKeywords, renderState, shaderKeywords);
    const active = activeParamNames.has(layout.name) && condOk;
    if (!active && !showInactive) continue;
    ensureSection(schema.group).items.push({
      kind: "param",
      order: schema.order,
      schema,
      layout,
      active,
      visible: active,
    });
  }

  const texSchemaMap = new Map((ui?.textures ?? []).map((t) => [t.name, t]));
  const conditionMet = textureConditions(shader, effectiveKeywords, renderState);
  for (let i = 0; i < shader.layout.textures.length; i++) {
    const layout = shader.layout.textures[i];
    const schema: UiTextureSchema = texSchemaMap.get(layout.name) ?? {
      name: layout.name,
      display_name: layout.name,
      group: "贴图",
      order: i * 10,
      tooltip: "",
      channel_hints: [null, null, null, null],
      bind_keyword: null,
      hidden: false,
      visible_if: null,
    };
    if (schema.hidden && !showInactive) continue;
    const condOk = conditionMet(schema);
    // Textures with `@bind_keyword` remain visible when their keyword is off so users can assign
    // a texture to automatically turn the keyword ON!
    const active = activeTextureNames.has(layout.name) && condOk;
    const shownByBind = Boolean(schema.bind_keyword) && condOk;
    if (!active && !shownByBind && !showInactive) continue;
    ensureSection(schema.group).items.push({
      kind: "texture",
      order: schema.order,
      schema,
      layout,
      active,
      visible: active || shownByBind,
    });
  }

  for (const kw of shaderKeywords) {
    if (kw.surface_option) continue;
    if (kw.hidden && !showInactive) continue;
    const condOk = evalVisibleIf(kw.visible_if, effectiveKeywords, renderState, shaderKeywords);
    if (!condOk && !showInactive) continue;
    ensureSection(kw.group || "功能开关").items.push({
      kind: "keyword",
      order: kw.order,
      schema: kw,
      locked: effectiveLockStaticSwitches || kw.locked_for_children,
      active: condOk,
    });
  }

  const result = Array.from(sections.values()).filter((s) => s.items.length > 0);
  result.sort((a, b) => a.order - b.order || a.name.localeCompare(b.name));
  for (const sec of result) {
    sec.items.sort((a, b) => a.order - b.order);
  }
  return result;
}

/**
 * Extracts `@surface_option` keywords destined for the top `Surface Options` card,
 * sorted by `order` and respecting `hidden` / `visible_if` unless `showInactive` is true.
 */
export function buildSurfaceOptionKeywords(
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState: MaterialRenderState,
  effectiveLockStaticSwitches: boolean,
  showInactive = false
): SurfaceOptionKeywordItem[] {
  const shaderKeywords = shader?.ui_schema?.keywords ?? [];
  const items: SurfaceOptionKeywordItem[] = [];
  for (const kw of shaderKeywords) {
    if (!kw.surface_option) continue;
    if (kw.hidden && !showInactive) continue;
    const condOk = evalVisibleIf(kw.visible_if, effectiveKeywords, renderState, shaderKeywords);
    if (!condOk && !showInactive) continue;
    items.push({
      schema: kw,
      locked: effectiveLockStaticSwitches || kw.locked_for_children,
      active: condOk,
    });
  }
  items.sort((a, b) => a.schema.order - b.schema.order || a.schema.name.localeCompare(b.schema.name));
  return items;
}

/**
 * Updates one field in `authoring.render_state`, synchronizing linked static switches
 * (`blend == "mask"` -> `USE_ALPHA_MASK`, `cull == "none"` -> `DOUBLE_SIDED`).
 */
export function applyRenderStateOverride<K extends keyof NonNullable<MaterialTomlV2["render_state"]>>(
  authoring: MaterialTomlV2,
  key: K,
  val: NonNullable<MaterialTomlV2["render_state"]>[K],
  bindings?: TextureBindingContext
): MaterialTomlV2 {
  const next = cloneAuthoring(authoring);
  next.render_state = { ...(next.render_state ?? {}), [key]: val };
  if (key === "blend") {
    next.keywords = { ...(next.keywords ?? {}), USE_ALPHA_MASK: val === "mask" };
  } else if (key === "cull") {
    next.keywords = { ...(next.keywords ?? {}), DOUBLE_SIDED: val === "none" };
  }
  return syncTextureKeywords(authoring, next, bindings);
}

/** Slices a `vec2`/`vec3`/`vec4` `ParamValue` into numeric channels for `MIXVEC` widgets. */
export function sliceMixVecChannels(val: ParamValue): number[] {
  if (val.type === "vec2" || val.type === "vec3" || val.type === "vec4") {
    return [...val.value];
  }
  if (val.type === "f32" || val.type === "i32" || val.type === "u32") {
    return [val.value];
  }
  return [0];
}

/** Writes one component back into a `vec2`/`vec3`/`vec4` `ParamValue` without mutating the original. */
export function updateMixVecChannel(val: ParamValue, channelIndex: number, nextScalar: number): ParamValue {
  if (val.type === "vec2") {
    const out: [number, number] = [...val.value];
    if (channelIndex >= 0 && channelIndex < 2) out[channelIndex] = nextScalar;
    return { type: "vec2", value: out };
  }
  if (val.type === "vec3") {
    const out: [number, number, number] = [...val.value];
    if (channelIndex >= 0 && channelIndex < 3) out[channelIndex] = nextScalar;
    return { type: "vec3", value: out };
  }
  if (val.type === "vec4") {
    const out: [number, number, number, number] = [...val.value];
    if (channelIndex >= 0 && channelIndex < 4) out[channelIndex] = nextScalar;
    return { type: "vec4", value: out };
  }
  return { type: "f32", value: nextScalar };
}

export interface TextureBindingContext {
  shader: ShaderEntrySchema;
  parent: MaterialInspectionV2["parent_resolved"];
}

// Rebuild from the sparse draft. Resolved textures still contain the old overrides
// during a reset, and active_textures describes the variant *before* the edit.
function syncTextureKeywords(
  before: MaterialTomlV2,
  next: MaterialTomlV2,
  context?: TextureBindingContext,
  editedSlot?: string
): MaterialTomlV2 {
  if (!context) return next;
  const { shader, parent } = context;
  const ui = shader.ui_schema;
  if (!ui || shader.lock_static_switches || parent?.lock_static_switches) return next;
  const declared = new Set(shader.layout.textures.map(t => t.name));
  const groups = new Map<string, UiTextureSchema[]>();
  for (const slot of ui.textures) {
    const key = slot.bind_keyword;
    if (!key || !declared.has(slot.name)) continue;
    const group = groups.get(key) ?? [];
    group.push(slot);
    groups.set(key, group);
  }

  const textures = { ...parent?.textures, ...next.textures };
  const inheritedState = parent?.render_state ?? shader.default_render_state;
  const layerConditions = (doc: MaterialTomlV2) =>
    textureConditions(shader, { ...parent?.keywords, ...doc.keywords }, {
      ...inheritedState,
      blend: doc.render_state?.blend ?? inheritedState.blend,
      cull: doc.render_state?.cull ?? inheritedState.cull,
      depth_write: doc.render_state?.depth_write ?? inheritedState.depth_write,
    });
  const wasEnabled = layerConditions(before);
  const isEnabled = layerConditions(next);

  for (const [key, slots] of groups) {
    if (next.parent && ui.keywords.some(k => k.name === key && k.locked_for_children)) continue;
    if (slots.length === 1) {
      // A single-slot binding follows direct edits only. On reset the parent
      // owns both values, including any explicit keyword override.
      if (editedSlot !== slots[0].name) continue;
      next.keywords ??= {};
      if (Object.hasOwn(next.textures ?? {}, editedSlot)) next.keywords[key] = Boolean(textures[editedSlot]);
      else delete next.keywords[key];
      continue;
    }
    // A layer switch may hide or reveal saved images without editing a slot.
    const affected = editedSlot !== undefined
      ? slots.some(s => s.name === editedSlot)
      : slots.some(s => wasEnabled(s, key) !== isEnabled(s, key));
    if (!affected) continue;
    // @hidden only controls presentation. Test with the binding enabled so an
    // empty variant can accept its first texture.
    const enabled = slots.some(s => Boolean(textures[s.name]) && isEnabled(s, key));
    const inherited = parent?.keywords[key] ?? shader.default_keywords[key] ?? false;
    next.keywords ??= {};
    if (parent && enabled === inherited) {
      delete next.keywords[key];
    } else if (editedSlot !== undefined || enabled || next.keywords[key] || inherited) {
      next.keywords[key] = enabled;
    }
  }
  return next;
}

export function applyKeywordOverride(
  authoring: MaterialTomlV2,
  key: string,
  value: VariantValue,
  bindings?: TextureBindingContext
): MaterialTomlV2 {
  const next = cloneAuthoring(authoring);
  next.keywords = { ...next.keywords, [key]: value };
  return syncTextureKeywords(authoring, next, bindings);
}

/** Set or explicitly clear a texture. Schema-less callers retain single-slot linkage. */
export function applyTextureBinding(
  authoring: MaterialTomlV2,
  slotName: string,
  textureUid: string | null,
  bindKeyword: string | null | undefined,
  staticSwitchesLocked: boolean,
  bindings?: TextureBindingContext
): MaterialTomlV2 {
  const next = cloneAuthoring(authoring);
  next.textures = next.textures ?? {};
  next.textures[slotName] = textureUid || null;
  if (staticSwitchesLocked) return next;
  if (bindings?.shader.ui_schema) return syncTextureKeywords(authoring, next, bindings, slotName);
  if (bindKeyword) {
    next.keywords = next.keywords ?? {};
    next.keywords[bindKeyword] = Boolean(textureUid);
  }
  return next;
}

/** Resets a single sparse override field on a child material back to its parent's inherited value. */
export function resetFieldToParent(
  authoring: MaterialTomlV2,
  category: "param" | "texture" | "keyword" | "sampler" | "render_state",
  key: string,
  bindings?: TextureBindingContext
): MaterialTomlV2 {
  const next = cloneAuthoring(authoring);
  if (category === "param" && next.params) {
    delete next.params[key];
  } else if (category === "texture" && next.textures) {
    delete next.textures[key];
    return syncTextureKeywords(authoring, next, bindings, key);
  } else if (category === "keyword" && next.keywords) {
    delete next.keywords[key];
    return syncTextureKeywords(authoring, next, bindings);
  } else if (category === "sampler" && next.samplers) {
    delete next.samplers[key];
  } else if (category === "render_state" && next.render_state) {
    delete (next.render_state as Record<string, unknown>)[key];
    return syncTextureKeywords(authoring, next, bindings);
  }
  return next;
}

/** Detects whether a child material's current value differs from its inherited parent value. */
export function isFieldOverridden(
  inspection: MaterialInspectionV2,
  category: "param" | "texture" | "keyword" | "sampler" | "render_state",
  key: string
): boolean {
  if (category === "param") return inspection.overridden_params.includes(key);
  if (category === "texture") return inspection.overridden_textures.includes(key);
  if (category === "keyword") return inspection.overridden_keywords.includes(key);
  if (category === "sampler") return inspection.overridden_samplers.includes(key);
  const rs = inspection.overridden_render_state as Record<string, unknown>;
  return rs[key] !== undefined && rs[key] !== null;
}

/**
 * Strictly resolves the exact Shader schema for a material without silently falling back to
 * `StandardLit` (which previously caused custom shaders to flash StandardLit fields while loading).
 */
export function resolveMaterialShaderSchema(
  shaders: ShaderEntrySchema[],
  shaderUid: string | null | undefined
): ShaderEntrySchema | null {
  if (!shaderUid) return null;
  return shaders.find((s) => s.uid === shaderUid) ?? null;
}

/** Maps a `@custom_data` component swizzle (`x`, `xy`, `rgb`, `xyzw`, etc.) to `[0..3]` lane indices. */
export function parseCustomDataLanes(components: string): number[] {
  const out: number[] = [];
  for (const ch of components) {
    const lane =
      ch === "x" || ch === "r"
        ? 0
        : ch === "y" || ch === "g"
        ? 1
        : ch === "z" || ch === "b"
        ? 2
        : ch === "w" || ch === "a"
        ? 3
        : -1;
    if (lane >= 0 && !out.includes(lane)) out.push(lane);
  }
  return out;
}

export function readCustomDataField(
  slot0: number[],
  slot1: number[],
  field: Pick<UiCustomDataField, "slot" | "components">
): number[] {
  const src = field.slot === 1 ? slot1 : slot0;
  return parseCustomDataLanes(field.components).map((lane) => Number(src[lane] ?? 0));
}

export function writeCustomDataField(
  slot0: number[],
  slot1: number[],
  field: Pick<UiCustomDataField, "slot" | "components">,
  values: number[]
): { slot0: [number, number, number, number]; slot1: [number, number, number, number] } {
  const next0: [number, number, number, number] = [
    Number(slot0[0] ?? 0),
    Number(slot0[1] ?? 0),
    Number(slot0[2] ?? 0),
    Number(slot0[3] ?? 0),
  ];
  const next1: [number, number, number, number] = [
    Number(slot1[0] ?? 0),
    Number(slot1[1] ?? 0),
    Number(slot1[2] ?? 0),
    Number(slot1[3] ?? 0),
  ];
  const dst = field.slot === 1 ? next1 : next0;
  const lanes = parseCustomDataLanes(field.components);
  lanes.forEach((lane, i) => {
    const v = Number(values[i] ?? 0);
    if (Number.isFinite(v)) dst[lane] = v;
  });
  return { slot0: next0, slot1: next1 };
}

/** Returns all structured diagnostic entries (supporting multi-error payloads + single fallback). */
export function diagnosticItems(diag: ShaderCompileDiagnostic): ShaderDiagnosticItem[] {
  if (diag.errors && diag.errors.length > 0) return diag.errors;
  return [
    {
      file: diag.file,
      line: diag.line,
      column: diag.column,
      message: diag.message,
      snippet: diag.snippet ?? null,
    },
  ];
}

/**
 * Finds inactive ("ghost") texture overrides bound in `authoring.textures` that are no longer
 * referenced by the active shader variant (or not declared in the current shader at all).
 */
export function detectGhostTextures(
  authoring: MaterialTomlV2,
  shader: ShaderEntrySchema | null | undefined,
  effectiveKeywords: Record<string, VariantValue>,
  renderState?: MaterialRenderState
): GhostTextureIssue[] {
  const { activeTextureNames } = resolveActiveReflection(shader, effectiveKeywords, renderState);
  const issues: GhostTextureIssue[] = [];
  for (const [slot, uid] of Object.entries(authoring.textures ?? {})) {
    if (!uid) continue;
    if (!activeTextureNames.has(slot)) {
      issues.push({ slot, textureUid: uid });
    }
  }
  return issues;
}

/** Detects texture dimension mismatches (e.g., 2D texture bound to a `texture_2d_array` slot). */
export function detectTextureDimMismatches(
  shader: ShaderEntrySchema | null | undefined,
  diagnostics: Record<string, TextureSlotDiagnostic>
): TextureDimMismatchIssue[] {
  if (!shader) return [];
  const issues: TextureDimMismatchIssue[] = [];
  for (const texLayout of shader.layout.textures) {
    const diag = diagnostics[texLayout.name];
    if (!diag) continue;
    const actualDim = diag.dimension ?? "d2";
    if (actualDim !== texLayout.dim) {
      issues.push({
        slot: texLayout.name,
        textureUid: diag.uid,
        packagePath: diag.package_path,
        expectedDim: texLayout.dim,
        actualDim,
        layers: diag.layers ?? 1,
      });
    }
  }
  return issues;
}

/** Detects sRGB vs Linear `.meta` mismatches against the shader's declared `@srgb`/`@linear` expectation. */
export function detectSrgbMismatches(
  shader: ShaderEntrySchema | null | undefined,
  diagnostics: Record<string, TextureSlotDiagnostic>
): SrgbMismatchIssue[] {
  if (!shader) return [];
  const issues: SrgbMismatchIssue[] = [];
  for (const texLayout of shader.layout.textures) {
    const diag = diagnostics[texLayout.name];
    if (!diag) continue;
    const expectedSrgb = Boolean(texLayout.expected_srgb ?? texLayout.srgb ?? false);
    if (diag.is_srgb_meta !== expectedSrgb) {
      issues.push({
        slot: texLayout.name,
        textureUid: diag.uid,
        packagePath: diag.package_path,
        expectedSrgb,
        actualSrgb: diag.is_srgb_meta,
        effectiveFormat: diag.effective_format,
      });
    }
  }
  return issues;
}

function decodeParamBytes(ty: MaterialParamLayout["ty"], bytes?: number[]): ParamValue {
  const buf = new Uint8Array(64);
  if (Array.isArray(bytes)) {
    for (let i = 0; i < Math.min(bytes.length, buf.length); i++) {
      buf[i] = bytes[i] & 0xff;
    }
  }
  const view = new DataView(buf.buffer);
  const f32 = (off: number) => (bytes && off + 4 <= bytes.length ? view.getFloat32(off, true) : 0);
  switch (ty) {
    case "f32":
      return { type: "f32", value: f32(0) };
    case "i32":
      return { type: "i32", value: bytes && bytes.length >= 4 ? view.getInt32(0, true) : 0 };
    case "u32":
      return { type: "u32", value: bytes && bytes.length >= 4 ? view.getUint32(0, true) : 0 };
    case "bool":
      return { type: "bool", value: Boolean(bytes && bytes.length >= 4 ? view.getUint32(0, true) !== 0 : false) };
    case "vec2":
      return { type: "vec2", value: [f32(0), f32(4)] };
    case "vec3":
      return { type: "vec3", value: [f32(0), f32(4), f32(8)] };
    case "vec4":
      return { type: "vec4", value: [f32(0), f32(4), f32(8), f32(12)] };
    case "mat4": {
      const m = new Array<number>(16);
      for (let i = 0; i < 16; i++) m[i] = f32(i * 4);
      return { type: "mat4", value: m };
    }
  }
}

/** Computes effective parameter value (resolved override -> shader default -> default_bytes -> type zero). */
export function effectiveParamValue(
  resolvedParams: Record<string, ParamValue>,
  layout: MaterialParamLayout
): ParamValue {
  return resolvedParams[layout.name] ?? layout.default_value ?? decodeParamBytes(layout.ty, layout.default_bytes);
}

export interface SelectableShaderOption {
  uid: string;
  label: string;
  category: string;
  builtin: boolean;
  domain: ShaderDomain;
  hidden: boolean;
  path: string;
  postStage?: "before_transparency" | "before_tonemap" | "after_tonemap" | null;
  postOrder?: number;
}

export interface GroupedShaderOptions {
  groupLabel: string;
  options: SelectableShaderOption[];
}

const BUILTIN_SURFACE_PATHS = new Set([
  "/engine/shaders/lit",
  "/engine/shaders/unlit",
]);

function filterShadersByDomains(
  shaders: ShaderEntrySchema[],
  assets: AssetRecord[],
  allowedDomains: Set<ShaderDomain>
): SelectableShaderOption[] {
  const shaderAssets = assets.filter((a) => a.kind === "ShaderLibrary");
  const assetByUid = new Map(shaderAssets.map((a) => [a.uid, a]));
  const seen = new Set<string>();
  const out: SelectableShaderOption[] = [];

  for (const s of shaders) {
    seen.add(s.uid);
    const domain: ShaderDomain = s.domain ?? "surface";
    const hidden = Boolean(s.hidden);
    if (!allowedDomains.has(domain) || hidden) continue;
    const asset = assetByUid.get(s.uid);
    const builtin = Boolean(asset?.builtin || s.path.startsWith("engine/"));
    const rawCat = (s.category ?? "").trim();
    const category = rawCat || (builtin ? "Built-in" : "");
    const displayPath = asset?.packagePath ?? s.path;
    const stageSuffix =
      domain === "post_process" && s.post_stage ? ` · ${s.post_stage}` : "";
    const label = s.name
      ? `${s.name} (${displayPath}${stageSuffix})`
      : `${displayPath}${stageSuffix}`;
    out.push({
      uid: s.uid,
      label,
      category,
      builtin,
      domain,
      hidden,
      path: displayPath,
      postStage: s.post_stage ?? null,
      postOrder: s.post_order,
    });
  }

  for (const asset of shaderAssets) {
    if (seen.has(asset.uid)) continue;
    if (
      asset.builtin ||
      asset.packagePath.startsWith("/engine/shaders/")
    ) {
      if (!BUILTIN_SURFACE_PATHS.has(asset.packagePath)) {
        continue;
      }
    }
    if (!allowedDomains.has("surface")) continue;
    out.push({
      uid: asset.uid,
      label: asset.builtin ? `${asset.packagePath} (内置)` : asset.packagePath,
      category: asset.builtin ? "Built-in" : "",
      builtin: asset.builtin,
      domain: "surface",
      hidden: false,
      path: asset.packagePath,
    });
  }

  return out;
}

/**
 * Filters shaders eligible for 3D Surface Material assignment: strictly `domain === "surface" && !hidden`.
 */
export function filterSurfaceShaders(
  shaders: ShaderEntrySchema[],
  assets: AssetRecord[] = []
): SelectableShaderOption[] {
  return filterShadersByDomains(shaders, assets, new Set<ShaderDomain>(["surface"]));
}

/**
 * Filters shaders eligible for Material 2.0 authoring: `surface` and non-hidden programmable
 * `post_process` (`eval_post`) shaders, excluding `system`/`ui`/`skybox`/`compute` and hidden ones.
 */
export function filterAssignableMaterialShaders(
  shaders: ShaderEntrySchema[],
  assets: AssetRecord[] = []
): SelectableShaderOption[] {
  return filterShadersByDomains(
    shaders,
    assets,
    new Set<ShaderDomain>(["surface", "post_process"])
  );
}

/** Groups selectable Surface / Post-Process shaders clearly by domain and category. */
export function groupSurfaceShaders(options: SelectableShaderOption[]): GroupedShaderOptions[] {
  const builtinOpts: SelectableShaderOption[] = [];
  const customSurfaceByCategory = new Map<string, SelectableShaderOption[]>();
  const postByCategory = new Map<string, SelectableShaderOption[]>();

  for (const opt of options) {
    if (opt.domain === "post_process") {
      const cat = opt.category && opt.category !== "Built-in" ? opt.category : "";
      const groupLabel = cat ? `后处理 (Post-Process) · ${cat}` : "后处理 (Post-Process)";
      const list = postByCategory.get(groupLabel) ?? [];
      list.push(opt);
      postByCategory.set(groupLabel, list);
    } else if (opt.builtin) {
      builtinOpts.push(opt);
    } else {
      const cat = opt.category && opt.category !== "Built-in" ? opt.category : "";
      const groupLabel = cat ? `工程自定义 · ${cat}` : "工程自定义";
      const list = customSurfaceByCategory.get(groupLabel) ?? [];
      list.push(opt);
      customSurfaceByCategory.set(groupLabel, list);
    }
  }

  const groups: GroupedShaderOptions[] = [];
  if (builtinOpts.length > 0) {
    builtinOpts.sort((a, b) => a.label.localeCompare(b.label));
    groups.push({ groupLabel: "内置 (Built-in)", options: builtinOpts });
  }
  const customKeys = Array.from(customSurfaceByCategory.keys()).sort((a, b) => a.localeCompare(b));
  for (const key of customKeys) {
    const opts = customSurfaceByCategory.get(key)!;
    opts.sort((a, b) => a.label.localeCompare(b.label));
    groups.push({ groupLabel: key, options: opts });
  }
  const postKeys = Array.from(postByCategory.keys()).sort((a, b) => a.localeCompare(b));
  for (const key of postKeys) {
    const opts = postByCategory.get(key)!;
    opts.sort((a, b) => a.label.localeCompare(b.label));
    groups.push({ groupLabel: key, options: opts });
  }
  return groups;
}

export const groupMaterialShaders = groupSurfaceShaders;
