# Volume 系统与 ECS 参数绑定实施图

[已批准规格](../../scope/2026-12-30-volume-system.md) · [任务状态](tasks.json) · `volume-system`

每项使用独立工作树，从派发时的整合提交建立分支。下图按最早可启动的波次排列，实际由各项前置条件决定。同一波内无相互依赖，先达到条件的任务可先行。运行状态由父会话维护。

```mermaid
flowchart TD
  T01["T01: 参数定义、TOD 与天气求值 [done]"]
  T02["T02: 场景形状、Anchor 与实例软引用 [done]"]
  T03["T03: 原生字段访问器与 Light 绑定 [done]"]
  T04["T04: Profile 资产、预取和版本切换 [done]"]
  T05["T05: 后处理与世界参数基线 [done]"]
  T06["T06: ECS 帧调度、流送重绑与派生姿态 [done]"]
  T07["T07: 场景 Cook、分区和发布校验 [done]"]
  T08["T08: Gameplay 注册、查询与覆盖 [done]"]
  T09["T09: 多视口后处理与灯光提取 [done]"]
  T10["T10: 双编辑器服务和共享命令 [done]"]
  T11["T11: Profile 编辑、时间轴与调试器 [done]"]
  T12["T12: 拖放绑定、Inspector 与空间预览 [done]"]
  T13["T13: 场景、双编辑器与多平台回归 [done]"]
  T01 --> T03
  T02 --> T03
  T01 --> T04
  T02 --> T04
  T01 --> T05
  T03 --> T06
  T04 --> T06
  T05 --> T06
  T03 --> T07
  T04 --> T07
  T05 --> T07
  T06 --> T08
  T07 --> T08
  T06 --> T09
  T08 --> T10
  T09 --> T10
  T10 --> T11
  T10 --> T12
  T11 --> T13
  T12 --> T13
```

## 波次

| 波次 | 分工 | 合入时核对 |
| --- | --- | --- |
| 1 | [T01 参数与插值](T01.md) · [T02 形状与地址](T02.md) | 两个独立接口能表达稀疏值和稳定的采样点 |
| 2 | [T03 类型化绑定](T03.md) · [T04 资产](T04.md) · [T05 渲染参数](T05.md) | 统一类型、资产世代和 72 项后处理字段 |
| 3 | [T06 世界帧](T06.md) · [T07 Cook 与分区](T07.md) | 挂卸、采样、派生和打包使用相同的地址、作用范围与字段规则 |
| 4 | [T08 Gameplay](T08.md) · [T09 渲染消费](T09.md) | 玩法读上一次发布，视图取本帧结果，临时覆盖可释放 |
| 5 | [T10 编辑器桥接](T10.md) | Web 与桌面共享命令、事务、预览和追踪 |
| 6 | [T11 资产与时间](T11.md) · [T12 场景与拖放](T12.md) | 统一用户工作流，编辑状态和 Play 隔离 |
| 7 | [T13 端到端回归](T13.md) | 双编辑器、旧场景、Windows、Web、Android 的真实验收记录 |

## 接口交接

- 仓库已将样例移出版本控制并重写历史。`tasks.json` 中的 `baseCommit` 和 `commit` 按当前提交链核对，`workerCommit` 保留原会话交回时的编号。早期票面中的 `6f54fc087e7c` 对应本页链接的已批准规格。
- 本机 `examples/` 只作只读输入，使用前检查工程是否存在。验证使用 `build/verification/volume-system/` 内的副本，任何工作树清理都要保留本机样例。不得通过 Git 或 Git LFS 提交样例。
- 前两波合入后，整合分支统一了原生类型入口 `VolumeRegistry::builtins()` 与线性 RGB 语义。每个源场景可选一份 `falx.environment_settings`，记录初始时刻和天气。运行中的时钟和天气由 World 管理。第三波从该提交派发，派发前 Release 联合回归 126 项通过。
- T01 拥有稳定类型、字段、轨道、分支合成和时间状态。T02 拥有独立的实体软地址、形状及世界距离，使用现有 AssetUid。T03 负责目标访问器、绑定声明及执行，集中和对象侧都使用 T02 地址。T04 只认类型数据和 UID，按版本交付就绪的编译表。T05 提供基线和最终约束。
- T06 在 commit_cells 之后接入所有权与失效，先姿态再其余消费者。T07 只在构建链和资源格式工作，检查源图和分区。T08 和 T09 使用相同的 World 快照与覆盖规则。
- T10 统一服务及前端公共接口。T11 管工作台接入、资产和时间面板。T12 管两类层级、检查器及视口工具。T13 仅新增或扩展可重复验证，不修改正式样例和产品实现。公共接口变化由父会话协调原票处理。

