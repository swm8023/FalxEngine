# Falx Post Processing V1 Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让项目级的 14 项效果在编辑器和发布包共用，在办公室四机位和运动画面验收。
**Scope Source:** [已批准规格](../../scope/2026-12-12-post-processing.md)
**Architecture:** 沿用前向 PBR，把配置传至各视图，按依赖构建速度、AO、HDR 历史和镜头处理图。全关时保持四通道，历史仅在提交后推进。
**Tech Stack:** Rust、WESL、React、WebGPU、DX12、Vulkan。
**Verification:** `cargo test --workspace`、`npm run editor:typecheck`、浏览器及实机运行和同机位截图。
---
### Task 1: 设置和包
**Files:** `engine/runtime/fileloader/cooked.rs`、`engine/runtime/render/{render,sync,pbr}.rs`、`engine/runtime/application/application.rs`、`engine/tools/resource-build/{pak,project}.rs`。
**Acceptance:** 旧包可读，缓存热打包传递配置，运动身份稳定。
- [x] **Step 1:** 用配置校验、场景载荷往返与仅改设置测试固定缺失行为。补充类型、序列化、世界设置、对象和视图标识。
- [x] **Step 2:** `cargo test -p falx-build -p falx-runtime` 通过后检查差异，checkpoint 配置和运行时数据。
### Task 2: 渲染
**Files:** `engine/runtime/render/pbr_renderer.rs`、`engine/runtime/render/post.rs`、`engine/assets/shaders/{lit,velocity,post}.wesl` 与对应描述、`engine/tools/cli/project_assets.rs`、`engine/tools/shader-build/assets/tests.rs`。
**Acceptance:** 独立开关、无反馈采样、四通道回退和历史重置均生效。
- [x] **Step 1:** 用开关依赖测试与 Shader 编译测试检查缺口。建立按需分配的渲染图和跨帧缓存，按通道接入几何预绘制、GTAO、TAA、曝光、镜头与输出。
- [x] **Step 2:** `cargo test -p falx-runtime -p falx-shader-build -p falx-cli` 检查依赖、绑定、各端编译与全关路径，checkpoint 渲染集成。
### Task 3: 面板
**Files:** `engine/editor/service/editor_service.rs`、`engine/editor/web/editor_web.rs`、`engine/editor/ui/src/shell/HeaderBar.tsx`、`engine/editor/ui/src/core/types.ts` 和桥接实现。
**Acceptance:** 主视口即时响应，保存、撤销、旁路、预览隔离正常。
- [x] **Step 1:** 基线没有设置入口。接入中文面板、设置命令和事务，区分实时预览和应用到工程。
- [x] **Step 2:** `cargo test -p falx-editor`、`npm run editor:typecheck` 和实际浏览器交互检查后 checkpoint 编辑器。
### Task 4: 画面与平台验证
**Files:** `engine/tools/ue_import_office.py`、`engine/tools/browser.test.mjs`、`engine/tools/pc-vulkan.test.mjs`、`engine/tools/android.test.mjs`、`docs/wiki/engine/{architecture,roadmap}.md`。
**Acceptance:** 按规格第 4 节留存基线、画质与平台证据。私有资源只在本地生成。
- [x] **Step 1:** 用相同相机回放四视角与运动样例，对比原版和启用项，检查暗部、细边、历史、曝光、性能和载荷。运行桌面与 Android 回归，逐项记下结果或硬件缺口。
- [x] **Step 2:** 集成回归、wiki 与证据核查，通过的部分按 git-workflow checkpoint，最后按实际状态 finalize。

## 2026-12-12 验收记录

Task 4 已完成现有环境下的验证和缺口登记。Android 真机验收仍待完成。所有 `build/` 路径相对于本工作树，私有资源、原始截图、性能记录和安装包只留在本机。

| 项目 | 结果 | 复核入口 |
|---|---|---|
| Rust、编辑器类型和导入器 | Rust 59 项通过，3 项忽略。编辑器类型检查与 9 项 Python 测试通过 | `cargo test --workspace --offline`、`npm run editor:typecheck`、`python -B -m unittest discover -s engine/tools -p 'test_ue*.py'` |
| 面板和像素 | 10 项通过。另验目录、另存、ZIP 往返、非法值、禁用保留、旁路和预览隔离 | 先构建编辑器再运行 `npm run test:post`，本地 `build/editor-pp-check/results.json` |
| 旧工程和发布 | `npm run test:host`、`test:browser`、`test:vulkan` 通过。Web 播放器成功载入办公室。最新版 Windows 两端均通过办公室单包和动画样例双包的 GPU、离屏检验 | `build/verification/`、`build/office-player/angle.png`、`build/native-evidence/latest/` |
| 画面对比 | 四个机位共用标定设置。相对临时重建的 UE 补光图，壁炉和全景改善较多。窗边中间调仍偏亮，玻璃反射、直射高光与局部间接光有差异。单项测试参数与标定值分开 | `build/post-compare.html`、`build/comparison/metrics.js`、`build/college-office-post.zip` |
| 运动与遮蔽 | WebGPU 编辑器实测平移、旋转、缩放、改变视口及相机跳转。调试帧验证 TAA 切镜首帧权重清零。DX12 与 Vulkan 回放的切镜首帧各自与冷启动一致 | `build/editor-pp-check/trs-results.json`、`build/office-editor/debug/`、`build/native-evidence/replay.html` |
| 性能 | 三端同一办公室轨迹各 16 组，每组预热 21 帧再采样 300 帧。WebGPU 测量浏览器提交间隔。Windows 测量应用更新、提交与等待完成，并统计通道和活动纹理。存在共享显卡负载，DX12 另单跑三组。原生每组开始和结束时活动纹理字节数一致 | `build/native-evidence/office-compare.csv`、`office-bench-notes.md` 和 `office-dx12/recheck/stats.json`。未采集硬件 GPU 时间戳 |
| Android | `npm run test:android` 通过。另验保留桌面设置的 ARM64 双包 APK、签名、16 KiB 对齐和场景 v2。ADB 无在线设备，未验证真机启动、转动镜头、场景切换与回退截图 | `build/android-post/report.log`、`build/android-post/all-enabled.apk` |

尚未逐项独立覆盖纯直射与纯自发光下的镂空物件移动、任意自定义材质曝光、所有设备能力不足组合、长时间反复缩放后的驱动内存。WebGPU 的性能表使用共用渲染图的原生通道数与纹理字节作参考。自定义材质当前不复用 TAA 历史。
