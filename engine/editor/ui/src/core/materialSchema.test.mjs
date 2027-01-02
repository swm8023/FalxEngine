import test from "node:test";
import assert from "node:assert/strict";
import {
  applyKeywordOverride,
  applyRenderStateOverride,
  applyTextureBinding,
  buildInspectorGroups,
  buildSurfaceOptionKeywords,
  buildVariantCompileTuple,
  detectGhostTextures,
  detectSrgbMismatches,
  detectTextureDimMismatches,
  diagnosticItems,
  effectiveParamValue,
  evalVisibleIf,
  filterAssignableMaterialShaders,
  filterSurfaceShaders,
  groupMaterialShaders,
  groupSurfaceShaders,
  hasCompiledVariant,
  isFieldOverridden,
  readCustomDataField,
  resetFieldToParent,
  resolveMaterialShaderSchema,
  sliceMixVecChannels,
  updateMixVecChannel,
  writeCustomDataField,
} from "./materialSchema.ts";

const sampleShader = {
  uid: "00000000-0000-4000-8000-000000000100",
  path: "assets/shaders/test.shader.toml",
  name: "TestSurface",
  shading_model: "default_lit",
  lock_static_switches: false,
  default_render_state: {
    blend: "opaque",
    cull: "back",
    depth_write: true,
    depth_test: "less_equal",
    queue_offset: 0,
  },
  layout: {
    layout_hash: "abc",
    stride_bytes: 32,
    params: [
      {
        name: "base_color",
        ty: "vec4",
        offset: 0,
        size: 16,
        default_value: { type: "vec4", value: [1, 1, 1, 1] },
      },
      {
        name: "wind_params",
        ty: "vec4",
        offset: 16,
        size: 16,
        default_value: { type: "vec4", value: [1.0, 0.2, 2.0, 0.5] },
      },
    ],
    textures: [
      {
        name: "albedo_map",
        binding: 1,
        dim: "d2",
        srgb: true,
        fallback: "white",
        sampler: "linear_repeat",
      },
      {
        name: "normal_map",
        binding: 2,
        dim: "d2",
        srgb: false,
        fallback: "flat_normal",
        sampler: "linear_repeat",
      },
    ],
    samplers: [],
  },
  inferred_pass_keywords: { forward: ["USE_ALBEDO", "USE_WIND"], shadow: ["USE_WIND"] },
  default_keywords: { USE_ALBEDO: false, USE_WIND: false },
  extra_passes: [],
  ui_schema: {
    shader_uid: "00000000-0000-4000-8000-000000000100",
    display_name: "TestSurface",
    shading_model: "default_lit",
    lock_static_switches: false,
    default_render_state: {
      blend: "opaque",
      cull: "back",
      depth_write: true,
      depth_test: "less_equal",
      queue_offset: 0,
    },
    groups: [
      { name: "风场动画", order: 20 },
      { name: "基础表面", order: 10 },
      { name: "贴图", order: 15 },
    ],
    params: [
      {
        name: "base_color",
        display_name: "基础颜色",
        group: "基础表面",
        order: 10,
        tooltip: "线性反照率",
        hidden: false,
        visible_if: null,
        widget: { color: { hdr: false } },
      },
      {
        name: "wind_params",
        display_name: "风场参数",
        group: "风场动画",
        order: 10,
        tooltip: "XYZW",
        hidden: false,
        visible_if: "USE_WIND",
        widget: {
          mix_vec: {
            channels: [
              { label: "频率", min: 0, max: 10 },
              { label: "振幅", min: 0, max: 2 },
              { label: "相位", min: 0, max: 10 },
              { label: "高度权重", min: 0, max: 1 },
            ],
          },
        },
      },
    ],
    textures: [
      {
        name: "albedo_map",
        display_name: "反照率贴图",
        group: "贴图",
        order: 10,
        tooltip: "",
        channel_hints: ["R=红", "G=绿", "B=蓝", "A=透明"],
        bind_keyword: "USE_ALBEDO",
        hidden: false,
        visible_if: null,
      },
      {
        name: "normal_map",
        display_name: "法线贴图",
        group: "贴图",
        order: 20,
        tooltip: "",
        channel_hints: ["R=X", "G=Y", null, null],
        bind_keyword: null,
        hidden: false,
        visible_if: "USE_NORMAL",
      },
    ],
    keywords: [
      {
        name: "USE_WIND",
        display_name: "启用风场 WPO",
        group: "风场动画",
        order: 5,
        tooltip: "",
        locked_for_children: false,
        default_value: false,
        allowed_values: [false, true],
      },
    ],
  },
  variants: [
    {
      pass: "forward",
      role: "forward_opaque",
      variant_key_hash: "0001",
      values: { USE_ALBEDO: false, USE_WIND: false },
      capabilities: {
        shading_model: "default_lit",
        supports_deferred: true,
        has_wpo: false,
        has_alpha_clip: false,
        has_pdo: false,
        needs_prev_frame: false,
        is_transparent: false,
        can_fallback_default_shadow_depth: true,
        can_fallback_default_velocity: true,
        active_params: [0],
        active_textures: [],
      },
      default_render_state: {
        blend: "opaque",
        cull: "back",
        depth_write: true,
        depth_test: "less_equal",
        queue_offset: 0,
      },
    },
    {
      pass: "forward",
      role: "forward_opaque",
      variant_key_hash: "0002",
      values: { USE_ALBEDO: true, USE_WIND: true },
      capabilities: {
        shading_model: "default_lit",
        supports_deferred: true,
        has_wpo: true,
        has_alpha_clip: false,
        has_pdo: false,
        needs_prev_frame: true,
        is_transparent: false,
        can_fallback_default_shadow_depth: false,
        can_fallback_default_velocity: false,
        active_params: [0, 1],
        active_textures: [0],
      },
      default_render_state: {
        blend: "opaque",
        cull: "back",
        depth_write: true,
        depth_test: "less_equal",
        queue_offset: 0,
      },
    },
  ],
};

