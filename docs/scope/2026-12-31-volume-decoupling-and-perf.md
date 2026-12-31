> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：引擎、渲染、工具链、编辑器与测试的实施者和审阅者

# Volume 与 ECS 绑定解耦、后处理模块化拆分及热路径性能优化

## 目标

当前本地 TOD、Volume 与 ECS 参数绑定实现存在三类结构性问题：

1. **具体系统侵入通用核心**：`engine/runtime/volume/` 与 `engine/runtime/binding/` 直接硬编码引用了 `Light`、`LightKind::Directional`、`Environment`、`Pose`、`PostProcessSettings`、`GlobalRenderParams`、`Camera`、`hierarchy` 以及专属的 `light_scales` 通道，新增其他可绑定组件或消费者必须修改核心代码。
2. **后处理参数未区分画质与氛围、单体过胖**：全部 72 个后处理字段平铺在单一 `engine.post_process` 参数组中，既让玩家画质/防晕 3D 开关（`taa`、`ao_full_res`、`ssr`、`motion_blur`）可能被空间 Volume 覆写，又导致任意 1 个字段挂 TOD 轨道就让全部 72 个字段每帧失效重算，同时被迫维持旧项目 `settings/render.toml` 到 Volume 的 72 字段双轨基线同步。
3. **热路径复杂且开销偏高**：为迁就“受 Volume 旋转驱动的父物体下挂子局部 Volume 同帧反向影响相机”的极小众嵌套场景，维护了双套 `Index` / `Cache` 导致每帧双遍扫描；静止帧 `Index::refresh` / `Assets::sync` / `Graph::prepare` / `Graph::reconcile` 仍全量空转；逐物体绑定按完整 Group 克隆求值并把 `Override/Lerp` 基础值编进缓存键造成缓存击穿；流送切 Cell 递增全局 `CompiledTable` 世代触发全场景重绑。

本规格的目标是彻底剥离具体系统耦合、按效果模块拆分后处理并移除旧项目基线桥接、重构空间索引/缓存/单槽位仿射插值热路径，并在改造前后以同一套 Release 基准用例完成可复现的性能对比验证。

## 决策基线

### 需求决策

- **后处理划界与模块化拆分**：
  - 渲染管线与画质档位开关留在 `settings/render.toml` 与渲染设置面板，**不进入 Volume**：`lighting_path`、`taa`、`history_weight`、`taa_reactivity`、`ao`（总开关）、`ao_full_res`、`ssr`（总开关）、`motion_blur`（总开关）。
  - 其余 65 个氛围与镜头参数完全归属 Volume，拆分为 8 个独立原生参数组：`fog`、`exposure`、`color_grading`、`bloom`、`dof`、`lens`、`ao`（外观）、`ssr`（外观）。场景中无对应 Volume 覆盖时直接使用各模块自身 `Definition` 默认值；跨字段约束收口在所属模块内校验并仅回退该模块内失效字段对。
