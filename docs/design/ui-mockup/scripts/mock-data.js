/* ==========================================================================
   FalxEngine Unified Mock Data v1.0
   Realistic scene tree, full 11 asset kinds, streaming/ECS/Profiler/RG data
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const KIND_META = {
    Scene:          { label: "场景",   short: "SCN", color: "var(--kind-scene)",      icon: "map" },
    Mesh:           { label: "模型",   short: "MSH", color: "var(--kind-mesh)",       icon: "cube" },
    Material:       { label: "材质",   short: "MAT", color: "var(--kind-material)",   icon: "circle" },
    Texture:        { label: "贴图",   short: "TEX", color: "var(--kind-texture)",    icon: "image" },
    Ibl:            { label: "HDRI",   short: "IBL", color: "var(--kind-ibl)",        icon: "light" },
    AnimationClip:  { label: "动作",   short: "CLP", color: "var(--kind-anim)",       icon: "film" },
    AnimationGraph: { label: "动画图", short: "ANM", color: "var(--kind-anim-graph)", icon: "activity" },
    ShaderLibrary:  { label: "Shader", short: "SHD", color: "var(--kind-shader)",     icon: "sparkles" },
    UiLayout:       { label: "UI",     short: "UI",  color: "var(--kind-ui)",         icon: "layout" },
    Behavior:       { label: "行为",   short: "RS",  color: "var(--kind-behavior)",   icon: "code" },
    Font:           { label: "字体",   short: "FNT", color: "var(--kind-font)",       icon: "font" },
  };

  const ENTITIES = [
    { id: 1, parent: 0, name: "Persistent_World", kind: "env",    icon: "map",    color: "var(--kind-scene)",    tag: "Persistent", visible: true,  pos: [0, 0, 0],      rot: [0, 0, 0],    scale: [1, 1, 1] },
    { id: 2, parent: 1, name: "MainCamera",       kind: "camera", icon: "camera", color: "var(--kind-camera)",   tag: "Cam",        visible: true,  pos: [4.2, 2.6, 6.8],rot: [-14, 32, 0], scale: [1, 1, 1] },
    { id: 3, parent: 1, name: "Sun_Directional",  kind: "light",  icon: "light",  color: "var(--kind-light)",    tag: "Dir",        visible: true,  pos: [0, 12, 0],     rot: [-48, 35, 0], scale: [1, 1, 1] },
    { id: 4, parent: 1, name: "Sky_IBL_Atrium",   kind: "env",    icon: "globe",  color: "var(--kind-ibl)",      tag: "Env",        visible: true,  pos: [0, 3.2, 0],    rot: [0, 0, 0],    scale: [1, 1, 1] },
    { id: 5, parent: 0, name: "Cell_Plaza_64m",   kind: "node",   icon: "box",    color: "var(--kind-cell)",     tag: "CellBox",    visible: true,  pos: [0, 0, 0],      rot: [0, 0, 0],    scale: [1, 1, 1] },
    { id: 6, parent: 5, name: "Hero_Vanguard",    kind: "mesh",   icon: "cube",   color: "var(--kind-mesh)",     tag: "Mesh",       visible: true,  pos: [0.0, 0.0, 0.0],rot: [0, 18, 0],   scale: [1, 1, 1] },
    { id: 7, parent: 6, name: "Weapon_Socket",    kind: "node",   icon: "layers", color: "var(--text-secondary)",tag: "Group",      visible: true,  pos: [0.35, 1.15, 0.1], rot: [0, 0, 0], scale: [1, 1, 1] },
    { id: 8, parent: 5, name: "Rain_Puddle_Floor",kind: "mesh",   icon: "cube",   color: "var(--kind-mesh)",     tag: "Mesh",       visible: true,  pos: [0, 0, 0],      rot: [0, 0, 0],    scale: [12, 1, 12] },
    { id: 9, parent: 5, name: "Neon_Sign_Point",  kind: "light",  icon: "light",  color: "var(--kind-light)",    tag: "Pnt",        visible: true,  pos: [-2.4, 2.8, -1.2], rot: [0, 0, 0], scale: [1, 1, 1] },
    { id: 10,parent: 5, name: "HUD_Overlay",      kind: "node",   icon: "layout", color: "var(--kind-ui)",       tag: "UI",         visible: true,  pos: [0, 0, 0],      rot: [0, 0, 0],    scale: [1, 1, 1] },
    { id: 11,parent: 5, name: "PlayerController", kind: "node",   icon: "code",   color: "var(--kind-behavior)", tag: "Rust",       visible: true,  pos: [0, 0, 0],      rot: [0, 0, 0],    scale: [1, 1, 1] },
    { id: 12,parent: 0, name: "SubLevel_Alley",   kind: "node",   icon: "map",    color: "var(--kind-level)",    tag: "Level",      visible: false, pos: [24, 0, -18],   rot: [0, 0, 0],    scale: [1, 1, 1] },
  ];

  const FOLDERS = [
    { path: "/assets",            name: "assets",     depth: 0, count: 14 },
    { path: "/assets/scenes",     name: "scenes",     depth: 1, count: 2 },
    { path: "/assets/models",     name: "models",     depth: 1, count: 2 },
    { path: "/assets/materials",  name: "materials",  depth: 1, count: 3 },
    { path: "/assets/textures",   name: "textures",   depth: 1, count: 2 },
    { path: "/assets/animation",  name: "animation",  depth: 1, count: 2 },
    { path: "/assets/shaders",    name: "shaders",    depth: 1, count: 1 },
    { path: "/assets/ui",         name: "ui",         depth: 1, count: 1 },
    { path: "/gameplay",          name: "gameplay",   depth: 0, count: 1 },
  ];

  const ASSETS = [
    { uid: "scn-01", folder: "/assets/scenes",    name: "after_the_rain.scene.toml",  kind: "Scene",          size: "48 KiB",  meta: "主场景 · 6 Cells" },
    { uid: "scn-02", folder: "/assets/scenes",    name: "alley_sublevel.scene.toml",  kind: "Scene",          size: "22 KiB",  meta: "外部子关卡" },
    { uid: "msh-01", folder: "/assets/models",    name: "hero_vanguard.glb",          kind: "Mesh",           size: "4.8 MiB", meta: "18.4k 三角面 · 3 槽" },
    { uid: "msh-02", folder: "/assets/models",    name: "wet_asphalt_tile.glb",       kind: "Mesh",           size: "620 KiB", meta: "2.1k 三角面 · 1 槽" },
    { uid: "mat-01", folder: "/assets/materials", name: "armor_brushed.material.toml",kind: "Material",       size: "2.4 KiB", meta: "Lit · Metal 0.85", swatch: "radial-gradient(circle at 35% 32%, #9db9e8 0%, #3b557a 42%, #141a24 100%)" },
    { uid: "mat-02", folder: "/assets/materials", name: "wet_asphalt.material.toml",  kind: "Material",       size: "3.1 KiB", meta: "ClearCoat · Planar", swatch: "radial-gradient(circle at 38% 30%, #7c899e 0%, #242933 48%, #0e1015 100%)" },
    { uid: "mat-03", folder: "/assets/materials", name: "visor_emissive.material.toml",kind: "Material",      size: "1.9 KiB", meta: "Unlit · HDR 3.2x", swatch: "radial-gradient(circle at 38% 32%, #7dd3fc 0%, #2563eb 52%, #172554 100%)" },
    { uid: "tex-01", folder: "/assets/textures",  name: "armor_albedo.png",           kind: "Texture",        size: "1.4 MiB", meta: "2048² · BC7 sRGB" },
    { uid: "tex-02", folder: "/assets/textures",  name: "armor_normal.png",           kind: "Texture",        size: "1.3 MiB", meta: "2048² · BC5 Lin" },
    { uid: "ibl-01", folder: "/assets/textures",  name: "neon_rain_4k.hdr",           kind: "Ibl",            size: "6.2 MiB", meta: "HDRI · 256 Cube" },
    { uid: "anm-01", folder: "/assets/animation", name: "vanguard_locomotion.anim.json", kind: "AnimationGraph", size: "18 KiB", meta: "12 节点 · 4 状态" },
    { uid: "clp-01", folder: "/assets/animation", name: "run_forward_cycle.clip",     kind: "AnimationClip",  size: "312 KiB", meta: "0.84s · 64 骨骼" },
    { uid: "shd-01", folder: "/assets/shaders",   name: "wet_surface.wesl",           kind: "ShaderLibrary",  size: "14 KiB",  meta: "16 变体 · 编译失败", hasError: true },
    { uid: "ui-01",  folder: "/assets/ui",        name: "combat_hud.ui.toml",         kind: "UiLayout",       size: "9.4 KiB", meta: "Taffy 2D · 14 节点" },
    { uid: "bhv-01", folder: "/gameplay",         name: "player_controller.rs",       kind: "Behavior",       size: "6.1 KiB", meta: "Rust · 7 属性" },
    { uid: "fnt-01", folder: "/assets/ui",        name: "inter_sc_medium.ttf",        kind: "Font",           size: "2.1 MiB", meta: "OFL 回退字体" },
  ];

  const LOGS = [
    { id: 1, time: "17:40:02", level: "info",  msg: "已连接本地工程服务 127.0.0.1:8810 (DX12 · NVIDIA RTX 4080)" },
    { id: 2, time: "17:40:03", level: "info",  msg: "LazyCookVfs 就绪：缓存命中 42/42 资产，首屏流送耗时 184 ms" },
    { id: 3, time: "17:40:11", level: "warn",  msg: "armor_normal.png 在材质槽位中声明为 Linear，当前贴图类型已自动对齐 Normal (BC5)" },
    { id: 4, time: "17:40:19", level: "error", msg: "assets/shaders/wet_surface.wesl:42:14 — 未声明的绑定变量 `u_rain_ripple_strength`，已回退至上一有效 PSO" },
    { id: 5, time: "17:40:25", level: "info",  msg: "RenderGraph v2 编译完成：11 存活 Pass · 合并 3 个 Subpass · 零冗余 Barrier" },
  ];

  const STREAMING_CELLS = [
    { id: 0, label: "Cell 0 · Persistent", bucket: "常驻",  status: "pinned",       dist: "0.0 m",   range: "∞",      entities: 148, vram: "64.2 MiB", always: true },
    { id: 1, label: "Cell 1 · PlazaCore",  bucket: "64m",   status: "active",       dist: "12.4 m",  range: "64 m",   entities: 312, vram: "98.6 MiB", always: false },
    { id: 2, label: "Cell 2 · WetAlley",   bucket: "128m",  status: "mounted",      dist: "74.2 m",  range: "128 m",  entities: 204, vram: "45.1 MiB", always: false },
    { id: 3, label: "Cell 3 · Overpass",   bucket: "256m",  status: "loading_cell", dist: "188.5 m", range: "256 m",  entities: 176, vram: "28.4 MiB", always: false },
    { id: 4, label: "Cell 4 · Skyline",    bucket: "512m",  status: "unloaded",     dist: "462.0 m", range: "512 m",  entities: 94,  vram: "0 B",      always: false },
  ];

  const ECS_SYSTEMS = [
    { schedule: "PreUpdate",  name: "input_route_ui_focus",    avg: "0.14 ms", p99: "0.28 ms", entities: 14,   pct: 12 },
    { schedule: "Update",     name: "animation_pose_evaluate", avg: "0.86 ms", p99: "1.42 ms", entities: 38,   pct: 64 },
    { schedule: "Update",     name: "transform_propagate_hi",  avg: "0.41 ms", p99: "0.69 ms", entities: 934,  pct: 35 },
    { schedule: "PostUpdate", name: "streaming_bucket_eval",   avg: "0.22 ms", p99: "0.39 ms", entities: 6,    pct: 19 },
    { schedule: "Extract",    name: "render_scene_2bucket",    avg: "0.52 ms", p99: "0.88 ms", entities: 612,  pct: 44 },
  ];

  const DEBUG_VIEWS = [
    { value: "lit",        label: "最终着色 (Lit)" },
    { value: "albedo",     label: "GBuffer · BaseColor" },
    { value: "normal",     label: "GBuffer · WorldNormal" },
    { value: "roughness",  label: "GBuffer · Roughness" },
    { value: "metallic",   label: "GBuffer · Metallic" },
    { value: "ao",         label: "GTAO · 环境光遮蔽" },
    { value: "wireframe",  label: "线框拓扑 (Wireframe)" },
    { value: "lod",        label: "LOD / Cell 距离桶着色" },
  ];

  NS.DATA = {
    KIND_META: KIND_META,
    ENTITIES: ENTITIES,
    FOLDERS: FOLDERS,
    ASSETS: ASSETS,
    LOGS: LOGS,
    STREAMING_CELLS: STREAMING_CELLS,
    ECS_SYSTEMS: ECS_SYSTEMS,
    DEBUG_VIEWS: DEBUG_VIEWS,
  };
})(window);