test("groups and orders controls while respecting active_params and Show Inactive", () => {
  const rs = sampleShader.default_render_state;
  const offGroups = buildInspectorGroups(sampleShader, { USE_ALBEDO: false, USE_WIND: false }, rs, false, false);
  assert.deepEqual(
    offGroups.map((g) => g.name),
    ["基础表面", "贴图", "风场动画"]
  );
  // wind_params is inactive when USE_WIND=false; only USE_WIND keyword appears in 风场动画.
  const windOff = offGroups.find((g) => g.name === "风场动画");
  assert.equal(windOff.items.length, 1);
  assert.equal(windOff.items[0].kind, "keyword");

  // With Show Inactive enabled, inactive wind_params & normal_map become visible with active=false.
  const withInactive = buildInspectorGroups(sampleShader, { USE_ALBEDO: false, USE_WIND: false }, rs, false, true);
  const windAll = withInactive.find((g) => g.name === "风场动画");
  assert.equal(windAll.items.length, 2);
  assert.equal(windAll.items[1].kind, "param");
  assert.equal(windAll.items[1].active, false);

  // With USE_WIND=true & USE_ALBEDO=true, wind_params becomes active.
  const onGroups = buildInspectorGroups(sampleShader, { USE_ALBEDO: true, USE_WIND: true }, rs, false, false);
  const windOn = onGroups.find((g) => g.name === "风场动画");
  assert.equal(windOn.items.length, 2);
  assert.equal(windOn.items[1].active, true);
});

test("MIXVEC channel slicing and immutable updates preserve other components", () => {
  const v = { type: "vec4", value: [1.0, 0.25, 2.0, 0.5] };
  assert.deepEqual(sliceMixVecChannels(v), [1.0, 0.25, 2.0, 0.5]);
  const updated = updateMixVecChannel(v, 1, 0.75);
  assert.deepEqual(updated, { type: "vec4", value: [1.0, 0.75, 2.0, 0.5] });
  assert.equal(v.value[1], 0.25, "original must not be mutated");
});

test("BIND texture linkage syncs keyword unless static switches are locked", () => {
  const base = { schema_version: 2, uid: "m1", params: {}, textures: {}, keywords: {} };
  const bound = applyTextureBinding(base, "albedo_map", "tex-1", "USE_ALBEDO", false);
  assert.equal(bound.textures.albedo_map, "tex-1");
  assert.equal(bound.keywords.USE_ALBEDO, true);

  const cleared = applyTextureBinding(bound, "albedo_map", null, "USE_ALBEDO", false);
  assert.equal(cleared.textures.albedo_map, null);
  assert.equal(cleared.keywords.USE_ALBEDO, false);

  const locked = applyTextureBinding(base, "albedo_map", "tex-1", "USE_ALBEDO", true);
  assert.equal(locked.textures.albedo_map, "tex-1");
  assert.equal(locked.keywords.USE_ALBEDO, undefined);
});

const mapsKey = "USE_EXTENSION_MAPS";
const layerSlots = ["coat_map", "coat_roughness_map", "transmission_map", "thickness_map"];
const layerShader = {
  ...sampleShader,
  layout: {
    ...sampleShader.layout,
    textures: [
      ...sampleShader.layout.textures,
      ...layerSlots.map((name, i) => ({ ...sampleShader.layout.textures[1], name, binding: i + 3 })),
    ],
  },
  default_keywords: { ...sampleShader.default_keywords, SHADING_MODEL: 1, USE_TRANSMISSION: false, [mapsKey]: false },
  ui_schema: {
    ...sampleShader.ui_schema,
    keywords: [
      ...sampleShader.ui_schema.keywords,
      { name: "SHADING_MODEL", default_value: 1, options: [{ name: "ClearCoat", value: 2 }] },
      { name: "USE_TRANSMISSION", default_value: false },
      { name: mapsKey, default_value: false, hidden: true },
    ],
    textures: [
      ...sampleShader.ui_schema.textures,
      ...layerSlots.map((name, i) => ({
        ...sampleShader.ui_schema.textures[0], name, bind_keyword: mapsKey,
        visible_if: i < 2 ? "SHADING_MODEL == ClearCoat" : "USE_TRANSMISSION",
      })),
    ],
  },
};

test("clearing any one of four layered maps keeps the shared keyword until the last map", () => {
  const context = { shader: layerShader, parent: null };
  const original = {
    schema_version: 2, uid: "layered",
    keywords: { SHADING_MODEL: 2, USE_TRANSMISSION: true, [mapsKey]: true, USE_ALBEDO: true },
    textures: { albedo_map: "base", ...Object.fromEntries(layerSlots.map(slot => [slot, "tex-" + slot])) },
  };
  for (const first of layerSlots) {
    let current = original;
    const order = [first, ...layerSlots.filter(name => name !== first)];
    for (const [i, name] of order.entries()) {
      current = applyTextureBinding(current, name, null, mapsKey, false, context);
      assert.equal(current.keywords[mapsKey], i + 1 < order.length, "after clearing " + name);
      assert.equal(current.textures[name], null);
      assert.equal(current.keywords.USE_ALBEDO, true);
    }
    assert.equal(original.textures[first], "tex-" + first);
  }
});

