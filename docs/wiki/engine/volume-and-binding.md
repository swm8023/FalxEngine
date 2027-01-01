> 摘要：在 FalxEngine 用解耦的 Volume 核心、8 项项目画质开关、8 个原生后处理参数组、自定义 `eval_post` 后处理（`custom_post` + Camera `falx.post_process_stack`）与命名化全局参数集（`settings/shader_globals.toml` → `shader_globals` / `falx::globals`）组合昼夜轨道、天气和空间影响，通过 `VolumeTarget::View` 视图混合、`TargetRegistry` 与 `LightProfile` 绑定光源、姿态和环境组件，并由统一 `PropertySheet` 编辑器控件与单次发布、仿射缓存、零重绑机制保障体验与性能。
# Volume 与 ECS 参数绑定

## 从一盏路灯开始

目标是让两盏灯沿用各自的基础亮度，入夜后一起变暗。玩家进入室内时，镜头可以继续留在室外。

1. 在 [Volume 面板](../../../engine/editor/ui/src/panels/volume/VolumePanel.tsx)创建 Volume Profile。添加 `Light` 组，类型选 `LightProfile`。勾选 `intensity_scale`，用常量或 TOD 轨道设置倍率。未勾选的字段继承下层，勾选后填入 `0`、`false` 或默认值都是显式覆盖。
2. 放置 Global Volume，指定默认 Profile，在需要时添加雨天变体。局部区域可用 Box 或 Sphere，过渡距离用世界米表示。打开时间轴拖动时刻或调节天气比例。预览和 Play 各有自己的时钟。要改变下次启动值，保存根场景的 `EnvironmentSettings`。
3. 在灯上添加绑定，选择 `Light` 组，将 `intensity_scale` 映射到 `falx.light.intensity`，运算选 Multiply。也可以在 Volume 上拖入两个灯作为目标，统一配置映射。使用绝对亮度时，选 `intensity` 和 Override。同一字段只保留一个明确的写入规则。
4. 给灯选择 Self、World 或 Anchor。选择 Anchor 时从层级拖入玩家或相机。方向光默认按 World 采样，也可将其 `rotation` 绑定到 `falx.transform.rotation` 让所有视口共用同一个太阳。在 [Inspector](../../../engine/editor/ui/src/panels/inspector/VolumeBindings.tsx)检查匹配结果，用 [Debugger](../../../engine/editor/ui/src/panels/volume/Debugger.tsx)检查每个天气分支、权重与最终值。

基础强度 60 和 120 乘以 0.5 后分别为 30 和 60。连续帧都从当帧基础组件出发，暂停时不会再乘一次。玩法直接修改实体的基础组件 `Light.intensity`（例如乘以 0.5），当帧绑定会基于新的基础强度自动重算 `Resolved<Light>`，恢复基础强度即回到当前环境结果（已移除专用的 `volume_light_scale` 接口）。

## 画质开关、后处理 Volume 组与命名全局着色器参数

渲染后处理与全局着色器环境参数按职责分为四层，互不重叠且边界清晰：

- **项目画质与管线开关（8 项，[`RenderQualitySettings`](../../../engine/runtime/render/post_process.rs)）**：保存在 `settings/render.toml` 的 `[post_process]` 并由编辑器「项目设置 → 渲染」维护，包含 `taa`、`history_weight`、`taa_reactivity`、`ao`、`ao_full_res`、`ssr`、`ssr_full_res`（独立 `SsrFeature` 全分辨率开关，默认半分辨率）、`motion_blur`。反序列化默认宽容忽略旧版大气/色调键。
- **8 个独立原生后处理 Volume 组（65 项，[`render_params/post_process.rs`](../../../engine/runtime/environment/render_params/post_process.rs)）**：保持硬编码快路径，所有视觉与艺术参数均在 Volume Profile 中按需启用，未覆盖字段直接回退至各自 `Definition` 默认值（不再做 `world.post_process` 全局基线桥接）：
  - `fog`（`engine.post_fog`，10 字段）：体积雾、光束、浮尘与室外雾。
  - `exposure`（`engine.post_exposure`，13 字段）：曝光模式、自动/手动曝光与局部曝光。
  - `color_grading`（`engine.post_color_grading`，10 字段）：胶片色调映射、白平衡与全局调色。
  - `bloom`（`engine.post_bloom`，5 字段）：泛光开关与阈值/半径参数。
  - `dof`（`engine.post_dof`，5 字段）：景深开关与光学镜头参数。
  - `lens`（`engine.post_lens`，18 字段）：快门/运动模糊参数、镜头光晕、暗角、色差、颗粒与锐化。
  - `ao`（`engine.post_ao`，2 字段）：`ao_strength`、`ao_radius`，受画质开关 `ao` 门控。
  - `ssr`（`engine.post_ssr`，2 字段）：`ssr_strength`、`ssr_distance`，受画质开关 `ssr` 门控；`motion_blur` 开关同样门控 `lens` 中的 `shutter`/`max_trail`。