- **不兼容旧项目后处理基线**：彻底移除 `world.post_process` 72 字段到 Volume 的基线桥接、旧后处理双轨同步逻辑以及渲染设置面板中重复的氛围/镜头编辑控件。仅在解析 `settings/render.toml` 的 `[post_process]` 表时容错忽略残留的旧氛围键，确保本机未迁移的私有 `examples/` 工程打开不报解析错误。
- **单遍帧发布**：移除 `pose_index`、`pose_cache`、绑定前姿态回退重算及双遍发布机制。`Pose` 作为普通通用 `BindingTarget` 与其他组件在同一轮内完成绑定，随后由帧调度中的独立层级传播系统更新受影响子树的 `WorldTransform`。太阳旋转、子节点、阴影与方向光渲染依然当帧一致；若局部 Volume 挂在受 Volume 旋转驱动的父物体下，其移动后的空间位置于次帧生效。
- **移除灯光二次调制特判**：从 `VolumeCommands`、`Volumes`、`binding::execute` 和 `GameplayContext` 彻底移除 `set_light_scale`、`volume_light_scale`、`light_scales` 与 `modulate` 通道。Gameplay 控制单灯开关或亮度直接修改实体自身的基础 `Light.intensity`，与 `Multiply` 绑定自然组合。
- **序列化隔离契约不变**：继续严格隔离持久化基础组件 `C` 与纯运行时派生组件 `Resolved<C>`；Volume 数值变化绝不改写基础组件、不污染场景序列化、不修改 Profile 资产。编辑态或运行态修改基础组件 `C` 时正常生效并触发同帧重算 `Resolved<C>`。
- **前后性能对比交付**：在改造前（基线提交）与改造后以同一套 Release 基准场景与同口径计时脚本完成对比测试，覆盖静止多 Volume、开放世界 TOD 动画与多局部灯、万灯静态/动画、千灯异初值 `Override`、千灯局部内外采样、跨 Cell 软引用与切 Cell 重绑、后处理拆组后单组动画命中率。
- **明确不做**：不迁移本机私有 `examples/` 的源资产与配置；不新增未涉及的渲染后处理算法或粒子/音频模拟功能；不引入跨进程的动态插件 ABI 变更。

### 技术决策

- **核心零业务耦合**：`engine/runtime/volume/` 与 `engine/runtime/binding/` 禁止直接依赖 `Light`、`LightKind`、`Environment`、`Pose`、`PostProcessSettings`、`GlobalRenderParams`、`Camera` 及 `scene::hierarchy`。
- **类型擦除目标注册表**：`binding::Graph` 通过按 `TypeKey` 注册的 `TargetRegistry` 管理任意 `BindingTarget` 的 `ProgramCache` 与执行批，删除写死的 `POSE / LIGHT / ENV` 位掩码与固定字段；组件缺省采样模式（如方向光默认 `World`）改为 `BindingTarget::default_sample_mode(&self)` 可覆写默认方法。
- **Layout 世代与 Profile 数据版本分离**：`CompiledTable` 拆分为 `layout_generation`（仅在 Group 列表或任意 Definition 槽位布局变更时递增）与 `data_revision`（任意 Profile 增删改时递增）。流送切 Cell 仅加载/卸载局部 Profile 且不改变已有组布局时，保持 `layout_generation` 不变，避免全场景 `ProgramCache`、`Bound<C>` 与 Gameplay `VolumeField<T>` 句柄失效。
- **脏驱动维护空间索引与资产租约**：`Index::refresh` 与 `Assets::sync` 改由 ECS 变更检测（`Changed` / `RemovedComponents`）与流送活动变更驱动，无变化帧 `O(1)` 跳过；预扁平化 `Source` 的天气变体切片，取消热路径 `format!` 调试标签分配（改为仅追踪时按需格式化）。
- **零分配单槽位求值与仿射分解**：
  - 内部 `Sample` 枚举改存 `u16` 枚举选项索引，使 `Sample` 全分支实现 `Copy` 且零堆分配；`CompiledProfile` 改存稀疏启用字段列表 `(u16, Input)`，仅对有贡献字段执行最终范围校验。
  - 为绑定与点查询提供单槽位求值路径，并在 `Cache` 中复用 BVH 候选与权重 scratch 缓冲；`Self` 采样点在 BVH 与精确测距后无有效局部 Volume 命中时直接复用全局缓存结果。
  - 线性连续字段（`Float / Int / Vec2..4 / Color`）的 `Override / Lerp` 采用仿射分解 $x_{\text{final}}(b) = k \cdot b + c$（存活基线系数 $k$ 与零基线累计值 $c$ 均与实体基础值 $b$ 无关），使不同初值的实体共享同一份 Volume 采样结果且消除每实体 `Baseline::clone()`。
- **精细失效、缓存查询与原地提交**：按组记录“是否含天气变体 / 是否含动画轨道”做细粒度缓存失效；`Graph::reconcile` 结合流送 `mount_revision` 与 `(placement, source_id)` 反向哈希索引消除每帧线性扫描挂载 Cell；`binding::execute` 缓存 `QueryState`、监听目标基础组件 `Changed<C>` 并在输入均未变时跳过、已有 `Resolved<C>` 直接原地覆写而非走 ECS `insert`。