test("layer conditions gate saved maps across model and transmission switches without using the old variant", () => {
  const context = { shader: layerShader, parent: null };
  const base = { schema_version: 2, uid: "master", keywords: { USE_WIND: true } };
  const coat = applyTextureBinding(base, "coat_map", "coat", mapsKey, false, context);
  assert.equal(coat.keywords[mapsKey], false, "Show Inactive must not activate a disabled layer");
  const on = applyKeywordOverride(coat, "SHADING_MODEL", 2, context);
  assert.equal(on.keywords[mapsKey], true, "enum option ClearCoat enables the saved map");
  const both = applyTextureBinding(on, "thickness_map", "glass", mapsKey, false, context);
  const cleared = applyTextureBinding(both, "coat_map", null, mapsKey, false, context);
  assert.equal(cleared.keywords[mapsKey], false, "dormant glass must not hold the switch on");
  const glass = applyKeywordOverride(cleared, "USE_TRANSMISSION", true, context);
  assert.equal(glass.keywords[mapsKey], true);
  const noCoat = applyKeywordOverride(glass, "SHADING_MODEL", 1, context);
  assert.equal(noCoat.keywords[mapsKey], true);
  const off = applyKeywordOverride(noCoat, "USE_TRANSMISSION", false, context);
  assert.equal(off.keywords[mapsKey], false);
  assert.equal(off.textures.thickness_map, "glass");
  assert.equal(off.keywords.USE_WIND, true);
  const unrelated = applyKeywordOverride(base, "USE_WIND", false, context);
  assert.deepEqual(unrelated.keywords, { USE_WIND: false });
});

test("null masks an inherited image, resetting a texture or a layer returns to sparse inheritance", () => {
  const parent = {
    keywords: { SHADING_MODEL: 2, [mapsKey]: true },
    textures: { coat_map: "weight", coat_roughness_map: "roughness" },
    render_state: sampleShader.default_render_state,
  };
  const context = { shader: layerShader, parent };
  const child = { schema_version: 2, uid: "child", parent: "master", keywords: { USE_WIND: true, [mapsKey]: false } };
  const partial = applyTextureBinding(child, "coat_map", null, mapsKey, false, context);
  assert.deepEqual(partial.textures, { coat_map: null });
  assert.equal(({ ...parent.keywords, ...partial.keywords })[mapsKey], true);
  const empty = applyTextureBinding(partial, "coat_roughness_map", "", mapsKey, false, context);
  assert.equal(empty.keywords[mapsKey], false);
  assert.equal(empty.textures.coat_roughness_map, null);
  const restored = resetFieldToParent(JSON.parse(JSON.stringify(empty)), "texture", "coat_map", context);
  assert.deepEqual(restored.textures, { coat_roughness_map: null });
  assert.deepEqual(restored.keywords, { USE_WIND: true });
  const hidden = applyKeywordOverride(restored, "SHADING_MODEL", 1, context);
  assert.equal(hidden.keywords[mapsKey], false);
  const original = resetFieldToParent(hidden, "keyword", "SHADING_MODEL", context);
  assert.deepEqual(original, restored);
  assert.equal(parent.textures.coat_map, "weight");
});

test("custom binding groups honor conditions, hidden inputs, layout membership and independent switches", () => {
  const shader = structuredClone(sampleShader);
  const key = "USE_PATTERN";
  const slots = [
    { name: "pattern", bind_keyword: key },
    { name: "mask", bind_keyword: key, hidden: true, visible_if: "USE_PATTERN && USE_ALPHA_MASK" },
    { name: "undeclared", bind_keyword: key },
  ];
  shader.layout.textures.push(...slots.slice(0, 2));
  shader.ui_schema.textures.push(...slots);
  const context = { shader, parent: null };
  const base = {
    schema_version: 2, uid: "custom",
    textures: { pattern: "p", mask: "m", undeclared: "stale", albedo_map: "a" },
    keywords: { USE_ALBEDO: false, USE_PATTERN: true },
  };
  const off = applyTextureBinding(base, "pattern", null, key, false, context);
  assert.deepEqual(off.keywords, { USE_ALBEDO: false, USE_PATTERN: false });
  const on = applyRenderStateOverride(off, "blend", "mask", context);
  assert.equal(on.keywords.USE_PATTERN, true, "UI-hidden but enabled slot is still sampled");
  assert.equal(on.keywords.USE_ALBEDO, false, "manual single-slot switch is independent");
  const baseMap = applyTextureBinding(on, "albedo_map", "other", "USE_ALBEDO", false, context);
  assert.equal(baseMap.keywords.USE_ALBEDO, true);
  assert.equal(baseMap.keywords.USE_PATTERN, true);
  const reset = resetFieldToParent(baseMap, "render_state", "blend", context);
  assert.equal(reset.keywords.USE_PATTERN, false);
});

