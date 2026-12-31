> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：实施 Agent 与审阅者

# 主线 2：动画运行时表现力、模块化姿态图与高级约束

## 目标

围绕中大型动作/射击/角色扮演游戏的生产需求，将 FalxEngine 角色动画运行时从“单状态机 + 单级基础约束 + 孤岛曲线”全面升级为对标 UE5 AnimGraph 核心能力的模块化运行时：支持子图与多状态机、表达力完整的状态过渡、Mesh-Space 瞄准偏移、多段与程序化 IK、多脊柱与多足运动适配、全功能蒙太奇与 3D 动态根运动 Warping、轻量弹簧骨次级动力学以及动画曲线驱动引擎属性。

## 决策基线

### 需求决策

- 本主线建立在主线 1 的统一 `.animgraph.json` V2 与 `FLXAGR02` 二进制协议之上，同步扩充 `falx-cli migrate-animation` 保证旧图无缝升级到 V2 Schema。
- 所有新增姿态节点、状态机规则、IK 求解器与蒙太奇能力均在纯 Rust `falx-runtime` 内实现，四端行为逐帧确定一致，不引入物理引擎或动捕数据库（布娃娃与 Motion Matching 明确不在范围内）。
- 保持逻辑推进（`advance`）与视觉姿态求值（`solve`）分离的核心架构不变；新增的 `SpringBone` 与曲线驱动必须遵守固定步稳定性，瞬移/重生通过 `reset_pose_history()` 一键清零惯性与弹簧状态。
- 四端验收门槛沿用主线 1 约定（主机/Wasm 测试与 Clippy `-D warnings`、WebGPU 与 DX12/Vulkan 演练验证）。

### 技术决策

- **统一 V2 姿态图与模块化**：移除历史隐式线性回退路径，`pose_graph` 成为唯一一等执行模型；解除 `Machine`、`Ik`、`Inertial`、`Gait`、`Ground` 单例限制（允许按实例 ID 维护各自运行时状态），新增 `SubGraph`（按 `AssetUid` 引用另一张动画图并映射输入/输出参数与姿态端口，编译期拒绝循环引用）、`CachedPose`（显式命名复用分支）、`BlendList`（按 `Int`/`Enum`/`Bool` 索引带淡入淡出平滑切换多路姿态）与 `AimOffset`（2D Mesh-Space 加法瞄准偏移）节点；节点上限放宽至 512。
- **状态机与同步升级**：
  - 过渡条件从扁平 AND 升级为递归布尔表达式树（`All` / `Any` / `Not`、参数与常量或双参数比较、以及 `RemainingTime`/`RemainingRatio` 剩余时长规则）；
  - 过渡混合支持曲线类型（`Linear` / `EaseInOut` / `Cubic` / `Hermite`）与直接触发 `Inertialize` 惯性过渡模式；
  - `Value::Trigger` 增加 `auto_reset: bool` 配置支持单步自动清零；循环态 `exit_phase` 改为按当前周期相位判定；非可抢占过渡结束当步允许立即评估后续转移；`Fade.frozen` 设置上限防内存无限增长；
  - 新增命名 `SyncGroup`（跨状态机与不同状态共享同步标记相位，支持同一周期内重复同名脚标如 4 步循环）。
- **蒙太奇与事件增强**：
  - 动作段 `ActionSegment` 增加 `looping: bool` 与 `next: Option<String>` 链接字段，支持标准 `Intro -> Loop -> Outro` 及分支段跳转；全段统一支持 `sections` 与段内平滑交叉混合；修正半权重遮罩下段间混合权重公式；
  - 区间通知在原有 `Begin`/`End` 之外提供 `NotifyStateTick` 语义（携带归一化进度 `progress ∈ [0, 1]` 与 `dt`）；`play` 接口支持单次播放速率倍率覆写。
- **IK、程序化覆写与 Mesh-Space 混合**：
  - `pose::blend` 新增 `MeshSpaceAdditive` 模式（在模型空间叠加旋转偏移再映射回局部空间，专供 `AimOffset` 与持枪瞄准）；
  - 两骨 `Limb` IK 增加可配置 `soft_limit`（软膝阻尼避免伸直弹跳）与可选最大微拉伸；新增多段 **FABRIK** 求解器（支持每关节锥形/铰链角限位与迭代收敛容差）；新增 **Twist 扭转骨分配**约束（沿父子链按权重平滑分摊轴向扭转）；新增 `ModifyBone` 姿态节点与 `Player::set_bone_override()` Gameplay 覆写接口（支持局部/模型空间替换或叠加）。