## 设计视图

### 功能设计

#### 1. 后处理画质设置与 Volume 效果模块分工

- **项目/玩家渲染设置（`settings/render.toml` 与 RenderSettingsPanel）**：仅配置渲染路径（`lighting_path`）、总旁路（`bypass_post_process`）以及 7 项管线/画质控制：
  - 抗锯齿：`taa`、`history_weight`、`taa_reactivity`
  - 环境遮蔽档位：`ao`（总开关）、`ao_full_res`
  - 反射档位：`ssr`（总开关）
  - 运动模糊总开关：`motion_blur`
- **Volume 后处理模块（8 个独立原生 Profile Definition）**：美术在同一 Volume Profile 中按需添加所需效果组，不再面对 72 字段单体大列表：

| 参数组名 | 原生类型键 | 包含字段（共 65 项） | 模块内约束 / 画质门控 |
| --- | --- | --- | --- |
| `fog` | `engine.post_fog` | `fog`、`fog_density`、`fog_color`、`fog_anisotropy`、`fog_sun`、`fog_local`、`fog_distance`、`dust_intensity`、`exterior_density`、`exterior_color` | — |
| `exposure` | `engine.post_exposure` | `exposure_mode`、`exposure_ev`、`low_percent`、`high_percent`、`min_ev`、`max_ev`、`speed_up`、`speed_down`、`local_exposure`、`highlight_contrast`、`shadow_contrast`、`local_detail`、`local_radius` | `low_percent < high_percent`、`min_ev <= max_ev`，违例仅回退该对字段至默认 |
| `color_grading` | `engine.post_color_grading` | `filmic`、`white_balance`、`temperature`、`tint`、`grading`、`saturation`、`contrast`、`gamma`、`gain`、`offset` | — |
| `bloom` | `engine.post_bloom` | `bloom`、`bloom_intensity`、`bloom_threshold`、`bloom_knee`、`bloom_radius` | — |
| `dof` | `engine.post_dof` | `dof`、`focal_length`、`focus_distance`、`aperture`、`max_blur` | `focus_distance > focal_length / 1000`，违例仅回退该对字段至默认 |
| `lens` | `engine.post_lens` | `shutter`、`max_trail`、`flare`、`flare_threshold`、`flare_intensity`、`flare_size`、`flare_tint`、`vignette`、`vignette_strength`、`chromatic`、`chromatic_strength`、`chromatic_start`、`grain`、`grain_strength`、`grain_size`、`sharpen`、`sharpen_strength`、`sharpen_limit` | `shutter`、`max_trail` 受渲染设置 `motion_blur` 总开关门控 |
| `ao` | `engine.post_ao` | `ao_strength`、`ao_radius` | 受渲染设置 `ao` 总开关门控 |
| `ssr` | `engine.post_ssr` | `ssr_strength`、`ssr_distance` | 受渲染设置 `ssr` 总开关门控 |

- **视图裁剪与调试**：渲染提取将 7 项画质设置与 8 个 Volume 组结果拼装为 `PostProcessSettings`，再施加 `ViewLimits`（Android 兼容、总旁路、正交投影、无深度采样）。编辑器 Debugger 选择任意后处理模块组（如 `fog`、`exposure`、`dof`）时均支持展示该模块的 `ViewLimits` 裁剪说明与最终生效值，并按单字段收集 Trace 避免全组无谓序列化。

#### 2. 通用 ECS 绑定、太阳姿态与 Gameplay 交互