test("group defaults and single-slot parent switches survive unrelated edits and resets", () => {
  const shader = structuredClone(layerShader);
  shader.default_keywords.USE_TRANSMISSION = true;
  const parent = {
    keywords: { USE_ALBEDO: false }, textures: { albedo_map: "manual" },
    render_state: shader.default_render_state,
  };
  const context = { shader, parent };
  const child = { schema_version: 2, uid: "child", parent: "master" };
  const controls = buildInspectorGroups(shader, parent.keywords, parent.render_state, false);
  assert.ok(controls.flatMap(g => g.items).some(item => item.schema.name === "transmission_map"));
  const glass = applyTextureBinding(child, "transmission_map", "gradient", mapsKey, false, context);
  assert.deepEqual(glass.keywords, { [mapsKey]: true });
  const local = applyTextureBinding(glass, "albedo_map", "replacement", "USE_ALBEDO", false, context);
  assert.deepEqual(local.keywords, { [mapsKey]: true, USE_ALBEDO: true });
  const reset = resetFieldToParent(local, "texture", "albedo_map", context);
  assert.deepEqual(reset, glass, "reset must not force a manually disabled parent switch on");
  const cleared = resetFieldToParent(reset, "texture", "transmission_map", context);
  assert.deepEqual(cleared.keywords, {});
  assert.deepEqual(cleared.textures, {});
});

test("global, ancestor and per-keyword locks allow texture edits but never write the binding switch", () => {
  const base = { schema_version: 2, uid: "child", parent: "master", keywords: { SHADING_MODEL: 2 } };
  const parent = { render_state: sampleShader.default_render_state, keywords: {}, textures: {} };
  const lockedKeyword = structuredClone(layerShader);
  lockedKeyword.ui_schema.keywords.find(k => k.name === mapsKey).locked_for_children = true;
  for (const [shader, inherited, locked] of [
    [layerShader, parent, true],
    [layerShader, { ...parent, lock_static_switches: true }, false],
    [{ ...layerShader, lock_static_switches: true }, parent, false],
    [lockedKeyword, parent, false],
  ]) {
    const bound = applyTextureBinding(base, "coat_map", "image", mapsKey, locked, { shader, parent: inherited });
    assert.deepEqual(bound.textures, { coat_map: "image" });
    assert.deepEqual(bound.keywords, base.keywords);
  }
});

test("child override diff and Reset-to-Parent remove only the target sparse key", () => {
  const child = {
    schema_version: 2,
    uid: "child",
    parent: "master",
    params: { base_color: { type: "vec4", value: [0.5, 0.5, 0.5, 1] } },
    textures: { albedo_map: "tex-2" },
    render_state: { cull: "none" },
    keywords: {},
  };
  const insp = {
    uid: "child",
    package_path: "/assets/materials/child",
    source_file: "assets/materials/child.material.toml",
    authoring: child,
    resolved: {
      shader_uid: sampleShader.uid,
      parent_uid: "master",
      lock_static_switches: false,
      render_state: { ...sampleShader.default_render_state, cull: "none" },
      keywords: {},
      params: child.params,
      textures: child.textures,
      samplers: {},
    },
    parent_resolved: null,
    inheritance_chain: [],
    effective_lock_static_switches: false,
    overridden_params: ["base_color"],
    overridden_textures: ["albedo_map"],
    overridden_samplers: [],
    overridden_keywords: [],
    overridden_render_state: { cull: "none" },
    texture_diagnostics: {},
  };
  assert.equal(isFieldOverridden(insp, "param", "base_color"), true);
  assert.equal(isFieldOverridden(insp, "param", "wind_params"), false);
  assert.equal(isFieldOverridden(insp, "render_state", "cull"), true);

  const resetParam = resetFieldToParent(child, "param", "base_color");
  assert.equal("base_color" in resetParam.params, false);
  assert.equal(resetParam.textures.albedo_map, "tex-2");

  const resetCull = resetFieldToParent(resetParam, "render_state", "cull");
  assert.equal("cull" in resetCull.render_state, false);
});

test("detects ghost texture overrides and sRGB meta mismatches", () => {
  const authoring = {
    schema_version: 2,
    uid: "m2",
    textures: {
      albedo_map: "tex-albedo",
      stale_detail_map: "tex-ghost",
    },
    keywords: { USE_ALBEDO: true, USE_WIND: true },
  };
  const ghosts = detectGhostTextures(
    authoring,
    sampleShader,
    { USE_ALBEDO: true, USE_WIND: true },
    sampleShader.default_render_state
  );
  assert.deepEqual(ghosts, [{ slot: "stale_detail_map", textureUid: "tex-ghost" }]);

  const mismatches = detectSrgbMismatches(sampleShader, {
    albedo_map: {
      uid: "tex-albedo",
      package_path: "/assets/textures/albedo",
      source_file: "assets/textures/albedo.png",
      texture_type: "masks",
      is_srgb_meta: false,
      effective_format: "bc3_rgba_unorm",
    },
    normal_map: {
      uid: "tex-norm",
      package_path: "/assets/textures/normal",
      source_file: "assets/textures/normal.png",
      texture_type: "normal",
      is_srgb_meta: false,
      effective_format: "bc5_rg_unorm",
    },
  });
  assert.equal(mismatches.length, 1);
  assert.equal(mismatches[0].slot, "albedo_map");
  assert.equal(mismatches[0].expectedSrgb, true);
  assert.equal(mismatches[0].actualSrgb, false);
});

