import test from "node:test";
import assert from "node:assert/strict";
import {
  applyTextureBinding,
  buildInspectorGroups,
  detectGhostTextures,
  detectSrgbMismatches,
  effectiveParamValue,
  filterSurfaceShaders,
  groupSurfaceShaders,
  isFieldOverridden,
  resetFieldToParent,
  sliceMixVecChannels,
  updateMixVecChannel,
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
