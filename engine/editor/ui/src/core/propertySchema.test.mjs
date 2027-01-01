import test from "node:test";
import assert from "node:assert/strict";
import {
  behaviorToPropertyFields,
  componentToPropertyFields,
  evalPropertyVisibleIf,
  filterPropertySections,
  groupPropertyFields,
  materialSchemaToPropertyFields,
  materialSurfaceOptionFields,
  defaultValueForOptionalField,
  resolveWidgetKey,
} from "./propertySchema.ts";
import {
  createCustomizationRegistry,
  createPropertyWidgetRegistry,
} from "./propertyRegistry.ts";

test("component, behavior, and material sources normalize to unified PropertyFieldSpec and share one widget registry", () => {
  const compType = {
    key: "game.wind_zone",
    version: 1,
    addable: true,
    meta: { label: "风场", category: "环境", icon: "globe", description: "全局风场组件", order: 25 },
    fields: [
      ["strength", "f32"],
      ["layers", "u32"],
      ["curve_preset", "f32"],
    ],
    hints: [
      {
        field: "strength",
        label: "风力",
        group: "风场参数",
        group_order: 10,
        order: 10,
        tooltip: "控制风场推力强度",
        widget: "slider",
        min: 0,
        max: 20,
        step: 0.5,
        unit: "m/s",
        color: false,
        choices: [],
      },
      {
        field: "layers",
        label: "影响层",
        group: "风场参数",
        order: 20,
        widget: "bitflags",
        flags: ["草地", "树叶", "布料"],
        color: false,
        choices: [],
      },
      {
        field: "curve_preset",
        label: "曲线",
        group: "风场参数",
        order: 30,
        widget: "custom:wind_curve",
        color: false,
        choices: [],
      },
    ],
  };

  const compFields = componentToPropertyFields(compType, { strength: 5, layers: 3, curve_preset: 1 });
  assert.equal(compFields.length, 3);
  assert.equal(compFields[0].source, "component");
  assert.equal(compFields[0].widget, "slider");
  assert.equal(compFields[0].unit, "m/s");
  assert.equal(compFields[1].widget, "bitflags");
  assert.deepEqual(compFields[1].flags, ["草地", "树叶", "布料"]);
  assert.equal(compFields[2].widget, "custom:wind_curve");

  const behaviorFields = behaviorToPropertyFields(
    "bhv-1",
    [
      {
        name: "speed",
        kind: "float",
        default: 1.65,
        ui: { label: "移速", group: "移动", widget: "slider", min: 0.1, max: 10, unit: "m/s", tooltip: "移动速度" },
      },
      {
        name: "custom_curve",
        kind: "float",
        default: 0.5,
        ui: { label: "曲线", group: "移动", widget: "custom:wind_curve" },
      },
      {
        name: "target_mat",
        kind: "asset:Material",
        ui: { label: "材质", group: "引用" },
      },
    ],
    { speed: 3.0 }
  );
  assert.equal(behaviorFields.length, 3);
  assert.equal(behaviorFields[0].source, "behavior");
  assert.equal(behaviorFields[0].overrideState?.overridden, true);
  assert.equal(behaviorFields[1].overrideState?.overridden, false);
  assert.equal(behaviorFields[1].widget, "custom:wind_curve");
  assert.equal(behaviorFields[2].valueKind, "asset:Material");
  assert.equal(behaviorFields[2].assetKind, "Material");
  assert.equal(behaviorFields[2].widget, "asset_ref");

  const shader = {
    uid: "shd-1",
    path: "assets/shaders/test.shader.toml",
    name: "Test",
    shading_model: "default_lit",
    lock_static_switches: false,
    default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
    layout: {
      layout_hash: "h",
      stride_bytes: 16,
      params: [
        { name: "roughness", ty: "f32", offset: 0, size: 4, default_value: { type: "f32", value: 0.5 } },
        { name: "wind_curve", ty: "f32", offset: 4, size: 4, default_value: { type: "f32", value: 1.0 } },
      ],
      textures: [
        { name: "albedo_map", binding: 1, dim: "d2", srgb: true, fallback: "white" },
      ],
      samplers: [],
    },
    inferred_pass_keywords: {},
    default_keywords: { USE_ALBEDO: false },
    extra_passes: [],
    variants: [],
    ui_schema: {
      shader_uid: "shd-1",
      display_name: "Test",
      shading_model: "default_lit",
      lock_static_switches: false,
      default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
      groups: [{ name: "表面", order: 10 }],
      params: [
        { name: "roughness", display_name: "粗糙度", group: "表面", order: 10, tooltip: "微表面粗糙度", hidden: false, widget: { slider: { min: 0.04, max: 1 } } },
        { name: "wind_curve", display_name: "曲线", group: "表面", order: 20, tooltip: "", hidden: false, widget: "default", ui_meta: { widget: "custom:wind_curve" } },
      ],
      textures: [
        { name: "albedo_map", display_name: "基础色贴图", group: "表面", order: 30, tooltip: "反照率贴图", channel_hints: ["R", "G", "B", "A"], bind_keyword: "USE_ALBEDO", hidden: false },
      ],
      keywords: [
        { name: "USE_ALBEDO", display_name: "启用基础色贴图", group: "开关", order: 10, tooltip: "", locked_for_children: false, default_value: false, allowed_values: [false, true] },
      ],
    },
  };
  const inspection = {
    uid: "mat-1",
    package_path: "/assets/mat",
    source_file: "assets/mat.material.toml",
    authoring: { schema_version: 2, uid: "mat-1", parent: "mat-parent", params: { roughness: { type: "f32", value: 0.25 } } },
    resolved: {
      shader_uid: "shd-1",
      parent_uid: "mat-parent",
      lock_static_switches: false,
      render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
      keywords: { USE_ALBEDO: false },
      params: { roughness: { type: "f32", value: 0.25 }, wind_curve: { type: "f32", value: 1.0 } },
      textures: { albedo_map: null },
      samplers: {},
    },
    parent_resolved: null,
    inheritance_chain: [],
    effective_lock_static_switches: false,
    overridden_params: ["roughness"],
    overridden_textures: [],
    overridden_samplers: [],
    overridden_keywords: [],
    overridden_render_state: {},
    texture_diagnostics: {},
  };

  const matFields = materialSchemaToPropertyFields(shader, inspection, false);
  assert.equal(matFields.length, 4);
  assert.equal(matFields[0].source, "material");
  assert.equal(matFields[0].widget, "slider");
  assert.equal(matFields[0].overrideState?.overridden, true);
  assert.equal(matFields[1].widget, "custom:wind_curve");
  assert.equal(matFields[2].assetKind, "Texture");
  assert.equal(matFields[2].widget, "asset_ref");
  assert.equal(matFields[3].valueKind, "bool");

  // Single widget registration serves Component, Behavior, AND Material identically!
  const widgets = createPropertyWidgetRegistry();
  const customRenderer = () => "rendered-wind-curve";
  widgets.registerWidget("custom:wind_curve", customRenderer);
  assert.equal(widgets.resolveWidget(compFields[2]), customRenderer);
  assert.equal(widgets.resolveWidget(behaviorFields[1]), customRenderer);
  assert.equal(widgets.resolveWidget(matFields[1]), customRenderer);
  assert.equal(resolveWidgetKey(compFields[0]), "slider");

  // Customization registry keys by (source, targetKey)
  const customs = createCustomizationRegistry();
  const lightCustom = { fieldDrawers: { kind: () => "custom-kind" } };
  customs.registerCustomization("component", "falx.light", lightCustom);
  assert.equal(customs.getCustomization("component", "falx.light"), lightCustom);
  assert.equal(customs.getCustomization("behavior", "falx.light"), undefined);
});