- **多脊柱/多足运动与 3D 动态 Motion Warping**：
  - `Gait` 支持有序脊柱骨链 `spines: Vec<(String, f32)>` 按权重分摊反向偏航补偿；`Gait` 与 `Ground` 解除 1–2 腿硬编码，支持 `1..=8` 条腿链（覆盖双足、四足、六足/八足虫兽）；
  - Motion Warping 解除单片段与仅显式曲线限制：支持 `motion_bone` 片段、支持 3D `XYZ` + 偏航（含翻越/攀爬高度适配）、支持多段多窗口、支持运行时动态刷新移动目标（`update_warp_target`）；根运动新增可选加权混合策略（在 BlendSpace 与过渡期间按权重插值水平位移与偏航，兼容保留赢者通吃模式）。
- **轻量次级动力学 (`SpringBone`)**：在姿态图中新增 `SpringBone` 节点（基于阻尼 Verlet / 弹簧-质点解算头发、披风、挂件骨链，支持重力、风场/角色加速度惯性、刚度、阻尼、最大偏角与轻量球/胶囊碰撞体防穿模，按固定步积分并在 `reset_pose_history()` 时复位）。
- **AnimCurves 引擎联动**：浮点曲线随姿态图 DAG 拓扑与分支权重/遮罩正确求值（修复独立 `samples` 旁路），通过可声明的 `CurveBinding` 将输出曲线值自动桥接至材质参数（配合 `DynamicMaterial`）、图内部浮点参数、IK 权重及（主线 5 的）Morph Target 权重，同时开放 Gameplay 零开销查询接口。

## 设计视图

### 功能设计

- **模块化战斗角色装配**：角色可将“下肢移动状态机”与“上肢武器持枪/换弹子图”解耦为独立 `.animgraph.json`，在主图通过 `SubGraph` 接入，并用 `AimOffset` 按俯仰/偏航角平滑叠加持枪瞄准，`BlendList` 按武器类型无缝切换待机与瞄准姿态。
- **蓄力/连招与精准翻越**：蒙太奇支持 `ChargeStart -> ChargeLoop -> Release` 蓄力循环及 `jump` 打断进入收招；攀爬/翻越/处决动作通过 3D 动态 Motion Warping 在空中和移动目标前精准落点，期间 `NotifyStateTick` 持续向玩法提供窗口进度。
- **自然肢体与次级动态**：跨步极限无膝盖弹直，长尾巴/触手/机械臂可用带限位 FABRIK 追踪目标，四足坐骑或六足虫兽启用多腿 `Gait`/`Ground` 贴合地形；角色头发、披风、背包挂件由 `SpringBone` 在跑停与转身时自然甩动且不穿身体胶囊。
- **曲线驱动视听表现**：美术在片段时间轴绘制 `emissive_pulse`、`ik_left_hand`、`footstep_gain` 等曲线，运行时按姿态图实际融合结果自动写入对应材质属性、IK 开关或供玩法读取。

### 技术设计

#### 整体方案

在 `falx_runtime::animation` 中将原扁平 `Program` 升级为支持多状态机槽位、子图依赖表与带实例状态槽的 `PosePlan` 虚拟机。每个有状态节点（`Machine`、`Inertial`、`Gait`、`Ground`、`SpringBone`、`BlendList`、`SubGraph`）在编译期分配确定性状态槽 ID，运行时在 `Player` 的连续状态数组中按 ID 索引，保持“不可变 `Arc<Bindings>` 共享 + 每角色独立轻量 `Player`”不退化。`SubGraph` 参与 `Program::assets()` 依赖收集与 `AssetLifecycleManager` 租约管理，保持热重载与流送原子性。

#### 关键结构

- **`Expr` 布尔条件树**：`All(Vec<Expr>)` | `Any(Vec<Expr>)` | `Not(Box<Expr>)` | `Compare { lhs: Operand, op: Op, rhs: Operand }`（`Operand` 支持参数、常量、`RemainingTime`、`RemainingRatio`）。
- **`PoseNodeKind` V2 扩展**：除既有节点外新增 `Machine { id }`、`SubGraph { graph: AssetUid, inputs, outputs }`、`CachedPose { name, input }`、`UseCachedPose { name }`、`BlendList { index_param, inputs, blend_time, curve }`、`AimOffset { x, y, samples, input, alpha }`、`Fabrik { input, chains }`、`Twist { input, rules }`、`ModifyBone { input, ops }`、`SpringBone { input, chains, colliders }`。
- **`CurveEvalTable` & `CurveBinding`**：随姿态图后序求值同步维护稀疏曲线累加表（按 `Blend` 权重、遮罩与加法语义精确混合），每帧在 `commit_palettes` 前由轻量 ECS 绑定系统把声明目标写入 `DynamicMaterial` / `Player` 参数 / Morph 权重缓存。