- **通用组件绑定**：`Light`、`Environment`、`Pose` 与未来新增组件均走统一的 `BindingTarget` 协议；`Light`、`Environment`、`Pose` 在编辑态保持基础组件 `C` 与运行时 `Resolved<C>` 分离，保存、复制、撤销重做只落盘基础组件。
- **太阳旋转与层级**：太阳方向光绑定 `LightProfile.rotation -> Pose.rotation` 在单遍发布后立即触发受影响子树矩阵传播，同帧驱动阴影与方向光方向；移除绑定同帧恢复基础姿态。
- **Gameplay 读写与调灯**：`GameplayContext` 保留时钟、天气、只读点查询（支持单槽位零额外缓存开销）与字段级临时覆盖（`volume_acquire / volume_set / volume_weight / volume_release`），移除 `volume_light_scale`；Gameplay 开关灯或调节单灯亮度直接写基础 `Light.intensity`，下一帧与 `Multiply` 绑定自然合成。

### 技术设计

#### 整体方案

整体按**“通用内核 + 上层注册消费”**两层划界：`volume` 内核只负责维护每世界的时钟、天气、脏驱动空间索引、三级求值缓存与通用采样/覆盖协议；`binding` 内核只负责软引用拓扑解析、程序缓存与按类型擦除注册表执行 `BindingTarget`，两者均不认识任何具体业务组件或渲染结构体。

上层模块通过通用注册协议接入：`environment::render_params` 注册 8 个后处理效果模块与 `global_render_params` 原生定义，并在消费侧用通用 `GroupId` 订阅和拼装 `PostProcessSettings`（叠加 7 项 `RenderQualitySettings` 与 `ViewLimits`）及 `effective_global_params`（仅以有贡献字段覆写 `world.global_params`）；场景与光照侧注册 `Light`、`Environment`、`Pose` 目标与 `LightProfile`，并在帧调度中于 `publish_volumes` 之后挂载独立的 `propagate_resolved_poses` 系统。

```mermaid
flowchart TD
    subgraph Core["通用底层（零业务组件耦合）"]
        V["engine/runtime/volume/<br/>WorldClock / WeatherState / VolumeCommands<br/>单套脏驱动 Index + Cache + TrackCache<br/>CompiledTable (layout_gen + data_rev)<br/>稀疏 Profile / 单槽位求值 / 仿射分解"]
        B["engine/runtime/binding/<br/>BindingTarget trait (含 default_sample_mode)<br/>TargetRegistry (类型擦除 ProgramCache + Execute)<br/>紧凑 Graph + mount_revision 软引用监听"]
    end

    subgraph SceneRender["上层消费与注册模块"]
        E["environment/render_params/<br/>8 个后处理模块 Definition + GlobalRenderParams<br/>按 View 订阅与拼装 PostProcessSettings + ViewLimits"]
        S["scene/components & hierarchy<br/>注册 Light / Environment / Pose 目标与 LightProfile<br/>独立后置系统 propagate_resolved_poses"]
        R["render/sync & application/systems<br/>RenderQualitySettings (render.toml)<br/>读取各模块拼装结果与 Resolved 增量"]
        G["gameplay & editor / tools<br/>单槽位只读查询、通用覆盖、模块化 Profile 编辑与 Debugger"]
    end

    V <--> B
    E --> V
    S --> B
    R --> E
    R --> S
    G --> V
    G --> B
```

#### 关键结构