test("evalPropertyVisibleIf handles comparisons, negation, and boolean combinations", () => {
  const ctx = { kind: "spot", cast_shadow: true, rate: 2.5, count: 0 };
  assert.equal(evalPropertyVisibleIf("kind == spot", ctx), true);
  assert.equal(evalPropertyVisibleIf("kind != directional", ctx), true);
  assert.equal(evalPropertyVisibleIf("kind == rect", ctx), false);
  assert.equal(evalPropertyVisibleIf("cast_shadow && kind != rect", ctx), true);
  assert.equal(evalPropertyVisibleIf("!cast_shadow || kind == spot", ctx), true);
  assert.equal(evalPropertyVisibleIf("rate > 0", ctx), true);
  assert.equal(evalPropertyVisibleIf("count > 0", ctx), false);
});

test("groupPropertyFields and filterPropertySections group, sort, and filter by search query", () => {
  const fields = [
    { id: "a", name: "intensity", path: ["intensity"], source: "component", valueKind: "float", label: "光照强度", group: "基础", groupOrder: 10, order: 20, widget: "drag" },
    { id: "b", name: "color", path: ["color"], source: "component", valueKind: "color", label: "光照颜色", group: "基础", groupOrder: 10, order: 10, widget: "color" },
    { id: "c", name: "shadow_bias", path: ["shadow_bias"], source: "component", valueKind: "float", label: "阴影偏移", group: "阴影", groupOrder: 30, order: 10, widget: "drag" },
  ];
  const sections = groupPropertyFields(fields);
  assert.equal(sections.length, 2);
  assert.equal(sections[0].name, "基础");
  assert.deepEqual(sections[0].fields.map((f) => f.name), ["color", "intensity"]);

  const filtered = filterPropertySections(sections, "阴影", "Light", "falx.light");
  assert.equal(filtered.matchedComponent, false);
  assert.equal(filtered.sections.length, 1);
  assert.equal(filtered.sections[0].fields[0].name, "shadow_bias");

  // Matching component title keeps all fields visible
  const matchedTitle = filterPropertySections(sections, "light", "Light", "falx.light");
  assert.equal(matchedTitle.matchedComponent, true);
  assert.equal(matchedTitle.sections.length, 2);
});