test("effectiveParamValue decodes Rust ReflectedParam default_bytes when no override exists", () => {
  const f32Bytes = Array.from(new Uint8Array(new Float32Array([0.48]).buffer));
  const val = effectiveParamValue({}, {
    name: "roughness",
    ty: "f32",
    offset: 0,
    size: 4,
    default_bytes: f32Bytes,
  });
  assert.equal(val.type, "f32");
  assert.ok(Math.abs(val.value - 0.48) < 1e-6);

  const vec4Bytes = Array.from(new Uint8Array(new Float32Array([0.1, 0.2, 0.3, 1.0]).buffer));
  const v4 = effectiveParamValue({}, {
    name: "base_color",
    ty: "vec4",
    offset: 0,
    size: 16,
    default_bytes: vec4Bytes,
  });
  assert.equal(v4.type, "vec4");
  assert.ok(Math.abs(v4.value[1] - 0.2) < 1e-6);
});

test("filterSurfaceShaders excludes non-surface & hidden shaders and groups built-in vs custom categories", () => {
  const mkEntry = (uid, name, path, domain, hidden = false, category = "") => ({
    ...sampleShader,
    uid,
    name,
    path,
    domain,
    hidden,
    category,
  });
  const schemas = [
    mkEntry("uid-lit", "StandardLit", "engine/surface/lit.shader.toml", "surface", false, "Built-in"),
    mkEntry("uid-unlit", "Unlit", "engine/surface/unlit.shader.toml", "surface", false, "Built-in"),
    mkEntry("uid-shadow", "Shadow", "engine/system/shadow.shader.toml", "system", true, ""),
    mkEntry("uid-skybox", "Skybox", "engine/system/skybox.shader.toml", "skybox", true, ""),
    mkEntry("uid-tonemap", "ToneMap", "engine/system/tone_map.shader.toml", "post_process", true, ""),
    mkEntry("uid-ui", "Ui2d", "engine/system/ui_2d.shader.toml", "ui", true, ""),
    mkEntry("uid-compute", "LightTiles", "engine/system/light_tiles.shader.toml", "compute", true, ""),
    mkEntry("uid-hidden-surf", "InternalHelper", "assets/shaders/helper.shader.toml", "surface", true, "Tools"),
    mkEntry("uid-foliage", "WindFoliage", "assets/shaders/wind_foliage.shader.toml", "surface", false, "Foliage"),
    mkEntry("uid-toon", "ToonOutline", "assets/shaders/toon_outline.shader.toml", "surface", false, ""),
  ];
  const assets = [
    { uid: "uid-lit", packagePath: "/engine/shaders/lit", kind: "ShaderLibrary", sourceFile: "", hasMeta: false, subName: null, builtin: true, contentHash: "1" },
    { uid: "uid-shadow", packagePath: "/engine/shaders/shadow", kind: "ShaderLibrary", sourceFile: "", hasMeta: false, subName: null, builtin: true, contentHash: "2" },
    { uid: "uid-uncompiled-ui", packagePath: "/engine/shaders/ui", kind: "ShaderLibrary", sourceFile: "", hasMeta: false, subName: null, builtin: true, contentHash: "3" },
    { uid: "uid-foliage", packagePath: "/assets/shaders/wind_foliage", kind: "ShaderLibrary", sourceFile: "assets/shaders/wind_foliage.shader.toml", hasMeta: false, subName: null, builtin: false, contentHash: "4" },
  ];

  const selectable = filterSurfaceShaders(schemas, assets);
  const uids = selectable.map((s) => s.uid);
  assert.deepEqual(uids.sort(), ["uid-foliage", "uid-lit", "uid-toon", "uid-unlit"]);
  assert.ok(!uids.includes("uid-shadow"));
  assert.ok(!uids.includes("uid-skybox"));
  assert.ok(!uids.includes("uid-tonemap"));
  assert.ok(!uids.includes("uid-ui"));
  assert.ok(!uids.includes("uid-compute"));
  assert.ok(!uids.includes("uid-hidden-surf"));
  assert.ok(!uids.includes("uid-uncompiled-ui"));

  const groups = groupSurfaceShaders(selectable);
  assert.deepEqual(
    groups.map((g) => g.groupLabel),
    ["内置 (Built-in)", "工程自定义", "工程自定义 · Foliage"]
  );
  assert.deepEqual(
    groups[0].options.map((o) => o.uid),
    ["uid-lit", "uid-unlit"]
  );
  assert.deepEqual(
    groups[1].options.map((o) => o.uid),
    ["uid-toon"]
  );
  assert.deepEqual(
    groups[2].options.map((o) => o.uid),
    ["uid-foliage"]
  );
});