| 模块 | 关键结构变化 | 职责与收益 |
| --- | --- | --- |
| `volume/table.rs` | `CompiledTable` 拆分 `layout_generation: u64` 与 `data_revision: u64`；`CompiledProfile` 组内改为稀疏 `Vec<(u16, Input)>`（按字段下标升序）+ 组级能力标志 `has_tracks / has_variants` | 切 Cell 增删局部 Profile 不触发布局世代递增；稀疏 Profile 跳过未启用字段 |
| `volume/value.rs` | `Sample::Discrete` 改为 `Bool(bool) \| Enum(u16) \| Resource(AssetUid)`（全分支 `Copy`） | 彻底消除求值与缓存拷贝期间 `Value::Enum(String)` 的堆分配 |
| `volume/evaluate.rs` | 新增 `AffineSample { keep: f64, accum: [f64; 4], contributed: bool }` 与单槽位求值接口 `evaluate_slot`；保留按单槽位过滤的 `traced` 慢路径 | 绑定与单字段点查询只算 1 个槽位；线性 `Override/Lerp` 脱离实体基础值 `b` 共享缓存 |
| `volume/sampling.rs` | `Cache` 内置可复用 `Scratch`（`indices`、`local_hits`）；`GlobalSnapshot` 按 `(GlobalKey, scope)` 独立缓存；`Base::Affine(Slot<Value>)` 不再编码实体初值位模式 | `Self` 零局部命中直接返回共享全局结果；消除每次 BVH 查询 4 次临时 `Vec` 分配与 `Override` 缓存击穿 |
| `scene/streaming/volume/index.rs` | `Source` 移除预格式化 `label: String`，天气变体预扁平为 `Box<[(Box<str>, AssetUid)]>`；新增基于 ECS `Changed / Removed` 的脏门控 | 静止帧 `Index::refresh` `O(1)` 返回；查询局部候选零堆分配 |
| `binding/graph.rs` & `program.rs` | `TargetRegistry` 按 `TypeKey` 存类型擦除的 `TargetAdapter`（封装 `ProgramCache<C>`、缓存的 `QueryState`、组件存在检查与执行器）；`Graph.targets` 改为紧凑存储；移除 `Target.pose / Target.other` 双分叉与 `POSE/LIGHT/ENV` 常量；`execute` 对已有 `Resolved<C>` 原地覆写 | 任意组件平等接入；静止帧跳过无变化目标；减少动态查表与 ECS `insert` 开销 |
| `scene/streaming/level.rs` | `MountedFiles` 增加单调 `mount_revision: u64` 与 `(Option<Entity>, u32) -> Entity` 反向哈希表 | `Graph::reconcile` 在无挂卸变化帧避免线性扫描全部已挂载 Cell |
| `environment/render_params/` | `RenderQualitySettings`（7 字段，与 `settings/render.toml` 对应）与 8 个模块化 `Post*Slots`；`ViewPostProcess` 拼装 8 个模块 + 7 项画质开关 + `ViewLimits` | 彻底移除 `Volumes` 对 `PostProcessSettings` 与 `GlobalRenderParams` 的硬耦合，实现按模块独立缓存与失效 |

#### 实现流程

1. **帧前与时钟推进**：`GameUpdateSystem` 读取上一帧发布结果，直接修改基础组件或向 `VolumeCommands` 写入时钟、天气与通用字段覆盖。`advance_environment`（`volume::begin`）推进 `WorldClock` 并暂存 `dt` 与待切换天气。
2. **场景变换与流送提交**：执行动画、角色、`hierarchy::propagate_dirty_transforms` 与流送 `commit_levels / commit_cells`、`StreamingActivitySystem`、`binding::collect_changes`。
3. **单遍 `publish_volumes`**：
   - `Assets::sync` 仅在 Volume 实体、组件或关注天气键变化时同步租约，并在 `VolumeLoader` 有资产变动时执行 `prepare / commit`；仅当新表改变已有组布局时才递增 `layout_generation`。
   - 启动已就绪的待切换天气并执行 `WeatherState::advance(dt)`；提交 `VolumeCommands` 覆盖层 `Layers`。
   - 脏驱动刷新单套 `Index`（无 Volume/变换/活动变更时 `O(1)` 跳过）并计算按组细粒度的缓存失效掩码（仅失效受天气变体或动画轨道影响的组）。
   - `Graph::reconcile` 处理变更声明；仅当 `mount_revision` 或活动状态变更时重解 `addresses`（经反向哈希表 `O(1)` 查找）；仅在 `layout_generation` 变更时清空 `ProgramCache` 并全量重绑。
   - `Graph::prepare` 仅对拓扑、采样点或关联 Volume 发生变动的紧凑目标表更新采样点与 `Bound<C>`。
   - 执行注册的 Consumer 订阅请求（如世界级 `global_render_params` 及每视图 8 个后处理模块；通过泛型消费注册接口驱动，不硬编码具体类型）。
   - 遍历 `TargetRegistry` 中所有已注册组件批执行 `execute`：若当帧该目标关联采样、覆盖层及基础组件 `Changed<C>` 均未变化则直接跳过；否则经单槽位（或线性仿射）快路径求值，对已有 `Resolved<C>` 原地写回，仅首次创建或移除贡献时执行结构变更。