test("materialSurfaceOptionFields and enum keyword options render human labels with numeric values", () => {
  const shader = {
    uid: "shd-enum",
    path: "engine/surface/lit.shader.toml",
    name: "StandardLit",
    shading_model: "default_lit",
    lock_static_switches: false,
    default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
    layout: { layout_hash: "h", stride_bytes: 0, params: [], textures: [], samplers: [] },
    inferred_pass_keywords: {},
    default_keywords: { SHADING_MODEL: 1, USE_TRANSMISSION: false, AO_SOURCE: 0 },
    extra_passes: [],
    variants: [],
    ui_schema: {
      shader_uid: "shd-enum",
      display_name: "StandardLit",
      shading_model: "default_lit",
      lock_static_switches: false,
      default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
      groups: [{ name: "贴图", order: 20 }],
      params: [],
      textures: [],
      keywords: [
        {
          name: "SHADING_MODEL",
          display_name: "着色模型",
          group: "表面选项",
          order: 0,
          tooltip: "单选延迟/前向着色模型",
          locked_for_children: false,
          default_value: 1,
          allowed_values: [1, 2, 3, 4, 5, 6, 7],
          options: [
            { value: 1, name: "DefaultLit", label: "标准 PBR" },
            { value: 2, name: "ClearCoat", label: "清漆" },
            { value: 3, name: "Cloth", label: "布料" },
            { value: 4, name: "Anisotropic", label: "各向异性" },
            { value: 5, name: "Foliage", label: "植被" },
            { value: 6, name: "SpecularTint", label: "高光染色" },
            { value: 7, name: "Subsurface", label: "次表面散射" },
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
            { value: 0, name: "None", label: "无 AO (None)" },
            { value: 1, name: "PackedORM", label: "打包 ORM (G通道)" },
            { value: 2, name: "SeparateMap", label: "独立 AO 贴图" },
          ],
          hidden: false,
          visible_if: null,
          surface_option: false,
        },
      ],
    },
  };
  const inspection = {
    uid: "mat-enum",
    package_path: "/assets/mat",
    source_file: "assets/mat.material.toml",
    authoring: { schema_version: 2, uid: "mat-enum", keywords: { SHADING_MODEL: 2, AO_SOURCE: 1 } },
    resolved: {
      shader_uid: "shd-enum",
      parent_uid: null,
      lock_static_switches: false,
      render_state: shader.default_render_state,
      keywords: { SHADING_MODEL: 2, USE_TRANSMISSION: false, AO_SOURCE: 1 },
      params: {},
      textures: {},
      samplers: {},
    },
    parent_resolved: null,
    inheritance_chain: [],
    effective_lock_static_switches: false,
    overridden_params: [],
    overridden_textures: [],
    overridden_samplers: [],
    overridden_keywords: [],
    overridden_render_state: {},
    texture_diagnostics: {},
  };

  const surfaceFields = materialSurfaceOptionFields(shader, inspection, false);
  assert.deepEqual(
    surfaceFields.map((f) => f.name),
    ["SHADING_MODEL", "USE_TRANSMISSION"]
  );
  assert.equal(surfaceFields[0].widget, "select");
  assert.equal(surfaceFields[0].value, "2");
  assert.deepEqual(surfaceFields[0].choices?.[0], { value: "1", label: "标准 PBR" });
  assert.deepEqual(surfaceFields[0].choices?.[6], { value: "7", label: "次表面散射" });
  assert.equal(surfaceFields[1].widget, "toggle");

  const bodyFields = materialSchemaToPropertyFields(shader, inspection, false);
  assert.deepEqual(
    bodyFields.map((f) => f.name),
    ["AO_SOURCE"]
  );
  assert.equal(bodyFields[0].widget, "select");
  assert.deepEqual(bodyFields[0].choices?.[2], { value: "2", label: "独立 AO 贴图" });
});

