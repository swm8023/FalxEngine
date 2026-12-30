# P1.5 统一姿态图验收

2026-12-30 在 `163a31d` 上续做。使用 [分工](dag.md) 中的三项并行工作和主会话的运行时、编辑器、样例集成。使用方法见[角色动画图与骨骼运行时](../../wiki/engine/character-animation.md#连接姿态图)。

## 样例连接

```mermaid
flowchart LR
  M["状态机 · Move / Walk"] -->|A| B["双输入混合 · upperWeight"]
  M --> S["上身槽 · Upper"]
  S --> I["头部瞄准 · Look"]
  I -->|B| B
  B --> F["全身槽 · Full"]
  F --> O["最终输出"]
```

双角色工程用 `node engine/tools/character-animation/project.mjs --scenario` 生成。省略 `--scenario` 可以验证旧图打开、生成默认连接和首次保存。所有节点共用一份编译计划，每个角色保留独立时钟、参数、临时姿态和事件。上图只需两份额外姿态缓存，普通线性连接无需额外姿态缓存。编译器允许一个状态机、一个最终输出、至多一个 IK、每个槽至多一次，每张图最多 128 个节点。

### 同帧对照

WebGPU 实际预览，`speed = 1`、`Fire`、0.25 秒。主片段为 Walk，状态路径保持 Grounded / Travel / Move。共实测 21 个权重值，步长 0.05，枪口高度严格递增。以下位置取自运行时 `sockets.Muzzle` 的模型空间平移分量，保留三位小数。

| upperWeight | 执行节点 | 上身槽与头部 IK | 枪口 X | 枪口 Y | 枪口 Z |
| --- | --- | --- | --- | --- | --- |
| 0 | 4 / 6 | 均跳过 | −0.310 | 0.476 | 0.381 |
| 0.5 | 6 / 6 | 均执行 | −0.310 | 0.902 | 0.803 |
| 1 | 6 / 6 | 均执行 | −0.310 | 1.508 | 0.852 |

三个对照点的移动相位、时间线采样及根运动相同。播放逻辑只在 `advance` 中推进。运行时另测了同一开火时刻把 IK 从动作槽之前移到之后，测试骨架的枪口从 (2.25, 0, 0) 变为 (1.25, 1, 0)。有意绕开动作槽不会阻止已经开始的动作派发事件。附加片段按主片段相位采样，不触发第二份事件和根运动。

## 回归结果

| 范围 | 结果 |
| --- | --- |
| Release Rust 联合回归 | 662 通过。构建库 58，动画资源 13，ECS 文档 10，CLI 45，编辑器 38，运行时 498。默认忽略 5，另行执行 2 个动画计时基准通过。 |
| 编译器与执行器 | 拓扑排序、扇出、静态错误、零权重、缓存复用、遮罩与加法、同步片段、单片段隔离、挂点补采和求解顺序都已覆盖。 |
| Cook 与工程服务 | V3 计划写入、完整性校验、V2 与无版本旧包兼容、缓存失效、拒绝降级伪装。样例与工程服务 11 项通过，Web、DX12、Vulkan、Android 资源包解压后图与依赖数据一致。 |
| 制作前端 | TypeScript 检查通过，工作台与姿态图共 19 项通过。覆盖重命名、旁路、重连、图布局、旧图撤销与只读保护。 |
| WebGPU | 正式 Web 构建后两项端到端通过。实测分支权重、开火、三段换弹中断、撞墙翻滚、双人独立播放。 |
| Windows | DX12、Vulkan 各实测一次断线、编译失败、撤销、端口拖接、保存及双角色 Play 回看。仅 Web 执行依赖游戏控制台的自动演练断言。 |
| 本机 Starfall | 主角接入显式状态机、双槽、IK 与输出，虫群保留默认链路。任务及动画共 25 项通过。本机独立工程未纳入版本库。 |

```powershell
cargo test --release --locked --no-fail-fast -p falx-runtime -p falx-build -p falx-editor -p falx-cli --lib --bin falx-cli --test animation --test ecs_document
cargo test --release --locked -p falx-runtime --lib animation:: -- --ignored --nocapture --test-threads 1
npm run editor:typecheck
node --test engine/tools/animation-pose-graph.test.mjs engine/tools/animation-workbench.test.mjs
node --test engine/tools/character-animation.test.mjs engine/tools/character-animation.browser.test.mjs
```

端到端测试需先构建当前 Release CLI 和 Web 编辑器，可将 `FALX_CLI` 设为该 CLI 的绝对路径。本机有服务占用默认 exe，验收使用新链接的 Release CLI 的独立副本。没有停止原有服务。Android 只核对资源包，按约定未重试设备安装。本轮范围是统一姿态图，不含 Motion Matching、跨骨架重定向或通用自定义节点脚本。