- **自定义 `eval_post` 后处理（`custom_post` / `engine.post_custom` 与 Camera `falx.post_process_stack`）**（[render_params.rs](../../../engine/runtime/environment/render_params.rs)、[effects.rs](../../../engine/runtime/render/features/post/effects.rs)）：Volume Profile 可在 `custom_post` 组中挂载最多 4 槽 `domain(post_process)` 材质，并按 `VolumeTarget::View` 空间/天气/TOD 混合 `weight` 与标量/颜色覆写；相机实体也可通过独立可选组件 `falx.post_process_stack` 挂载固定后处理栈。运行时由 `CustomPostFeature` 合并两者，在 `BeforeTransparency` / `BeforeTonemap` / `AfterTonemap` 三个注入点按 `post_order` 链式执行，`weight <= 0` 的条目自动跳过零开销。
- **命名化全局参数集（`settings/shader_globals.toml` → `shader_globals` / `engine.shader_globals`）**（[shader_globals.rs](../../../engine/runtime/environment/shader_globals.rs)）：工程在 `settings/shader_globals.toml` 中声明的命名环境因子（如雨湿、积雪、全局风场、昼夜发光，支持 `f32`/`vec2`/`vec3`/`vec4`/`color`，打包映射进 `UserGlobals.custom[0..8]` 128 B 空间，零新增绑定槽）会自动注册为 Volume 的 `shader_globals` 组，并由编译器生成虚拟模块 `falx::globals` 供 Surface 与 `eval_post` Shader 直接读取。`RenderParamsConsumer` 将 `global_render_params`、`shader_globals` 与 `custom_post` 统一按 **`VolumeTarget::View`** 空间采样（无局部 Volume 时回退 `World`）；引擎刻意禁止 Volume 直接覆写共享 3D 材质，个体特例由 `RenderCustomData` 或轻量 `DynamicMaterial` 承接。

拆分后，仅某一组（例如 `fog`）含 TOD 轨道时，其余静态后处理组在帧间 100% 命中采样缓存。跨字段约束（`low_percent < high_percent`、`min_ev <= max_ev`、`focus_distance * 1000 > focal_length`）在视图装配期按模块仅回退失败字段对至模块默认值，并记录到 `PostProcessAdjustment`。Volume 编辑器（[ValueEditor.tsx](../../../engine/editor/ui/src/panels/volume/ValueEditor.tsx)）已接入统一 `PropertySheet` 控件（`SliderInput`/`DragNumberInput`/`ColorInput` HDR/枚举下拉/条件显隐），支持拖拽实时预览（`commit=false`）。

## 采样点与求值顺序

| 采样方式 | 位置 | 用途 |
| --- | --- | --- |
| World | 无空间点，只使用全局来源 | 世界共享参数、太阳（方向光默认） |
| Self | 相机取 `Camera.pose.eye`，其他实体取世界坐标 | 逐视口后处理、局部灯 |
| Anchor | 直接读取指定对象的位置，忽略该对象的 Listener | 镜头跟随玩家所在区域，保留自己的投影和渲染历史 |