test("evalVisibleIf resolves enum keyword option names and render_state fields", () => {
  const keywordsMeta = [
    {
      name: "SHADING_MODEL",
      display_name: "着色模型",
      group: "表面选项",
      order: 0,
      tooltip: "",
      locked_for_children: false,
      default_value: 1,
      allowed_values: [1, 2, 3],
      options: [
        { value: 1, name: "DefaultLit", label: "标准 PBR" },
        { value: 2, name: "ClearCoat", label: "清漆" },
        { value: 3, name: "Cloth", label: "布料" },
      ],
      hidden: false,
      visible_if: null,
      surface_option: true,
    },
    {
      name: "AO_SOURCE",
      display_name: "AO 来源",
      group: "贴图",
      order: 15,
      tooltip: "",
      locked_for_children: false,
      default_value: 0,
      allowed_values: [0, 1, 2],
      options: [
        { value: 0, name: "None", label: "无 AO" },
        { value: 1, name: "PackedORM", label: "打包 ORM" },
        { value: 2, name: "SeparateMap", label: "独立 AO 贴图" },
      ],
      hidden: false,
      visible_if: null,
      surface_option: false,
    },
  ];
  const rsMask = { ...sampleShader.default_render_state, blend: "mask", cull: "none" };
  assert.equal(evalVisibleIf("SHADING_MODEL == ClearCoat", { SHADING_MODEL: 2 }, rsMask, keywordsMeta), true);
  assert.equal(evalVisibleIf("SHADING_MODEL == ClearCoat", { SHADING_MODEL: 1 }, rsMask, keywordsMeta), false);
  assert.equal(evalVisibleIf("AO_SOURCE == SeparateMap", { AO_SOURCE: 2 }, rsMask, keywordsMeta), true);
  assert.equal(evalVisibleIf("AO_SOURCE != None", { AO_SOURCE: 1 }, rsMask, keywordsMeta), true);
  assert.equal(evalVisibleIf("AO_SOURCE != None", { AO_SOURCE: 0 }, rsMask, keywordsMeta), false);
  assert.equal(evalVisibleIf("blend == mask", {}, rsMask, keywordsMeta), true);
  assert.equal(evalVisibleIf("blend == mask", {}, sampleShader.default_render_state, keywordsMeta), false);
  assert.equal(evalVisibleIf("cull == none", {}, rsMask, keywordsMeta), true);
  assert.equal(evalVisibleIf("DOUBLE_SIDED", {}, rsMask, keywordsMeta), true);
});

test("surface_option keywords partition out of dynamic groups and hidden/visible_if keywords are filtered", () => {
  const enumShader = {
    ...sampleShader,
    layout: {
      ...sampleShader.layout,
      params: [
        sampleShader.layout.params[0],
        { name: "coat_weight", ty: "f32", offset: 16, size: 4, default_value: { type: "f32", value: 0.0 } },
      ],
      textures: [
        sampleShader.layout.textures[0],
        { name: "occlusion_map", binding: 2, dim: "d2", srgb: false, fallback: "white", sampler: "linear_repeat" },
      ],
    },
    variants: [],
    ui_schema: {
      ...sampleShader.ui_schema,
      groups: [
        { name: "基础表面", order: 10 },
        { name: "贴图", order: 20 },
        { name: "清漆", order: 30 },
      ],
      params: [
        sampleShader.ui_schema.params[0],
        {
          name: "coat_weight",
          display_name: "清漆强度",
          group: "清漆",
          order: 10,
          tooltip: "",
          hidden: false,
          visible_if: "SHADING_MODEL == ClearCoat",
          widget: { slider: { min: 0, max: 1 } },
        },
      ],
      textures: [
        sampleShader.ui_schema.textures[0],
        {
          name: "occlusion_map",
          display_name: "AO 贴图",
          group: "贴图",
          order: 20,
          tooltip: "",
          channel_hints: ["R=AO", null, null, null],
          bind_keyword: null,
          hidden: false,
          visible_if: "AO_SOURCE == SeparateMap",
        },
      ],
      keywords: [
        {
          name: "SHADING_MODEL",
          display_name: "着色模型",
          group: "表面选项",
          order: 0,
          tooltip: "",
          locked_for_children: false,
          default_value: 1,
          allowed_values: [1, 2],
          options: [
            { value: 1, name: "DefaultLit", label: "标准 PBR" },
            { value: 2, name: "ClearCoat", label: "清漆" },
          ],
          hidden: false,
          visible_if: null,
          surface_option: true,
        },
        {
          name: "USE_TRANSMISSION",
          display_name: "折射透射",
          group: "表面选项",
          order: 10,
          tooltip: "",
          locked_for_children: false,
          default_value: false,
          allowed_values: [false, true],
          options: [],
          hidden: false,
          visible_if: null,
          surface_option: true,
        },
        {
          name: "AO_SOURCE",
          display_name: "AO 来源",
          group: "贴图",
          order: 15,
          tooltip: "",
          locked_for_children: false,
          default_value: 0,
          allowed_values: [0, 1, 2],
          options: [
            { value: 0, name: "None", label: "无 AO" },
            { value: 1, name: "PackedORM", label: "打包 ORM" },
            { value: 2, name: "SeparateMap", label: "独立 AO 贴图" },
          ],
          hidden: false,
          visible_if: null,
          surface_option: false,
        },
        {
          name: "DOUBLE_SIDED",
          display_name: "双面法线翻转",
          group: "功能开关",
          order: 90,
          tooltip: "",
          locked_for_children: false,
          default_value: false,
          allowed_values: [false, true],
          options: [],
          hidden: true,
          visible_if: null,
          surface_option: false,
        },
        {
          name: "CONDITIONAL_KW",
          display_name: "仅清漆开关",
          group: "清漆",
          order: 5,
          tooltip: "",
          locked_for_children: false,
          default_value: false,
          allowed_values: [false, true],
          options: [],
          hidden: false,
          visible_if: "SHADING_MODEL == ClearCoat",
          surface_option: false,
        },
      ],
    },
  };

  const rs = enumShader.default_render_state;
  const surfaceOpts = buildSurfaceOptionKeywords(enumShader, { SHADING_MODEL: 1, AO_SOURCE: 0 }, rs, false, false);
  assert.deepEqual(
    surfaceOpts.map((k) => k.schema.name),
    ["SHADING_MODEL", "USE_TRANSMISSION"]
  );

  const defaultGroups = buildInspectorGroups(enumShader, { SHADING_MODEL: 1, AO_SOURCE: 0 }, rs, false, false);
  // No "表面选项", no "功能开关", no "清漆" when SHADING_MODEL == DefaultLit
  assert.deepEqual(
    defaultGroups.map((g) => g.name),
    ["基础表面", "贴图"]
  );
  const texGroup = defaultGroups.find((g) => g.name === "贴图");
  assert.deepEqual(
    texGroup.items.map((i) => i.schema.name),
    ["albedo_map", "AO_SOURCE"]
  );

  // Switching to ClearCoat + SeparateMap reveals 清漆 group (with CONDITIONAL_KW + coat_weight) and occlusion_map
  const coatGroups = buildInspectorGroups(enumShader, { SHADING_MODEL: 2, AO_SOURCE: 2 }, rs, false, false);
  assert.deepEqual(
    coatGroups.map((g) => g.name),
    ["基础表面", "贴图", "清漆"]
  );
  assert.deepEqual(
    coatGroups.find((g) => g.name === "贴图").items.map((i) => i.schema.name),
    ["albedo_map", "AO_SOURCE", "occlusion_map"]
  );
  assert.deepEqual(
    coatGroups.find((g) => g.name === "清漆").items.map((i) => i.schema.name),
    ["CONDITIONAL_KW", "coat_weight"]
  );

  // With showInactive = true, hidden DOUBLE_SIDED becomes visible
  const allGroups = buildInspectorGroups(enumShader, { SHADING_MODEL: 1, AO_SOURCE: 0 }, rs, false, true);
  assert.ok(allGroups.some((g) => g.items.some((i) => i.kind === "keyword" && i.schema.name === "DOUBLE_SIDED")));
});