4. **后置姿态传播与渲染提取**：
   - 紧跟 `publish_volumes` 的独立帧系统 `hierarchy::propagate_resolved_poses` 仅在存在 `Changed<Resolved<Pose>>` 或 `RemovedComponents<Resolved<Pose>>` 时重算受影响子树的 `WorldTransform`（恢复基础或应用派生姿态）。
   - 随后执行 `lod_cut`、`demand` 与渲染提取：`Application::cameras` 经由 `environment::render_params` 从 8 个后处理模块结果、`RenderQualitySettings` 及 `ViewLimits` 拼装出 `RenderCamera.post_process`；`extract_world_delta` 读取 `global_render_params` 及 `Resolved<C>` 增量。
5. **异常与回退收敛**：
   - 热更新编译或现有绑定兼容检查失败时保留上一有效 `VolumeGeneration` 并输出诊断；
   - 局部 Profile 未就绪时继承下层；
   - 单个后处理模块跨字段约束违例仅回退该模块对应字段对至默认值，不影响其余模块；
   - 单条绑定执行或目标组件校验失败仅撤销该实体的 `Resolved<C>` 回退基础值并记录诊断，不影响其他实体。

### 预估改动面

| 模块 / 目录 | 预计变化 |
| --- | --- |
| `engine/runtime/volume/` | 剥离具体业务字段与双 Pass 逻辑；拆分 `layout_generation` / `data_revision`；实现 `Copy` `Sample`、稀疏 Profile、单槽位求值、仿射分解、`Cache` scratch 复用与细粒度按组失效；移除 `light_scales` |
| `engine/runtime/binding/` | 引入类型擦除 `TargetRegistry`、`BindingTarget::default_sample_mode`、紧凑 `Graph`、缓存 `QueryState`、脏跳过与 `Resolved<C>` 原地写回；移除 `Light/Environment/Pose` 硬编码与 `builtins` 耦合 |
| `engine/runtime/environment/` & `engine/runtime/render/` | 拆分 `RenderQualitySettings`（7 字段）与 8 个模块化后处理 Definition/Slots；更新渲染提取拼装与 `ViewLimits`；移除 `world.post_process` 到 Volume 的旧基线桥接 |
| `engine/runtime/scene/` & `engine/runtime/application/` | 脏驱动 `Index::refresh`；`MountedFiles` 加 `mount_revision` 与反向哈希索引；注册 `Light`/`Environment`/`Pose` 绑定目标与 `LightProfile`；帧调度改为单遍 `publish_volumes` + 后置 `propagate_resolved_poses` |
| `engine/runtime/gameplay/` | 移除 `volume_light_scale`；`volume_query` 复用当帧只读缓存并走单槽位查询；验证切 Cell 后 `VolumeField<T>` 句柄稳定性 |
| `engine/tools/resource-build/` & `engine/tools/cli/` | 适配 `settings/render.toml` 仅保留画质字段并容错忽略旧氛围键；适配 8 个后处理模块注册与 Cook/校验；更新 `volume-system` 回归探针与自动化测试 |
| `engine/editor/`（Rust 服务 + React UI） | `RenderSettingsPanel` 精简为画质与渲染路径设置；`VolumePanel` / `Debugger` / `debug.rs` 适配 8 个后处理模块与单字段 Trace |
| 测试与基准 | 更新受拆分和删接口影响的单元/集成测试；建立可复现的 Release 前后性能对比基准并保留前后对照数据 |
| Wiki 目标 | 实施验证后更新 `docs/wiki/engine/volume-and-binding.md`、`docs/wiki/engine/ecs.md`、`docs/wiki/engine/architecture.md` |

