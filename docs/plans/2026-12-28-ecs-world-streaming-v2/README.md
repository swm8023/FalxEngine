# ECS 世界流送 2.0 实施与集成

[批准稿](../../scope/2026-12-28-ecs-world-streaming-v2.md)规定功能、数据归属与验收。每个专项按同编号两条验收交付。各执行者在自己的计划内勾选完成项，给出提交、可复现命令、结果、未测条件和集成依赖。仅准备计划或单模块验证通过时，跨模块验收保持开放。

## 任务顺序

| 专项 | 接入条件 | 移交内容 |
|---|---|---|
| [A · Mesh 源定义与共享描述](plan-a-mesh.md) | 同步后基线 | 模型定义、槽位解析、共享描述与安装接口 |
| [B · 独立选档系统与动态规则表](plan-b-lod.md) | 同步后基线 | 规则注册与变更接口、选档意图与对照数据 |
| [C · 地图 Cook、产物索引与版本隔离](plan-c-cook.md) | 同步后基线 | 产物读写、版本解析、增量构建与 Play 接口 |
| [D · World 挂卸、游离和归回](plan-d-world.md) | A、B、C 合并并联测 | 完整挂卸、游离和归回入口 |
| [E · 资源需求、绑定和回收](plan-e-assets.md) | A、B、C 联测，确认 D 的消费与释放顺序 | 已提交绑定、生命周期、回收与证据 |
| [F · 编辑事务与独立 Play](plan-f-editor.md) | C 服务协议及 D 的结构命令可用 | 编辑事务、独立 Play、运行层级事件 |
| [G · Hierarchy 与 MeshRenderer Inspector](plan-g-ui.md) | F 的快照、投影与增量协议可用 | 层级与检查器、操作及请求证据 |
| [H · 城市基准与跨平台验收](plan-h-validation.md) | 前置专项集成后验证完整路线与工程 | 城市和真实工程报告、平台未测项 |

第一批只并行 A、B、C。集成依次接入三者，打通从真实源输入、构建、解码、重映射到选档的往返测试，再开放后续依赖。D、E、F 依据上下游接口推进，G 和 H 负责界面与端到端检查。共用文件按依赖顺序交接。集成负责跨模块调度、兼容调用迁移和最终回归，实测通过后按批准稿同步七篇 wiki。

## 第一批接口

| 所有者 | 边界 | 本批可独立验证的入口 |
|---|---|---|
| A | Mesh 源定义、导入、描述存储、MeshRenderer 持久化。只改 `cooked.rs` 的模型相关部分 | 从 `MeshRendererSpec` 与旧内联输入解析资产 UID、版本、平台、Bounds、稳定槽、几何、材料覆盖和选档默认值。输出可读的逻辑定义，几何不随定义驻留 |
| B | Lod 规则、窗口、选择、组意图。保持 `selection.rs` 的需求接口兼容 | 从 `Lod` 和生效参数投影计算规则，注册到 World，返回受生命周期保护的紧凑索引。规则只含数学输入，实际档位由绑定提交更新 |
| C | `world_format.rs`、分区、Cook、工程服务与导出。版本化二进制和局部表只在这一处定义 | 从 `Record`、`CellAsset` 及已解析描述输入编码，返回整份校验后的批量数据和局部表。旧缓存失效，旧源仍可读取 |

三个工作树都从同一提交创建。首批各自使用基线现有类型或显式参数做接入，避免提前依赖另一个分支的未合入符号。A 定义模型语义，B 定义规则语义，C 定义磁盘表达。局部索引仅用于该份文件，运行时槽号、指针、世代、租约和实际档位均不写入。集成时由 C 的一次解码结果调用 A、B 的注册接口，复用同一份可变组件数据。跨区修改公共调用者、Schedule 注册和兼容入口的最终移除由集成统一完成。提交前列清接口签名、仍在走兼容路径的调用点和未覆盖场景。

### 共同样例

一座塔使用稳定槽 10 和 20，默认分别为石材与玻璃。四档分别引用 G0 到 G3，绘制段对应的槽依次为 `[10, 20, 10]`、`[20, 10]`、`[10]`、`[10]`。LOD1 对槽 20 有单档例外。实例仅改槽 10 的共享值，清除后恢复石材。LOD2 不请求槽 20。每档另测缺槽、无效索引和旧文件空位。G0 到 G3 为测试中四个不同的几何 UID。

距离分界为 30、80、160 米，最大范围为 300 米。两份实例初始都距相机 120 米，倍率 1 选 LOD2，倍率 2 选 LOD1。超过最大范围两者都退出正常显示。A 比对各档几何、槽与来源，B 验证规则共享、倍率、窗口和撤销，C 验证从入口和一个 Cell 获得完整选档输入。再用两个 Cell 验证局部编号不同、共享定义复用和卸载后的有效性。最终联测必须走真实接口。

## 同步后基线

集成提交 `44d94df` 包含 ECS 分支 `f715a8f`、批准稿 `e27f417` 和主线 `5d2d6c2`。合并保留了烘焙光遮挡组件、光照混合限制、前后帧动画时间、阴影清除预热及 ECS 性能计时。

每个任务从自己的 Git 工作树根目录执行验证，使用 Cargo 默认的 `target/`。例如 A 使用 `.worktree/ecs-world-streaming-v2-a-mesh/target/`，集成使用 `.worktree/ecs-world-streaming-v2/target/`。同一工作树内合并或串行执行构建，避免相互等待构建目录锁。不同工作树可并行编译，首次各自构建依赖。临时验证文件只放在各自的 `build/verification/<task>/`。

在任务的 PowerShell 进程中清除继承的输出路径覆盖，再运行验证。保持系统和用户级环境配置不变。

```powershell
$env:CARGO_TARGET_DIR = $null
$env:CARGO_BUILD_TARGET_DIR = $null
$env:CARGO_BUILD_BUILD_DIR = $null
$env:FALX_TEST_TARGET_DIR = $null
cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor --features falx-runtime/pc-vulkan --lib --quiet
cargo check --release --locked -p falx-cli --all-targets
cargo test --release --locked -p falx-runtime --test city_roam -- --test-threads=1
$env:FALX_CITY_FULL='0'
$env:FALX_CITY_HEAP='0'
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact spatial::compare --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_progress --test-threads=1
```

库测试 457 项通过，CLI 编译检查通过。城市默认 4 项与另外 3 项单独运行的测试通过。`spatial::compare` 使用缩短的路线与驻留对照。`city_hlod_ecs` 使用原百万建筑模拟路线，关闭渲染提取，预热 10 帧后记录 1158 帧完整覆盖，活动车辆峰值 8448。`city_hlod_progress` 独立逐帧校验所需资源集合。

| 模拟阶段 | 中位数 ms | P95 ms | 最大 ms |
|---|---:|---:|---:|
| 静止 | 0.402 | 0.611 | 0.701 |
| 边界 | 2.417 | 4.748 | 7.718 |
| 高速 | 3.432 | 16.358 | 21.032 |
| 瞬移 | 2.139 | 3.392 | 34.754 |

以上是合并基线的单轮观测。高速阶段活动车数中位数为 128，静止时为 7680，比较变更需同时核对负载。H 仍需重复测量并覆盖真实地图构建、冷读、内存、GPU 呈现、平台与工程回归。