test("applyRenderStateOverride syncs blend==mask to USE_ALPHA_MASK and cull==none to DOUBLE_SIDED", () => {
  const base = { schema_version: 2, uid: "m1", render_state: {}, keywords: {} };
  const mask = applyRenderStateOverride(base, "blend", "mask");
  assert.equal(mask.render_state.blend, "mask");
  assert.equal(mask.keywords.USE_ALPHA_MASK, true);

  const dbl = applyRenderStateOverride(mask, "cull", "none");
  assert.equal(dbl.render_state.cull, "none");
  assert.equal(dbl.keywords.DOUBLE_SIDED, true);

  const back = applyRenderStateOverride(dbl, "cull", "back");
  assert.equal(back.render_state.cull, "back");
  assert.equal(back.keywords.DOUBLE_SIDED, false);
});

test("hasCompiledVariant and buildVariantCompileTuple detect unsaved static keyword toggles", () => {
  const rsOpaque = { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 };
  const rsMask = { ...rsOpaque, blend: "mask" };
  const shaderWithVariants = {
    ...sampleShader,
    inferred_pass_keywords: { forward: ["USE_ALBEDO", "USE_WIND", "USE_ALPHA_MASK"] },
    default_keywords: { USE_ALBEDO: false, USE_WIND: false, USE_ALPHA_MASK: false },
    variants: [
      {
        pass: "forward",
        role: "forward_opaque",
        variant_key_hash: "0001",
        values: { USE_ALBEDO: false, USE_WIND: false, USE_ALPHA_MASK: false },
        capabilities: sampleShader.variants[0].capabilities,
        default_render_state: rsOpaque,
      },
    ],
  };

  assert.equal(hasCompiledVariant(shaderWithVariants, {}, rsOpaque), true);
  assert.equal(hasCompiledVariant(shaderWithVariants, { USE_WIND: true }, rsOpaque), false);
  assert.equal(hasCompiledVariant(shaderWithVariants, {}, rsMask), false);

  const tuple = buildVariantCompileTuple(shaderWithVariants, { USE_WIND: true }, rsMask);
  assert.equal(tuple.USE_WIND, true);
  assert.equal(tuple.USE_ALPHA_MASK, true);
  assert.equal(tuple.USE_ALBEDO, false);
});

test("detectTextureDimMismatches flags 2D texture bound to texture_2d_array slot", () => {
  const arrayShader = {
    ...sampleShader,
    layout: {
      ...sampleShader.layout,
      textures: [
        { name: "albedo_array", binding: 1, dim: "d2_array", srgb: true, fallback: "white" },
        { name: "normal_map", binding: 2, dim: "d2", srgb: false, fallback: "flat_normal" },
      ],
    },
  };
  const issues = detectTextureDimMismatches(arrayShader, {
    albedo_array: {
      uid: "tex-2d",
      package_path: "/assets/textures/flat",
      source_file: "assets/textures/flat.png",
      texture_type: "color",
      is_srgb_meta: true,
      effective_format: "Bc3RgbaUnormSrgb",
      dimension: "d2",
      layers: 1,
    },
    normal_map: {
      uid: "tex-nrm",
      package_path: "/assets/textures/nrm",
      source_file: "assets/textures/nrm.png",
      texture_type: "normal",
      is_srgb_meta: false,
      effective_format: "Bc5RgUnorm",
      dimension: "d2",
      layers: 1,
    },
  });
  assert.equal(issues.length, 1);
  assert.equal(issues[0].slot, "albedo_array");
  assert.equal(issues[0].expectedDim, "d2_array");
  assert.equal(issues[0].actualDim, "d2");

  const ok = detectTextureDimMismatches(arrayShader, {
    albedo_array: {
      uid: "tex-arr",
      package_path: "/assets/textures/terrain_array",
      source_file: "assets/textures/terrain_array.png",
      texture_type: "color",
      is_srgb_meta: true,
      effective_format: "Bc3RgbaUnormSrgb",
      dimension: "d2_array",
      layers: 4,
    },
  });
  assert.equal(ok.length, 0);
});