## 规格验收对照

| 规格验收 | 实现与取证 |
| --- | --- |
| 三种参数定义 | T01、T03、T04、T08、T10、T11、T13 |
| 字段身份与稀疏性 | T01、T04、T07、T11、T13 |
| TOD 和天气 | T01、T04、T06、T11 |
| 分支继承 | T01、T06、T11、T13 |
| 空间形状和顺序 | T02、T06、T07、T12 |
| Anchor 和隔离 | T02、T06、T09、T10、T12、T13 |
| 类型化绑定 | T03、T07、T08、T12 |
| 灯光与姿态 | T03、T06、T08、T09、T13 |
| 独立挂卸 | T02、T04、T06、T07 |
| 流送边界与缓存 | T02、T04、T06、T07、T11 |
| 后处理与旧项目 | T05、T06、T08、T09、T13 |
| 编辑与发布 | T04、T07、T08、T10、T11、T12、T13 |

## 总体验证

父会话逐项核对提交、改动边界和实测结果后合入。全部任务验收且子工作树已清理，再在整合工作树无并发写入时复跑下列检查，核对实机记录和未执行项。只在当前工作树使用 Release 缓存。临时验证仅限 `build/verification/volume-system/`。

```powershell
cargo test --release --locked --workspace
cargo test --release --locked -p falx-runtime --no-default-features --lib volume
cargo check --release --locked --target wasm32-unknown-unknown -p falx-web -p falx-editor
npm run editor:typecheck
npm run editor:build
node --test engine/editor/ui/src/core/volumeAuthoring.test.mjs engine/editor/ui/src/core/volumeScene.test.mjs
node --test engine/tools/volume-system.test.mjs engine/tools/post-processing.test.mjs
git diff --check
```

## 最终验收 · 2026-12-30

T01 至 T13 已逐项核验并合入 `volume-system`，子工作树均已注销。`tasks.json` 的 `baseCommit` 与 `commit` 对应最终变基后的历史，`workerCommit` 留作子会话交付记录。整合基线为 `7202523`，整合修复为 `6e3bac4`，使用与架构说明见 [Volume 与 ECS 参数绑定](../../wiki/engine/volume-and-binding.md)。

- 新版场景通过 v8 列安装 Volume、形状、Profile 引用、Listener、绑定和环境设置。旋转目标使用 `Pose`，沿用 `falx.transform` 的持久化键。保存和 Cook 分别校验文件内硬引用，软引用可以跨 Cell。
- 后处理基线与 Profile 编辑共用地图撤销顺序。滑杆拖动、撤销重做、旁路时保存和项目文件还原均通过。无效热更新保留上一版可用资产。
- 私有样例仅用本地副本验证。已移除早期测试用的姿态和光照格式转换，四份样例的 Web Cook 通过。按用户决定跳过 Android 的两项真机启动，保留本地与云端 APK 导出和能力模拟。

| 检查 | 整合工作树结果 |
| --- | --- |
| 全工作区 Release | 1,056 通过，0 失败，32 项按测试标记忽略 |
| 运行时关闭默认功能 | 67 个 Volume 测试通过 |
| Wasm、编辑器 | Web 与编辑器 Wasm 检查、类型检查、Release 构建及 27 个前端单测通过 |
| 双编辑器、发布和后处理 | 65 项中 63 通过，0 失败，2 项按约定跳过 |
| 旧项目画面 | 四个镜位各 72 个字段保持一致，RGB 平均绝对误差最大为 0.1408/255，运镜焦距 4 → 2.1602 → 4 |
| 天气、空间与视口 | 五处雾密度依次为 0.006、0.0075、0.009、0.0055、0.002，绝对误差小于 1e-6。双视口分别为 0.002 和 0.006，Anchor 路径 18/1 → 19/1 → 18/1 |
| 运行时读值 | Web 和 Windows DX12 的本地及回环云包共四次启动，三种来源倍率均为 0.6。两灯 60/120 → 30/120 → 60/120，临时镜头释放后焦距恢复到雨天值 12 |
| 跨端资源 | Web、Windows 和 Android 的五个 Volume 资源哈希与依赖记录一致。Android 两种 ARM64 APK 的独立包名通过校验，模拟降级关闭雾并保留密度 0.01 |
