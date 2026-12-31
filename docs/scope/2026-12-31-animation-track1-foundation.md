> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：实施 Agent 与审阅者

# 主线 1：动画渲染、加载底盘、高刷插值与语义止血

## 目标

面向所有使用角色骨骼动画的场景、编辑器与四端发布包，根治当前动画系统在二进制加载、GPU 蒙皮调度、AlphaClip/WPO 速度场、高刷渲染连续性及运行期局部逻辑中的高优先级缺陷，为后续主线 2/3/4/5 建立高性能、零暗债的共享底盘。

## 决策基线

### 需求决策

- 本主线仅解决渲染/加载性能暗债、高刷渲染连续性与既有逻辑语义缺陷，不引入主线 2 的新图节点或主线 3 的关键帧压缩与多线程求值。
- 允许破坏性升级动画图 Cook 二进制格式（`FLXAGR02`）与图源结构，同步提供一次性 CLI 迁移工具 `falx-cli migrate-animation` 升级既有 `.animgraph.json` 工程；迁移工具必须支持幂等运行与仅针对指定目录执行，不修改未授权的本机私有目录。
- 固定 60 Hz 模拟步进的确定性玩法语义保持不变（事件、取消窗、根运动裁决仍运行在 60 Hz 固定步上），但高刷新率显示（如 90/120/144/240 Hz）下角色根变换与骨骼姿态必须平滑插值，无 60 Hz 阶梯顿挫。
- 四端验收门槛：主机 Release 测试与 Clippy（`-D warnings`）、`wasm32` Clippy、前端 `typecheck`、WebGPU 与 Windows DX12/Vulkan 自动化回归及 100 人性能对照；Android 端以最终总验的 APK 构建/签名/16 KiB 对齐与四端 `.fpak` 一致性收口，不要求真机安装。

### 技术决策

- **`FLXAGR02` 紧凑二进制协议**：废弃运行期对 `FLXAGR01` UTF-8 JSON 的双次反序列化与加载期全量重编 `Program::compile`；Cook 产出小端紧凑二进制 `FLXAGR02`（魔数 + 格式版本 + 内容校验和 + 编译后的扁平执行表与可选调试元数据），运行期直接校验版本与校验和后零重编反序列化；保留显式校验命令在开发/测试期核对编译等价性。
- **可见性前置与蒙皮 Pass 合批**：在 RenderGraph 中以 `SkinBounds` 凸包包围盒先行完成主视图/阴影/平面反射可见性筛选，仅对至少在一处可见且姿态版本有更新（或历史缓冲无效）的蒙皮任务提交 GPU 蒙皮；将同帧多个蒙皮任务合并入单一共享 Compute Pass 与合并调色板存储缓冲，消除每角色独立 `begin_compute_pass` 与独立 `upload_buffer` 开销。
- **非回退蒙皮材质速度场**：扩展合成着色器 `velocity` 通道顶点契约，对启用的 AlphaClip / WPO / PDO 蒙皮材质注入 `@location(8) prev_position` 并绑定 Slot 2 `prev_vertex_buffer`，使骨骼变形速度进入 TAA、Motion Blur 与 SSR。
- **高刷插值所有权**：由 `AnimationClock` 暴露归一化步间插值系数 `render_alpha`（`remainder * 60` 钳制至 `[0, 1]`）；仅在渲染提取/提交阶段对已记录的上一固定步与当前固定步根 `Pose` 及骨骼局部姿态做插值，绝不回写污染 ECS 固定步逻辑状态；瞬移、热重载、首帧绑定与 `drive()` 接管态自动跳过插值直接落位。
- **语义与分配定点治理**：修复 `Player::curve()` 非加法覆盖槽缺失曲线时未衰减基值的穿透问题；为 `Ground` 世界态脚锁增加可配置锁入/解锁平滑窗（默认 45 ms）消除二值弹跳；在 `Inertia` 中改为按真实跨步时间处理降频角色，避免累计 `dt >= duration` 时静默丢失惯性；地面法线变换改用模型矩阵逆转置；`event_origin` 仅在确实触发带 `socket` 事件时按需生成，且 `commit_palettes` 原地更新已有 `SkinPose` 组件，消除每步热路径堆分配与 ECS 结构命令抖动。