[Listener](../../../engine/runtime/scene/streaming/volume.rs) 的采样点与写入目标相互独立。集中声明默认沿用目标的采样设置。Anchor 暂时不可用时回退至目标自身，目标也缺少位置时只用全局来源。相机与玩家可同时得到不同值。

每个 World 共享 [WorldClock 和 WeatherState](../../../engine/runtime/environment/mod.rs)。各区域独立选择默认 Profile 和天气变体。按以下顺序对一个字段求值。

1. 从消费方的基线出发。8 个后处理组与普通查询直接沿用各自 `Definition` 默认值，绑定由运算决定初值（线性 `Override`/`Lerp` 在热路径采用仿射形式 `keep * base + accum` 求值，不依赖单个实体的基础值）。
2. 过滤活动状态、启用开关和层掩码。先叠加 Global，再叠加局部，同类按优先级从低到高，平级按稳定的来源键排序。局部权重结合 [形状表面距离与衰减曲线](../../../engine/runtime/scene/components/volume.rs)。
3. 各非零天气分支分别求值。每个来源先找该天气启用的字段，缺失时查同一来源的默认 Profile，仍缺失时保留下层结果。以同一个时刻读取常量、TOD 或渐变，应用一次空间权重。
4. 合成天气分支，叠加临时覆盖；视图后处理在装配 `RenderQualitySettings` 与 8 组快照后统一应用跨字段回退与视图能力限制。连续值按权重混合，离散值按规则选择。切换天气时从当前权重出发。详见 [求值器](../../../engine/runtime/volume/evaluate.rs) 和 [视图提取](../../../engine/runtime/environment/render_params/view.rs)。

例如晴、雨权重为 3∶1，全局雾密度为 0.004、0.012。森林只覆盖雨天至 0.024。走到森林过渡带正中，晴天保持 0.004，雨天变为 0.018，合成密度为 0.0075。洞穴若只配默认密度 0.002，进入全权重区域后两条分支都会得到 0.002。

## 解耦内核与高性能执行路径

- **核心零耦合具体系统**：[`engine/runtime/volume/`](../../../engine/runtime/volume/mod.rs) 与 [`engine/runtime/binding/`](../../../engine/runtime/binding/mod.rs) 非测试代码不引用 `Light`、`Environment`、`Pose`、`PostProcessSettings`、`GlobalRenderParams`、`Camera` 或层级系统。
  - `volume/` 暴露通用 [`VolumeConsumer`](../../../engine/runtime/volume/frame.rs) 协议，由上层按需注册（例如 [`environment/render_params.rs`](../../../engine/runtime/environment/render_params.rs) 注册 `RenderParamsConsumer` 订阅 `global_render_params`、`shader_globals`、8 个原生后处理组与 `custom_post` 自定义后处理组，均支持 `VolumeTarget::View` 空间混合）。
  - `binding/` 暴露类型擦除的 [`TargetRegistry`](../../../engine/runtime/binding/program.rs) 与 `BindingTarget::default_sample_mode()`；[`LightProfile`](../../../engine/runtime/scene/components/volume_bindings.rs) 及 `Light`/`Pose`/`Environment` 目标注册归属 `scene/components/volume_bindings.rs`，任意业务组件只需实现 `BindingTarget` 即可动态注册接入。
