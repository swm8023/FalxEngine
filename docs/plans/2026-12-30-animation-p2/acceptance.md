# P2.0 运动连续性、接触和目标适配验收

基线为 `14edf53`，2026-12-30 在 Windows 工作树验证。[P2 路线与后续顺序](brief.md) · [九个并行任务](dag.md) · [制作和调用方法](../../wiki/engine/character-animation.md#步态脚锁和目标根运动)。

## 复现

```powershell
$project = node engine/tools/character-animation/project.mjs --locomotion
.\restart_editor.ps1 -Project $project
```

在仓库根目录执行。加 `-Web` 进入 Web 编辑器。工程是 `build/verification/animation-p2/T09/` 的独立副本，可重复生成。打开 `assets/animations/locomotion.animgraph.json` 的姿态图。运行场景时，A 走平地，B 跨越 6 厘米台阶。自动演练每 7 秒循环，按 1 或 2 接管角色，按住 G 暂时恢复原步幅和朝向。

```mermaid
flowchart LR
  M["状态机"] -->|A| B["混合 upperWeight"]
  M --> S["上身槽 Upper"] --> I["瞄准 IK"] -->|B| B
  B --> F["全身槽 Full"] --> T["惯性 0.16 秒"]
  T --> G["步幅和朝向"] --> H["脚锁与骨盆"] --> O["输出"]
```

运行时和预览共用编译后的九个节点，实际需要两个额外姿态缓存。每个角色单独持有惯性、接触和诊断历史。补采事件挂点时从步前快照推进独立实例，主姿态和事件队列不重复前进。目标运动在动作时钟上执行，视觉配额不影响根运动的仲裁。

## 可观察结果

- WebGPU 预览固定 `speed=1`，使用 `stride=0.92`、`yaw=0.35`。从 0.125 秒跳到 0.625 秒再返回，完整快照相等。0.125 秒锁定双脚，骨盆修正约 3.05 毫米。仅调整步态时，动作采样和根位移意图保持一致。
- 额外采集 0.20 至 1.15 秒的直行和斜向迈步两组，每组 20 帧。直行用 1 倍步幅、零偏航，斜向用 1.08 倍步幅、0.35 弧度偏航。两列都启用接地和惯性。离线验收页支持暂停、逐帧拖动、姿态图和 Play 画面放大，在 1280 和 390 像素宽度检查通过。
- Web Play 中 A 的换弹被翻滚打断。一次实测第 108 步的平面意图为 39 毫米，实际沿墙移动 6 毫米，提前开火被拒绝，恢复期允许开火。B 独立完成换弹、开火和目标翻滚。直线翻滚的旧演练仍验证撞墙位移归零。
- Windows DX12 与 Vulkan 分别完成从旧图插入三个节点、修改步幅、保存、Play、选择第二个角色、查看运动质量和逐步回看。另用完整台阶工程在每个后端各读到 B 的 87 份不同固定步快照，其中各有 8 份处于翻滚状态。两端都观察到双脚锁定和骨盆高度变化，翻滚中均存在控制器接受非零目标偏航的步。这些记录按检查器刷新频率采集。

## Starfall 本机对照

使用本机 Pioneer 模型和任务地形。以相同装备分别运行原 Pilot 求解路径和带 90 毫秒惯性、双脚锁定与骨盆适配的 Hero 路径。60 Hz 下输入 74 步，前 24 步施加低于移动阈值的根漂移，随后起跑、开火和停步。表中数值限于该输入。队友、展厅与虫群保持原路径。

| 指标 | 原路径 | P2 主角 |
| --- | ---: | ---: |
| 前 24 步两脚在水平面内的累计移动 | 69.025 mm | 0.050 mm |
| 起步帧捕获关节最大局部转角 | 11.929° | 3.070° |
| 握把最大偏差 | 1.2992 mm | 1.2991 mm |
| 开火事件 / 脚步事件 | 1 / 2 | 1 / 2 |

P2 路径前 24 步都锁定双脚。对照用累计距离，检查器 `slip` 则取两次相邻求解间持续锁定的单脚最大水平位移。独立本机工程的 28 项回归全部通过。模型、玩法文件和实拍素材未进入仓库。

## 验证范围

| 验证 | 结果 |
| --- | --- |
| Release 运行时、资源构建、编辑器、CLI 及动画与 ECS 文档集成测试 | 703 通过，5 项显式忽略。另行运行其中的两项动画性能测试，均通过 |
| 编辑器 TypeScript、四组 Node 测试 | 类型检查通过，41 项通过。覆盖姿态编辑、双信使生成和四端包 |
| 浏览器与桌面实际运行 | Web 3 项通过。DX12、Vulkan 各完成桌面共用用例，另行执行完整台阶工程 |
| 计划和旧包 | V4 保存运动节点。老包读取、V2 和 V3 校验、降级伪装及篡改拒绝通过 |
| 四端资源 | Web、DX12、Vulkan、Android 打包后，动画图及骨架和片段依赖解压后逐字节一致 |
| 格式与文档 | 修改文件通过差异检查。除 `cooked.rs` 已存在的格式差异外，相关 Rust 文件通过 rustfmt。该文件格式差异与基线相同。工作票和 Wiki 结构校验通过 |

```powershell
cargo test --release --locked --no-fail-fast -p falx-runtime -p falx-build -p falx-editor -p falx-cli --lib --bin falx-cli --test animation --test ecs_document
npm run editor:typecheck
node --test engine/tools/animation-pose-graph.test.mjs engine/tools/animation-workbench.test.mjs engine/tools/animation-locomotion.test.mjs engine/tools/character-animation.test.mjs
node --test engine/tools/character-animation.browser.test.mjs
```

Web 和 Windows 均通过 Release CLI 构建。默认主机 CLI 被本机服务占用，本次通过 `FALX_CLI` 指向同次链接产物的独立副本。生成 Web 编辑器与测试玩法模块时需使用匹配的宿主。Windows 编辑器和工程服务的共享运行库也应一致。Android 此轮仅验证资源，未安装或测量实机。

原有场景基准使用每人 50 骨、双视图，预热 24 帧后采 180 帧。100 人全部求解时 ECS 推进与求解 P50 / P95 / P99 分别是 477.8 / 516.0 / 686.6 微秒。该基准使用现有合成角色与模拟上传，不代表全员开启 P2 节点或 GPU 的成本。

## 边界与下一步

- 历史预览按 60 Hz 从起点重建，限 10 秒和平面地面。真实碰撞和台阶在 Play 检查。脚锁保持在根的父空间，横向移动平台还需要独立支撑物追踪。
- 目标适配只支持带显式根运动键的正向单片段非循环动作，调整平移 XZ 和连续偏航，原高度曲线保留。中断、跳段、失去根运动所有权会终止适配。
- P2.1 先建立两种身材的同动作对照，做 IK Rig 映射与离线重定向，再扩展多段 IK、瞄准偏移、过渡曲线和子图。P2.2 用真实角色测量配额、LOD、姿态共享和并行化收益。Motion Matching 留在 P3。
