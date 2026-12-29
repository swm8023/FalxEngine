# 角色动画第一阶段验收

记录这次在 Windows 工作树执行的验证。功能与责任划分见[实施清单](README.md)，样例生成与操作见[角色动画图与骨骼运行时](../../wiki/engine/character-animation.md)。

## 构建与回归

所有 Rust 编译均通过 Release 入口，复用同一工作树的 `target/`。两个常规 CLI 路径均有服务占用。Windows 拒绝覆盖其中正在运行的文件，本次从 `target/release/deps/falx_cli.exe` 取出刚链接的产物，在 `build/verification/animation-p1/` 中运行，未停止用户的工程服务。

| 范围 | 结果与证据 |
| --- | --- |
| Rust 联测 | `falx-runtime`、`falx-build`、`falx-editor`、`falx-cli` 联测 612 通过、4 个默认忽略。另行执行动画 CPU 矩阵与 DX12 蒙皮计算着色器测试，均通过。没有运行重写示例工程和无关的 LOD 数值基准。 |
| 运行时复测 | 增加热换图令牌、脚底丢失接触和瞄准后双手同时握持用例后，单独运行 `falx-runtime --lib`，445 通过、2 个默认忽略。该组特性与联测不同，不叠加计数。 |
| 导入和旧资产 | `Pioneer-Lite-Action.glb` 含 187 段动作、64 段 Walk 和 4 个网格。检查 50 关节调色板、原地和带位移动作。修复同名父子节点与单条越界轨道阻断工程加载后，资源构建 58 项、动作集成 7 项、ECS 文档 10 项及 Pioneer、损坏骨架两项浏览器回归均通过。纯动作源在导入时拒绝无效节点。含网格的源文件在读取或 Cook 对应无效片段时报错。 |
| 工程和创作 | 主机和 Wasm Release 检查、`npm run editor:typecheck`、工作台、双角色工程和真实 Web Play 共 13 项 Node 测试通过。导入、编辑历史、保存失败保留草稿、打包依赖和双端回读已覆盖。 |
| 实际编辑器 | Edge WebGPU、Windows WebView2 DX12 与 Vulkan 均在独立工程中打开 locomotion，检查 Walk 与 Fire 同时出现，步行速率改为 1.2 并保存，进入 Play 检视两个角色，暂停回看并退出。矮视口曾遮挡控件，限制面板高度后复测通过。Web 另注入 160 毫秒延迟和首次 HTTP 503，重试成功。 |
| 资源与历史 | 同版共享绑定、独立调色板、部件重映射、依赖晚到、卸载后引用归零、预算轮转、同帧多个固定步、提交前中止、多视图、重入、瞬移、网格换版与设备切换回归通过。 |
| 本机 Starfall | 资产检查覆盖 1,895 个唯一 ID、8,304 个引用和 186 个动作切片。17 项玩法回归、3 项联网边界测试通过。Web Play 解析全部 349 项模块导入，实跑换装、图鉴、射击、飞扑、支援、暂停恢复、三张任务地图及画质切换。1280 × 720 的 GPU 检查覆盖角色、虫兽、地形、GBuffer、阴影、AO、运动和历史，未捕获 WebGPU 错误。 |

## 发布包

使用 `node engine/tools/character-animation/project.mjs` 生成最新的两名信使工程，临时工程名改为 `Falx P1 Courier 20261230`，让验证 APK 拥有独立包名。`falx-cli export` 分别选用下列平台。测试工程、导出包和截图按仓库规范清理。