## 验收

- **核心模块零业务耦合** → `engine/runtime/volume/` 与 `engine/runtime/binding/` 生产代码（不含测试）不再 import 或硬编码 `Light`、`LightKind`、`Environment`、`Pose`、`PostProcessSettings`、`GlobalRenderParams`、`Camera`、`hierarchy` 或 `light_scales`，且新增一个自定义 `BindingTarget` 组件无需修改 `volume/` 或 `binding/` 源码；通过静态符号检索与自定义 `BindingTarget` 集成测试验证。
- **后处理画质与 8 模块拆分及容错** → `settings/render.toml` 仅管控 7 项画质/管线字段，容错忽略旧工程残留氛围键不报错；8 个独立 Volume 后处理模块（共 65 字段）无重复无遗漏，单模块约束违例仅回退该模块对应字段对，`ao / ssr / motion_blur` 总开关关闭时对应模块外观不启用该效果，`ViewLimits`（Android / bypass / 正交 / 无深度）继续生效；通过字段全覆盖单测、旧 `render.toml` 容错解析测试与渲染帧提取测试验证。
- **单遍发布与太阳姿态一致** → `Volumes` 不再存在 `pose_index`、`pose_cache` 或双遍扫描；太阳 `Pose.rotation` 绑定在单遍发布后经后置层级系统同帧更新子节点、阴影与方向光方向，移除绑定同帧恢复基础姿态；通过太阳旋转与子节点同步测试及统计断言验证。
- **序列化隔离与基础值编辑联动** → 编辑态与运行态下，TOD 推进、天气过渡与空间权重变化均只写 `Resolved<C>`，保存/复制/撤销仅落盘基础组件 `C` 且不修改 Profile；编辑态或 Gameplay 直接修改基础 `Light.intensity`（替代原 `volume_light_scale`）在开启脏跳过优化下仍能同帧重算 `Resolved<Light>`；通过 `Record::capture` 序列化回归测试与 Gameplay 改基础亮度测试验证。
- **流送切 Cell 零全场景重绑** → 已挂载 1,000+ 绑定实体时，挂载或卸载携带局部 Profile（使用已有 Group 定义）的 Cell 后，`layout_generation` 不变，`stats.rebinds == 0`，已有 Gameplay `VolumeField<T>` 句柄持续有效，且跨 Cell 软引用在静止帧下无全量线性扫描；通过多 Cell 流送挂卸集成测试与 `VolumeStats` 断言验证。
- **热路径缓存与仿射求值正确性** → 1,000 盏初始亮度各异的 `World` 模式 `Override / Lerp` 灯仅产生常数级前缀与采样（而非千次击穿），且数值与逐灯独立基线求值误差不超过 `1e-5`；位于所有局部 Volume 外的 `Self` 采样点直接复用全局缓存不触发局部求值；仅给 `fog` 组挂 TOD 曲线时，其余 7 个静态后处理组在时钟推进帧保持缓存命中；通过数值对照单测与 `VolumeStats` 计数断言验证。
- **Release 前后性能对比达标** → 以同一 Release 基准套件（`opt-level=s`、LTO、`panic=abort`）对比基线提交 `de4f9de` 与改造后实测 `p50`：1,000 静止局部 Volume 帧耗由 `~1,205 µs` 降至 `< 100 µs`；10,000 静态 `World` 灯帧耗由 `~3,578 µs` 降至 `< 200 µs`；1,000 异初值 `World Override` 灯由 `~2,224 µs` 降至 `< 300 µs`；1,000 局部外 `Self` 灯由 `~1,682 µs` 降至 `< 350 µs`；开放世界典型 TOD 动画帧（100V + 200L + Sun + 2Cam）与 1,000 局部内 `Self` 灯较基线显著下降（目标 ≥ 3× 加速）且无任何功能回归；通过同口径前后 Release 基准对比报告、全量 `cargo test --workspace --release --locked` 及 `cargo clippy --workspace --all-targets --release --locked -- -D warnings` 验证。