## 设计视图

### 功能设计

- **一次性 CLI 迁移**：`falx-cli migrate-animation <project-or-file> [--dry-run]` 扫描并升级旧版 `.animgraph.json`（补全显式默认 `pose_graph`、规范化字段、校验编译通过），以原子替换写盘并输出迁移摘要；重复执行不产生冗余 diff。
- **高刷平滑显示**：在 120 Hz / 144 Hz 或低帧率补帧下，角色移动与骨骼动画在相邻 60 Hz 固定步之间平滑插值，相机高速跟随不出现角色抖动；发生瞬移、`reset_pose_history()` 或 `drive()` 手动驱动时立刻对齐无拖影。
- **稳定接触与曲线行为**：角色在台阶边缘释放脚锁时脚踝与骨盆在平滑窗内过渡而非瞬跳；降频 `stride > 1` 角色切换状态仍可见平滑惯性衰减；非均匀缩放角色踩斜坡脚掌法线准确贴地；播放未声明同名曲线的全覆盖上身/全身动作时，底层曲线按槽权重正确衰减。
- **高效 GPU 蒙皮**：镜头外与阴影外角色不再产生 GPU 蒙皮调度和调色板上传；可见 100 人场景下 Compute Pass 数从 100 降为 1（或按材质/布局分批的极小常数）；镂空头发、披风及 WPO 蒙皮材质在 TAA 与运动模糊下无鬼影。

### 技术设计

#### 整体方案

本主线横跨构建器/序列化层（`falx-build`、`cooked.rs`、`falx-cli`）、运行时角色调度与运动解算层（`animation/character.rs`、`player/`）、着色器合成层（`falx-shader-build`）和渲染管线层（`render/skinning.rs`、`render/view/`、`render/graph/`）。核心原则是不改变 `Program` 与 `Player` 的逻辑语义边界，仅将序列化格式从 JSON+重编切换为二进制直读，把蒙皮从“无条件逐件单独 Pass”重构为“剔除后合批单 Pass”，并在固定步模拟与渲染提交之间插入只读渲染插值视图。

#### 关键结构

- **`FLXAGR02` 二进制布局**：8 字节魔数 `b"FLXAGR02"` + `u32` 版本号 + `u64` 载荷哈希 + 紧凑小端编码的编译执行表（参数表、状态与组表、Delaunay 三角与凸包、动作计划、后序 `pose_plan`、IK/Socket/Mask 定义）；开发期元信息按需携带，运行期零 `serde_json` 与零 `Program::compile` 调用。
- **`BatchedSkinning` 调度缓冲**：帧级单一合并调色板存储缓冲 + 逐任务元数据表（顶点偏移/顶点数/权重步长/调色板基址/输出槽），单 Compute Pass 按任务分派或合批执行，配合 `SkinCache` 的 `solved_epoch` 跳过未变姿态的重复变形。
- **`RenderPoseHistory`（每实体轻量插值状态）**：保存在 `RuntimeAnimator` 内部，记录 `prev_root`、`curr_root`、`prev_local`、`curr_local` 与 `continuous` 标记；在固定步推进时滚动，在渲染提取前按 `AnimationClock::render_alpha()` 计算插值后姿态与调色板，不修改 `Player::locals()` 固定步基准。

#### 实现流程