test("Option<T>, Vec<T>, bounds tuples, quat, mat4, unsigned ints, and snake_case enum labels normalize accurately", () => {
  const streamingComp = {
    key: "falx.lod",
    version: 1,
    addable: true,
    meta: { label: "LOD", category: "流送", icon: "layers", description: "", order: 10 },
    fields: [
      ["lod_range", "Option<f32>"],
      ["represents_group", "Option<u32>"],
      ["bounds_override", "Option<([f32; 3], f32)>"],
      ["aabb_override", "Option<([f32; 3], [f32; 3])>"],
      ["baked_model", "Option<[f32; 16]>"],
      ["optional_tex", "Option<AssetUid>"],
      ["data_layers", "Vec<String>"],
      ["orientation", "Quat"],
      ["metric", "String"],
      ["cell_mode", "String"],
      ["load_mode", "String"],
      ["lod_level", "u32"],
    ],
    hints: [
      { field: "metric", label: "度量", choices: ["distance", "screen_size"], color: false },
      { field: "cell_mode", label: "模式", choices: ["persistent", "auto_partition", "manual"], color: false },
      { field: "load_mode", label: "加载模式", choices: ["auto", "always_resident", "on_demand"], color: false },
      { field: "lod_level", label: "LOD 级别", min: 0, max: 4, choices: [], color: false },
    ],
  };

  const fields = componentToPropertyFields(streamingComp, {});
  const byName = Object.fromEntries(fields.map((f) => [f.name, f]));

  // Option<f32> unwraps cleanly with optional wrapper
  assert.equal(byName.lod_range.valueKind, "float");
  assert.equal(byName.lod_range.optional, true);
  assert.equal(byName.lod_range.widget, "drag");
  assert.equal(defaultValueForOptionalField(byName.lod_range), 128);

  // Option<u32> unwraps cleanly and applies min=0 default
  assert.equal(byName.represents_group.valueKind, "int");
  assert.equal(byName.represents_group.optional, true);
  assert.equal(byName.represents_group.min, 0);
  assert.equal(byName.represents_group.widget, "int");

  // Option<([f32;3], f32)> and Option<([f32;3], [f32;3])> map to bounds widgets
  assert.equal(byName.bounds_override.valueKind, "bounds_sphere");
  assert.equal(byName.bounds_override.widget, "bounds_sphere");
  assert.equal(byName.bounds_override.optional, true);
  assert.deepEqual(defaultValueForOptionalField(byName.bounds_override), [[0, 0, 0], 10]);

  assert.equal(byName.aabb_override.valueKind, "bounds_aabb");
  assert.equal(byName.aabb_override.widget, "bounds_aabb");
  assert.equal(byName.aabb_override.optional, true);
  assert.deepEqual(defaultValueForOptionalField(byName.aabb_override), [[-10, -10, -10], [10, 10, 10]]);

  // Option<[f32;16]> maps to mat4
  assert.equal(byName.baked_model.valueKind, "mat4");
  assert.equal(byName.baked_model.widget, "mat4");
  assert.equal(byName.baked_model.optional, true);

  // Option<AssetUid> is handled natively by asset_ref (nullable=true, optional=undefined)
  assert.equal(byName.optional_tex.valueKind, "asset");
  assert.equal(byName.optional_tex.widget, "asset_ref");
  assert.equal(byName.optional_tex.nullable, true);
  assert.equal(byName.optional_tex.optional, undefined);

  // Vec<String> maps to array with elementKind="string"
  assert.equal(byName.data_layers.valueKind, "array");
  assert.equal(byName.data_layers.elementKind, "string");
  assert.equal(byName.data_layers.widget, "array");

  // Quat maps to quat
  assert.equal(byName.orientation.valueKind, "quat");
  assert.equal(byName.orientation.widget, "quat");

  // Bounded int resolves to slider (fixing dead int slider branch)
  assert.equal(byName.lod_level.valueKind, "int");
  assert.equal(byName.lod_level.widget, "slider");

  // snake_case enum values keep raw values while presenting Chinese labels
  assert.deepEqual(byName.metric.choices, [
    { value: "distance", label: "世界距离" },
    { value: "screen_size", label: "屏幕占比" },
  ]);
  assert.deepEqual(byName.cell_mode.choices, [
    { value: "persistent", label: "常驻域" },
    { value: "auto_partition", label: "自动分桶" },
    { value: "manual", label: "手动盒" },
  ]);
  assert.deepEqual(byName.load_mode.choices, [
    { value: "auto", label: "自动" },
    { value: "always_resident", label: "常驻" },
    { value: "on_demand", label: "按需" },
  ]);
});