- **元数据与编译表分离代际**：引擎与 Gameplay 可注册原生定义，编辑器还可新增纯数据的 `.volume-type.toml` 定义和 `.volume.toml` 资产。[`CompiledTable`](../../../engine/runtime/volume/table.rs) 将 `layout_generation`（结构/槽位代际）与 `data_revision`（Profile 数值修订）分离，仅挂卸局部 Profile 或修改数值时保持 `layout_generation` 稳定，绑定图零重绑、外部 `VolumeHandle` 不失效。
- **热路径优化**：
  - 内部 `Sample` 为 `Copy`（枚举离散值按 `u16` 索引，热路径零 `String` 堆分配），`CompiledTable` 使用 `FixedHasher` 与按组索引直查的 `CompiledProfile.groups` 连续数组并仅遍历稀疏启用字段；`Evaluator` 支持单槽位（`evaluate_slot`）、仿射求值（`evaluate_slot_affine`）与只读点查（`query_readonly` / `query_readonly_slot`，复用线程局部 scratch 与消费方已缓存 `GlobalPrefix` 及 `TrackCache`，免建完整 `State` 与 `Vec` 堆分配）。
  - [空间索引](../../../engine/runtime/scene/streaming/volume/index.rs)通过 ECS 变更检测在静态帧 `O(1)` 跳过重建，并将发生 `WorldTransform`/`Volume` 变更的局部 Volume 自动晋升至动态小集（超过 64 个时建次级小型 BVH，连续 60 帧静止后批量回迁静态 BVH），避免单/少量动态 Volume 触发静态大 BVH 全量重建；[采样缓存](../../../engine/runtime/volume/sampling.rs)在 `Self` 点未命中任何局部 Volume 时直接复用全局快照，并按组的 `has_tracks` / `has_variants` 细粒度失效。
  - [执行程序](../../../engine/runtime/binding/program.rs)复用 `QueryState`，利用组件 `summary_tick` 在静态帧跳过未脏目标（同时响应 `Changed<C>` 基础组件编辑），原地更新已有的 `Resolved<C>` 消除原型迁移；在非 Wasm 多线程构建且单程序目标 `>= 256` 时，先主线程预热 1 个实体，再经 `QueryState::par_iter_mut` 搭配线程局部 `WorkerCache` 并行求值与原地写回，并在主线程按稳定 `Entity` 顺序归并结构变更与统计。
- **单次发布与增量姿态传播**：[世界调度](../../../engine/runtime/application/world_frame.rs)在流送提交和动画之后、LOD 之前执行 `collect_changes` → `publish_volumes` → [`propagate_resolved_poses`](../../../engine/runtime/scene/hierarchy.rs)。已移除双阶段 `pose_index`/`pose_cache`；所有绑定目标在单次发布中统一求值，`propagate_resolved_poses` 仅对 `Resolved<Pose>` 变更或移除的实体子树增量传播世界变换，渲染与调试读取同一帧的有效值。

## 流送、查询和排错

场景持有绑定声明，Profile 可跨地图复用。Local 地址相对声明所在文件实例解析，InstancePath 保存根场景和放置路径。同一子场景放置两次时各有自己的目标。`MountedFiles` 维护单调 `mount_revision` 与 `(Option<Entity>, u32) -> Entity` 反查表，避免跨 Cell 绑定线性扫描。软引用不固定 Cell；卸载使旧实体句柄失效，重载后由[绑定图](../../../engine/runtime/binding/graph.rs)重新解析。持久化场景列只携带声明，运行时槽位、实体句柄和派生值都在各 World 重建。

[Cook](../../../engine/tools/resource-build/volume/scene.rs) 校验跨场景引用与写入冲突。全局基线与初始天气参与启动加载。局部 Profile 可随 Cell 预取，激活后才贡献数值。天气切换先准备目标资产。无效的替换版本保留上一份可用结果。遇到字段不生效，依次检查覆盖开关、采样位置与层掩码、目标活动状态、Profile 版本及视图降级记录；Debugger 在指定单个 `field` 时走单字段过滤追踪路径。

[GameplayContext](../../../engine/runtime/gameplay/volume_api.rs) 提供类型化字段与单槽位缓存点查询（`volume_query`）。持续覆盖用 `volume_acquire` 获取句柄，用 `volume_set` 写入，用 `volume_release` 释放。以下片段在返回 `Result` 的行为回调中读取指定位置的雾密度。

```rust
let fog = ctx.volume_slot::<f32>("fog", "fog_density")?;
let density = ctx.volume_query(position, 1, fog)?;
```

完整的多视口、基础灯光强度编辑与天气切换用法见[回归行为](../../../engine/tools/volume-system/probe.rs)。设计约定与边界见[初始规格](../../scope/2026-12-30-volume-system.md)、[解耦和性能优化规格](../../scope/2026-12-31-volume-decoupling-and-perf.md)与[二次热路径性能优化规格](../../scope/2027-01-01-volume-perf-followup.md)。