| 平台 | 验证结果 |
| --- | --- |
| Windows DX12 | 通过 ZIP 结构检查和 `FalxGame.exe --verify-offscreen`。320 × 240 离屏画面可见两名角色，8,869 种色值，预热完成且两帧不同。 |
| Windows Vulkan | 通过 ZIP 结构检查和 `FalxGame.exe --verify-offscreen`。320 × 240 离屏画面可见两名角色，8,882 种色值，预热完成且两帧不同。 |
| WebGPU | 运行 ZIP 中的 `FalxWebServer.exe`，Edge 实测 `BrowserWebGpu`，资源就绪、预热完成，待加载为 0。画面中两名角色均在走动。首次采样观察到 302 次 15 关节容量的 GPU 存储缓冲写入，前 60 个不同内容均已记录。无页面异常，浏览器自动请求的 `/favicon.ico` 返回 404。游戏 Wasm 为 7,303,480 字节，Brotli 后为 1,795,480 字节。 |
| Android ARM64 | 成功构建 24,609,518 字节 APK，包名 `org.falxengine.game.pc20fd9891ed32056`，`arm64-v8a`、`libfalx_android.so`、`boot.json` 和双资源包均在。`apksigner verify --verbose` 的 v2 和 v3 通过，`zipalign -c -P 16 4` 通过。安装返回 `INSTALL_FAILED_ABORTED`，设备没有留下该应用。按用户选择不重试，未验证实机画面、内存、帧时间或热降频。 |

该次 APK 的 SHA-256 为 `61c222cb888cf46c3322f5f072871a9e3d8102bf94a490d5dd294b7637a9d385`。四端资源包测试按同一 UID 读取并解压七份资源，逐一比较动画图、骨架网格与五段动作。四份实际发布包的七项内容也逐字节一致。动画图 4,534 字节，七项合计 95,556 字节，按图、网格、片段源顺序拼接的 SHA-256 为 `6315b3333bd766aca0ab072f9f0536405d2b1fc466ab9ce8d54c8d47ce8e8896`。

## CPU 采样

`animation_cpu_matrix` 使用单线程依次推进和求解，共享绑定，每根骨骼一条双键位移轨道。预热 5 步，记录 100 步。表内为整批角色单步耗时，单位微秒，数值依次为 P50 / P95 / P99。

| 骨骼数 | 1 人 | 10 人 | 50 人 | 100 人 | 500 人 | 1,000 人 |
| --- | --- | --- | --- | --- | --- | --- |
| 50 | 1 / 1 / 1 | 13 / 13 / 14 | 64 / 65 / 71 | 130 / 137 / 142 | 681 / 727 / 764 | 1,395 / 1,719 / 1,868 |
| 100 | 2 / 2 / 2 | 25 / 25 / 37 | 126 / 131 / 132 | 256 / 269 / 300 | 1,365 / 1,455 / 1,509 | 3,073 / 3,208 / 3,280 |
| 200 | 3 / 3 / 3 | 34 / 36 / 38 | 251 / 268 / 316 | 512 / 549 / 570 | 3,071 / 3,222 / 3,301 | 6,251 / 6,805 / 8,778 |

采样期间同机有并行编译。该基准不含资源加载、ECS 调度、地面检测、复杂 IK、上传和绘制，只用于建立 CPU 基线。尚缺逐阶段分配量、GPU 耗时、长时间往返流送内存趋势和移动端稳态负载数据。当前预算为固定配额和采样间隔。事件记录步内偏移，挂点取固定步末姿态。提供控制器和地面查询接口，具体场景碰撞由项目接入。

## 复测命令

```powershell
cargo test --release --locked --no-fail-fast -p falx-runtime -p falx-build -p falx-editor -p falx-cli --lib --bin falx-cli --test animation --test ecs_document
cargo test --release --locked -p falx-runtime --lib animation_cpu_matrix -- --ignored --nocapture
cargo check --release --locked -p falx-editor-win -p falx-cli -p falx-build -p falx-editor --all-targets
cargo check --release --locked --target wasm32-unknown-unknown -p falx-editor -p falx-web
npm run editor:typecheck
cargo run --release --locked -p falx-cli -- build
node --test engine/tools/character-animation.test.mjs engine/tools/animation-workbench.test.mjs
node --test engine/tools/character-animation.browser.test.mjs
```

可通过 `FALX_CLI` 指向已有 Release CLI。若有 Pioneer 源文件，设置 `FALX_PIONEER` 后执行导入测试和 `engine/tools/browser.test.mjs` 对应预览用例。Windows 工作台复测使用专用 WebView2 配置，`FALX_TEST_CDP_PORT` 指向位于连接页的测试实例，`FALX_TEST_BACKEND` 选择 `dx12` 或 `vulkan`。