test("filterAssignableMaterialShaders includes non-hidden eval_post shaders and groups them under Post-Process", () => {
  const shaders = [
    { ...sampleShader, uid: "s-lit", name: "StandardLit", path: "engine/surface/lit.shader.toml", domain: "surface", hidden: false },
    { ...sampleShader, uid: "s-sys", name: "Shadow", path: "engine/system/shadow.shader.toml", domain: "system", hidden: true },
    { ...sampleShader, uid: "s-ao", name: "PostAo", path: "engine/system/post-ao.shader.toml", domain: "post_process", hidden: true },
    {
      ...sampleShader,
      uid: "s-vig",
      name: "VignettePost",
      path: "assets/shaders/vignette.shader.toml",
      domain: "post_process",
      hidden: false,
      post_stage: "after_tonemap",
      post_order: 200,
      variants: [
        {
          pass: "custom_post",
          role: "custom_post",
          variant_key_hash: "0",
          values: {},
          capabilities: sampleShader.variants[0].capabilities,
          default_render_state: sampleShader.default_render_state,
        },
      ],
    },
  ];
  const assignable = filterAssignableMaterialShaders(shaders, []);
  assert.deepEqual(assignable.map((s) => s.uid), ["s-lit", "s-vig"]);
  assert.equal(assignable[1].postStage, "after_tonemap");
  assert.equal(assignable[1].postOrder, 200);

  const surfaceOnly = filterSurfaceShaders(shaders, []);
  assert.deepEqual(surfaceOnly.map((s) => s.uid), ["s-lit"]);

  const grouped = groupMaterialShaders(assignable);
  assert.equal(grouped.length, 2);
  assert.equal(grouped[0].groupLabel, "内置 (Built-in)");
  assert.equal(grouped[1].groupLabel, "后处理 (Post-Process)");
  assert.equal(hasCompiledVariant(shaders[3], {}, shaders[3].default_render_state), true);
});

test("resolveMaterialShaderSchema never falls back to StandardLit while custom schema is loading", () => {
  const lit = { ...sampleShader, uid: "s-lit", name: "StandardLit" };
  const custom = { ...sampleShader, uid: "s-custom", name: "WaterCustom" };
  assert.equal(resolveMaterialShaderSchema([lit], "s-custom"), null);
  assert.equal(resolveMaterialShaderSchema([lit, custom], "s-custom")?.name, "WaterCustom");
  assert.equal(resolveMaterialShaderSchema([lit], null), null);
});

test("custom_data lane helpers pack and unpack slots without clobbering sibling lanes", () => {
  const tintField = { slot: 0, components: "rgb" };
  const flashField = { slot: 1, components: "x" };
  const phaseField = { slot: 1, components: "y" };
  let s0 = [0, 0, 0, 1];
  let s1 = [0, 0, 0.5, 0.25];

  ({ slot0: s0, slot1: s1 } = writeCustomDataField(s0, s1, tintField, [0.2, 0.6, 0.8]));
  ({ slot0: s0, slot1: s1 } = writeCustomDataField(s0, s1, flashField, [0.9]));
  ({ slot0: s0, slot1: s1 } = writeCustomDataField(s0, s1, phaseField, [3.14]));

  assert.deepEqual(s0, [0.2, 0.6, 0.8, 1]);
  assert.deepEqual(s1, [0.9, 3.14, 0.5, 0.25]);
  assert.deepEqual(readCustomDataField(s0, s1, tintField), [0.2, 0.6, 0.8]);
  assert.deepEqual(readCustomDataField(s0, s1, flashField), [0.9]);
  assert.deepEqual(readCustomDataField(s0, s1, phaseField), [3.14]);
});

test("sampler override diff and multi-error diagnosticItems normalize cleanly", () => {
  const insp = {
    overridden_params: [],
    overridden_textures: [],
    overridden_samplers: ["detail_sampler"],
    overridden_keywords: [],
    overridden_render_state: {},
  };
  assert.equal(isFieldOverridden(insp, "sampler", "detail_sampler"), true);
  assert.equal(isFieldOverridden(insp, "sampler", "other"), false);

  const single = diagnosticItems({
    file: "assets/shaders/a.wesl",
    line: 12,
    column: 4,
    message: "bad token",
    snippet: "12 | foo\n   |    ^",
  });
  assert.equal(single.length, 1);
  assert.equal(single[0].snippet, "12 | foo\n   |    ^");

  const multi = diagnosticItems({
    file: "assets/shaders/a.wesl",
    line: 3,
    column: 1,
    message: "err 1",
    errors: [
      { file: "assets/shaders/a.wesl", line: 3, column: 1, message: "err 1" },
      { file: "assets/shaders/a.wesl", line: 9, column: 5, message: "err 2" },
    ],
  });
  assert.equal(multi.length, 2);
  assert.equal(multi[1].line, 9);
});