test("materialSchemaToPropertyFields propagates textureDim and emits error diagnostic on d2_array mismatch", () => {
  const shader = {
    uid: "shd-terrain",
    path: "assets/shaders/terrain.shader.toml",
    name: "TerrainArray",
    shading_model: "default_lit",
    lock_static_switches: false,
    default_render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
    layout: {
      layout_hash: "arr",
      stride_bytes: 0,
      params: [],
      textures: [
        { name: "albedo_layers", binding: 1, dim: "d2_array", expected_srgb: true, default_fallback: "white" },
      ],
      samplers: [],
    },
    variants: [],
    ui_schema: {
      groups: [{ name: "贴图", order: 10 }],
      params: [],
      textures: [
        { name: "albedo_layers", display_name: "地表贴图数组", group: "贴图", order: 10, tooltip: "", hidden: false, visible_if: null, channel_hints: [] },
      ],
      keywords: [],
    },
  };
  const inspection = {
    uid: "mat-terrain",
    package_path: "/assets/mat_terrain",
    source_file: "assets/mat_terrain.material.toml",
    authoring: { schema_version: 2, uid: "mat-terrain", textures: { albedo_layers: "tex-2d" } },
    resolved: {
      shader_uid: "shd-terrain",
      parent_uid: null,
      lock_static_switches: false,
      render_state: { blend: "opaque", cull: "back", depth_write: true, depth_test: "less_equal", queue_offset: 0 },
      keywords: {},
      params: {},
      textures: { albedo_layers: "tex-2d" },
      samplers: {},
    },
    parent_resolved: null,
    inheritance_chain: [],
    effective_lock_static_switches: false,
    overridden_params: [],
    overridden_textures: ["albedo_layers"],
    overridden_samplers: [],
    overridden_keywords: [],
    overridden_render_state: {},
    texture_diagnostics: {
      albedo_layers: {
        uid: "tex-2d",
        package_path: "/assets/textures/stone",
        source_file: "assets/textures/stone.png",
        texture_type: "color",
        is_srgb_meta: true,
        effective_format: "Bc3RgbaUnormSrgb",
        dimension: "d2",
        layers: 1,
      },
    },
  };
  const fields = materialSchemaToPropertyFields(shader, inspection, false);
  assert.equal(fields.length, 1);
  assert.equal(fields[0].sourceMeta.textureDim, "d2_array");
  assert.equal(fields[0].diagnostic?.level, "error");
  assert.match(fields[0].diagnostic?.message ?? "", /D2_ARRAY/);
});