1. **离线与加载流**：`falx-cli migrate-animation` 迁移旧图源 → `falx-build` 编译 `Program` 并写出 `FLXAGR02`（同时更新缓存键）→ 运行时 `AssetStore` 校验魔数/版本/哈希后直接解码为 `Program`。
2. **模拟与高刷插值流**：`step_characters` 推进 0..8 个 60 Hz 固定步 → 每步前保存 `prev_root`/`prev_local`（瞬移/热重载置 `continuous = false`）→ 步内按需执行平滑锁脚、逆转置法线与降频感知惯性 → 仅在检测到 `needs_socket` 时基于步前轻量快照补采事件挂点 → `commit_palettes` 按 `render_alpha` 计算当前显示帧姿态并原地刷新 `SkinPose` 与 `MeshBinding.1`。
3. **剔除与合批蒙皮流**：各视图先基于 `SkinBounds::posed` 执行主视图/阴影/平面反射剔除并收集可见蒙皮句柄集合 → `SkinFrame::schedule` 过滤未可见与姿态未变更且历史有效的任务 → 将剩余任务调色板一次拼装上传至共享缓冲，提交合批 Compute Pass → AlphaClip/WPO/PDO 蒙皮材质在合成 `velocity` Pass 中绑定 Slot 2 `prev_vertex_buffer` → `queue().submit` 成功后 `SkinCache::commit` 推进历史。

### 预估改动面

- **序列化与 CLI 模块**（`engine/runtime/fileloader/`、`engine/tools/resource-build/`、`engine/tools/cli/`）：`FLXAGR02` 编解码、缓存键升级、`migrate-animation` 子命令与回归测试。
- **角色动画运行时模块**（`engine/runtime/animation/`）：`AnimationClock::render_alpha`、高刷插值、`Player::curve()` 修复、`Ground` 平滑锁脚、`Inertia` 降频兼容、地面法线逆转置、事件探针零热拷贝与 `commit_palettes` 原地更新。
- **渲染与着色器合成模块**（`engine/runtime/render/skinning*`、`engine/runtime/render/view/`、`engine/runtime/render/shader/`、`engine/tools/shader-build/`、`engine/assets/shaders/system/`）：剔除前置、合批蒙皮 Compute Pass、静止跳过与合成 `velocity` Pass 的 `prev_position` 注入。
- **Wiki 更新目标**：与后续主线统一收口更新 `docs/wiki/engine/character-animation.md` 与 `docs/wiki/engine/asset-loading.md`。

## 验收

- `FLXAGR02` 加载性能与完整性 → 动画图加载阶段零 `Program::compile` 调用且篡改载荷/版本号不匹配时报错拒绝；通过 `falx-runtime` 与 `falx-build` 单元测试验证解码耗时与防篡改断言。
- CLI 迁移工具幂等性与可用性 → 旧版 v1–v4 `.animgraph.json` 经 `falx-cli migrate-animation` 转换后通过全量编译校验，二次执行零文件变更，本机样例临时副本迁移后可正常 Cook；通过 CLI 自动化测试与临时副本迁移验证。
- 视锥外剔除与合批 GPU 蒙皮 → 相机背对全部蒙皮角色时 `SkinningStats::dispatches == 0`；100 人同屏可见场景下 Compute Pass 数量从 100 降为常量级且静止/未重算帧不重复提交变形，100 人 GPU 蒙皮耗时显著低于基线；通过渲染单元测试与 DX12/Vulkan/WebGPU 100 人性能脚本验证。
- AlphaClip / WPO 蒙皮材质速度场 → 带 AlphaClip 与 WPO 的蒙皮角色运动时速度缓冲输出连续非零像素速度，TAA 模式下无拖影断层；通过着色器合成测试（WGSL/DXIL/SPIR-V）与渲染管线回归测试验证。
- 60 Hz → 高刷渲染插值 → 以 120 Hz / 144 Hz 步长驱动 `SimulationTime` 时，相邻非固定步帧的根位置与骨骼调色板呈单调平滑插值，发生瞬移或 `drive()` 时无历史插值拖尾；通过 `falx-runtime` 固定步与高刷单测验证。
- 语义修复回归 → `Player::curve()` 在覆盖槽缺失曲线时按 `1 - weight` 正确衰减；`Ground` 世界态锁脚/解锁在平滑窗内连续过渡无阶跃；`stride > 1` 降频角色切换状态仍触发惯性平滑；非均匀缩放下脚掌法线贴合斜坡；无事件固定步零 `Player` 重建与 `commit_palettes` 零重复组件插入；通过 `falx-runtime` 专项单测与主机/Wasm Clippy `-D warnings` 全绿验证。