#### 实现流程

1. **图编译与子图链接**：Cook 与 `Program::compile` 解析主图及递归依赖的 `SubGraph`，检测跨图环路，为每个有状态节点分配状态槽，展开跨状态 `SyncGroup` 元数据与 `Expr` 字节码，输出 `FLXAGR02` 二进制计划。
2. **固定步推进 (`advance`)**：按实例槽推进所有活跃 `Machine`（含 `SubGraph` 内状态机）、`SyncGroup` 主从时钟与 `Timeline`（含循环段、NotifyState 进度、3D/动态 Motion Warping 与可选加权根运动合成）。
3. **姿态与曲线统一求值 (`solve_on`)**：逆向剪枝标记活跃节点 → 按后序执行姿态 DAG（`Machine`/`SubGraph`/`Blend`/`AimOffset`/`Slot`/`Inertial`/`Gait`/`Ground`/`Ik`/`Fabrik`/`Twist`/`ModifyBone`/`SpringBone`/`Output`）并同步求值曲线表 → 更新挂点与 `CurveBinding` 目标。

### 预估改动面

- **Schema 与图编译器**（`engine/runtime/animation/schema.rs`、`graph/`、`timeline/`、`fileloader/cooked.rs`、`tools/resource-build/animation_graph.rs`、`tools/cli/`）：V2 Schema、子图依赖注册/Cook、多机/表达式/同步组/新节点编译及 `migrate-animation` 升级规则。
- **姿态与约束求解器**（`engine/runtime/animation/pose*`、`constraints.rs`、`player/`）：Mesh-Space Additive、AimOffset、Soft-IK、FABRIK、Twist、`ModifyBone`、多脊柱/多足 `Gait`/`Ground`、3D 动态 Warping、`SpringBone` 与曲线表求值。
- **ECS 与 Gameplay 集成**（`engine/runtime/animation/character.rs`、`gameplay/api.rs`、`scene/streaming/demand.rs`）：子图级联租约、`CurveBinding` 驱动材质/参数、`NotifyStateTick` 暴露与 `set_bone_override`/`update_warp_target` 接口。
- **Wiki 更新目标**：`docs/wiki/engine/character-animation.md`。

## 验收

- 子图与多状态机复用 → 角色主图引用独立武器子图并并行运行下肢与上肢两个 `Machine`，热重载子图自动触发角色重绑，存在循环子图引用时 Cook 报错拒绝；通过运行时与 Cook 自动化测试验证。
- 状态机表达式、缓动与跨状态同步 → 复合 `Any`/`Not`/双参数条件与 `RemainingRatio` 准确触发；`EaseInOut`/`Inertialize` 过渡曲线与 `auto_reset` Trigger 按预期收敛；`Walk` 与 `CrouchWalk` 经同一 `SyncGroup` 切换时支撑脚相位连续无跳脚；通过 `graph` 单元测试验证。
- 蒙太奇中段循环与 NotifyStateTick → `Intro -> Loop -> Outro` 蓄力动作无限保持中段直至 `jump` 切入收招，区间通知每固定步输出单调 `progress ∈ [0, 1]` 且打断时必发 `End`；通过 `timeline` 单元测试验证。
- AimOffset、高级 IK 与程序化覆写 → Mesh-Space `AimOffset` 在角色转身与弯腰时枪口朝向保持水平稳定；Soft-IK 消除伸直突变；4 骨以上带角限位 FABRIK 收敛至误差阈值内且不超限位；Twist 骨平滑分摊前臂旋转；`ModifyBone` 与 `set_bone_override` 生效；通过 `pose/ik` 与 `player` 数值回归测试验证。
- 多脊柱/多足运动、3D 动态 Warping 与 SpringBone → 四足角色在斜坡上 4 脚独立接地与骨盆适配通过；3D Motion Warping 沿 XYZ+Yaw 精准抵达中途移动的目标点并支持 `motion_bone` 片段；`SpringBone` 链在急停/转身产生阻尼摆动、不穿透配置胶囊且 `reset_pose_history()` 后立刻归零；通过运动连续性回归与双端演练工程验证。
- AnimCurves 引擎联动 → 经 `PoseGraph` 遮罩与剪枝后的曲线值准确驱动 `DynamicMaterial` 参数与图内浮点参数，零权重分支曲线被正确剔除；通过运行时与渲染集成测试验证。
