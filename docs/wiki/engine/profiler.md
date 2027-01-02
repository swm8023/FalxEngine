> 摘要：本页记录 FalxEngine 实时 Profiler 与场景视口性能 HUD 的架构边界、Cargo Feature 编译剔除规则、RenderGraph 统一三端 Marker 与层级 Scope、FLXPF001 二进制分块协议、GPU 时间戳采集、远端单连接与 Web 中转、浏览器本机流式录制与分段回放，以及城市漫游、分层 HLOD 和动态实体基准。

# 实时 Profiler 与场景视口性能 HUD

FalxEngine 提供面向编辑器与四端发布包的实时性能分析工具。编辑器底部工作台提供与 **RenderGraph** 并列的 **Profiler** 面板，场景视口右下角提供独立的性能 HUD。默认导出包在编译期完全剔除 Profiler 实现、GPU Debug Marker、网络入口与专用脚本。

设计决策来源：[实时 Profiler 与场景视口性能 HUD 设计规范](../../scope/2026-12-15-engine-profiler.md) · [RenderGraph 统一渲染 Marker 与层级 Scope 设计规范](../../scope/2026-12-18-rendergraph-markers.md)。

## 在独立窗口分析

[工作台窗口](../../../engine/editor/ui/src/shell/PanelWindows.tsx)为 Profiler 和 RenderGraph 分别保留一个 React Portal 容器。切换窗口时移动容器，主窗口保留引擎和采集会话。Profiler 的时间线和详情一起移动，子窗口关闭后回到停靠栏。主页面刷新会结束工具窗与内存中的录制会话。浏览器可能暂停隐藏主页面的动画帧。

[Windows 编辑器](native-editor.md)在原生渲染线程采集本机数据，工作台沿用 FLXPF001 分块和分析 Worker。RenderDoc 抓取 GPU 命令时，Profiler 与 RenderGraph 保持各自的采集模式。

## 整体数据流

```mermaid
flowchart LR
    EditorRuntime["Editor Runtime (Wasm)"] -- "Wasm 线性内存拷贝并 Transferable 转移 ArrayBuffer" --> Worker["Profiler Web Worker"]
    WinAndroid["Windows DX12 / Vulkan / Android"] -- "单条双向 TCP (9100)" --> Bridge["falx-cli profiler_bridge (/api/profiler/ws)"]
    WebPlayer["Web Player (profiler-client.js)"] -- "同源二进制 WS (/__falx_profiler/ws)" --> WebRelay["falx-web-server (WebProfilerRelay)"]
    WebRelay -- "单条双向 TCP (9100)" --> Bridge
    Bridge -- "同源二进制 WS" --> Worker
    Worker --> Canvas["Timeline Canvas 与分析页"]
    Worker <--> LocalDisk["本机 showSaveFilePicker / OPFS 与 File.slice()"]
```

- **编辑器本地分析**：纯浏览器内存直通。前端经 `engine_profiler_*` Wasm 导出从线性内存读出块字节后，以 Transferable `ArrayBuffer` 零拷贝转移给独立 Web Worker，不经过后端 HTTP/WebSocket。 [浏览器运行时导出](../../../engine/runtime/application/browser.rs) · [前端 Wasm 桥](../../../engine/editor/ui/src/core/wasmBridge.ts) · [Profiler Worker](../../../engine/editor/ui/src/panels/profiler/profilerWorker.ts)
- **远端单连接调试**：由编辑器后端（[Profiler 桥接](../../../engine/tools/cli/profiler_bridge.rs)）主动向目标控制端口建立单条双向 TCP 长连接，复用该连接发送控制命令与接收 `FLXPF001` 二进制分块。连接成功后目标仅进入待命态，收到开始采集指令后才采集。
- **独立 Web 发布中转**：开启 `profiler` 导出 Web 时，`falx-web-server` 启用内置 `WebProfilerRelay`，浏览器实例通过同源 `/__falx_profiler/ws` 注册待命，编辑器经控制端口拉取在线实例列表并选择目标实例。 [独立 Web 发布服务](../../../engine/launchers/web-server/web_server.rs) · [Web Profiler 客户端](../../../engine/launchers/web/host/profiler-client.js)
- **零新增第三方 crate**：RFC 6455 WebSocket 升级（独立线程，不占用 HTTP 64 并发工作池）与二进制分块协议均采用纯 Rust 标准库实现，`--locked` 依赖树保持不变。 [WebSocket 协议](../../../engine/runtime/platform/websocket.rs) · [HTTP 服务升级](../../../engine/runtime/platform/http_server.rs)

## 编译期剔除与导出配置

所有 Rust 采集实现、事件字典、GPU 查询池、远端 TCP/WebSocket 入口均受 Cargo Feature `profiler` 门控：

| Crate / 目标 | 默认 `profiler` 状态 | 关闭时行为 | 开启方式 |
| --- | --- | --- | --- |
| `falx-editor` | 开启 | — | 默认启用 [编辑器清单](../../../engine/editor/Cargo.toml) |
| `falx-runtime` | 关闭 | 埋点宏零求值展开，移除采集器、协议、远端模块与 GPU 查询池 | `--features profiler` [运行时清单](../../../engine/runtime/Cargo.toml) |
| `falx-web` + `falx-web-server` | 关闭 | 不编入 `engine_profiler_*` 与 `WebProfilerRelay`，不打包 `profiler-client.js` 与 `profiler.toml` | 编辑器导出选项或 `falx-cli export --platform web --profiler` |
| `falx-native`（DX12 / PC Vulkan） | 关闭 | 无控制端口监听与采集符号，保留 `pc-vulkan` 等原有 Feature | 编辑器导出选项或 `falx-cli export --platform dx12\|vulkan --profiler` |
| `falx-android`（ARM64 Vulkan） | 关闭 | 不声明 `INTERNET` 权限，不打包 `assets/profiler.toml` | 编辑器导出选项或 `falx-cli export --platform android --profiler` |

编译期验证哨兵为 `FALX_PROFILER_RUNTIME_V1`（定义于 [协议定义](../../../engine/runtime/profiler/protocol.rs)）：启用 `profiler` 时编入所有目标产物，关闭时从 Wasm、可执行文件与 `.so` 中彻底剔除。

### 导出与运行时端口覆盖优先级

在编辑器顶部 **导出** 菜单中，「启用 Profiler」默认关闭；勾选后可设置默认控制端口（默认 `9100`），界面同步提示局域网明文监听风险（无需密钥或配对，可访问该端口的局域网主机均可发起调试，不得用于公开发布包）。 [导出配置对话框](../../../engine/editor/ui/src/components/ExportDialog.tsx)

各端运行时配置覆盖顺序：

- **Windows（DX12 / PC Vulkan）**：启动参数（`--profiler-bind` / `--profiler-port`）> 同目录 `profiler.toml` > 内置默认监听地址 `0.0.0.0:9100`。 [原生启动器](../../../engine/launchers/native/native_launcher.rs)
- **Android（`NativeActivity`）**：应用外部数据目录 `external_data_path()/profiler.toml`（支持 `adb push` 覆盖，配合 `adb forward tcp:9100 tcp:9100`）> APK 内置 `assets/profiler.toml` > 内置默认端口 `9100`。 [Android 启动器](../../../engine/launchers/android/android_launcher.rs)
- **独立 Web 发布包**：
  - 浏览器侧：页面 URL 参数（`?profilerUrl=...&profilerName=...`）> 默认同源 `/__falx_profiler/ws` 与默认实例名。
  - 服务端侧（`falx-web-server`）：启动参数（`--profiler-bind` / `--profiler-port`）> 同目录 `profiler.toml` > 内置默认监听地址 `0.0.0.0:9100`。

## 埋点、协议与 GPU 时间戳

核对[GPU 驱动提交](gpu-driven-rendering.md)时先看 `gpu_covered_passes` 与 `gpu_total_passes`。剔除、计数、扫描和紧排各占用查询，覆盖不足时不能据此报告整帧 GPU 耗时。`PbrRenderer::submission_report` 用于提交后核对选档、已编码与非空命令及容量回退。把诊断读回放到帧时采样区间之外，主视图单次着色按 `main_shading(view_key)` 计。

[原生压力测试](../../../engine/tools/shader-build/tests/common/driven.rs)区分静态输入和每八个实例移动一个的输入。`DRIVEN_GRID` 计入更新和提交，`drained` 含最后排空时间。默认移动轨迹在两个位置间交替，同一帧槽再次使用时可能命中原值。在 `FALX_VERIFY_SWEEP=1` 下加 `FALX_VERIFY_UNIQUE_POSES=1` 可单测每帧位置都变化的移动组。用 `DRIVEN_TRAJECTORY`、`cull_edits`、`cull_writes` 核对输入和实际上传。另开八帧采样窗口，带 `moving` 的窗口保持原移动比例。比较 `RHI::PbrDraw`、`ViewPrepare::Post`、`RHI::Encode`、`RHI::Submit` 和 GPU 分段时，先确认观察的是同一组输入。CPU 父级耗时包含子级，不重复相加。按 `PassReport` 区分物理计算页与图形批次，一页可对应多条图形命令，已录命令也可能为零计数。

Windows 的 `driven_scene` 在压力测试中可加 `FALX_VERIFY_FRAME_TRACE=1` 定位慢帧。每条 `DRIVEN_FRAME` 以毫秒报告输入编辑、未通过的调用及重试、最后一次成功绘制调用，另列重试次数和至少 1 ms 的 CPU 阶段。跨调用的阶段时间可以包含重试。若 `RenderGraph::PrepareRendererLists` 周期性升高，检查两个在途槽是否都还保有可用的姿态历史。开启诊断会改变采集开销，正式帧时须关闭它。

### 内置模块与可扩展埋点

`engine/runtime/profiler/` 内置三个模块（`MODULE_CPU = 0`、`MODULE_GPU = 1`、`MODULE_RENDERING = 2`），同时支持通过 `register_module`、`register_counter_track`、`register_marker_track`、`register_gpu_queue` 与 `profile_thread!`（`set_current_thread_name`）动态注册自定义模块、轨道、Scope、Counter 与 Marker，通用轨道按事件类型自动呈现。

- **CPU**：按宿主真实线程分轨（Windows 为 `Game`、`Render`、`RHI`、`AssetIO`；Android 按宿主线程；Web 同线程嵌套），以逻辑帧 ID 贯穿游戏更新、场景同步、剔除、RenderGraph 编译执行与 RHI 提交；跨帧后台加载任务保留原始时间区间。 [采集器](../../../engine/runtime/profiler/collector.rs)
- **Rendering**：在 RHI 成功提交后汇总 `Draw Calls`、`Triangles`（覆盖 `TriangleList` / `TriangleStrip` 与实例数，表示提交三角形量而非可见面数）、`Dispatch` 与实际 `Render Passes`。
- **GPU**：在 `WgpuDevice` 中按设备能力申请 `TIMESTAMP_QUERY`，在 `GpuProfiler` 维护有界 6 槽非阻塞查询与 `MAP_READ` 回读环。最细计时单位为合并后的实际物理 Render Pass 与 Compute Pass，不拆分 RenderGraph 合批，不逐 Draw 插桩；合并组通过 `member_passes` 记录所含逻辑 Pass 名称，并通过 `group_str` 携带完整的 `/` 分隔 Scope 路径（跨 Scope 合批取成员最近公共祖先 Scope）。时钟未校准时标注为按关联帧近似对齐，不用于推断精确排队延迟。现有 RenderGraph `FLXRG001` 快照保持完全兼容，其 `gpu_time_ms` 保持 `None`。 [GPU 查询实现](../../../engine/runtime/rhi/wgpu/gpu_device.rs) · [设备能力申请](../../../engine/runtime/rhi/wgpu/wgpu_device.rs) · [RenderGraph 执行](../../../engine/runtime/render/graph/execute.rs)

### RenderGraph 统一 Marker 与层级 Scope

RenderGraph 的 Pass 名称与 `ScopeNode` 树作为单一事实来源，在启用 `profiler` feature 时于 `RenderGraph::Execute` 阶段按活跃执行单元的 Scope 祖先链 LCA（最近公共祖先）Diff 自动扇出至三处，关闭 `profiler` 时编译期彻底剔除：

- **声明方式**：单 Pass 通过 `add_raster_pass` / `add_compute_pass` / `add_copy_pass` 声明可读名称；多 Pass 逻辑模块使用 RAII 守卫 `RgScope::new(graph, name)` 或 `graph.scope(name)`（实现 `DerefMut<Target = RenderGraph>`，Drop 时自动闭合且不隔离 `Blackboard`）；需要同步隔离 View 级 `Blackboard` 时继续使用 `graph.with_scope`。两者共用同一棵 `ScopeNode` 树，隐式根 `"Frame"` 与完全被裁剪的 Scope 不输出冗余层级。 [RenderGraph 声明与 RgScope](../../../engine/runtime/render/graph/graph.rs)
- **RenderDoc / 图形抓帧器**：在 `profiler` 门控下，`gpu::CommandEncoder` 提供 `push_debug_group` / `pop_debug_group`，`gpu::RenderPass` 与 `gpu::ComputePass` 提供 `begin_group` / `end_group`，由 `WgpuDevice` 统一转发至 `wgpu` 的 `push_debug_group` / `pop_debug_group`（DX12 PIX / Vulkan Debug Utils）。外层 Scope 树通过编码器级分组折叠收纳所有子 Pass 与 `wgpu` 内部 Pre Pass；单逻辑 Pass 的物理 `RenderPass` 直接依赖 `gpu::RenderPassDesc.label`（映射至 `wgpu::RenderPassDescriptor.label`）避免双层套壳，仅合批物理 `RenderPass` 在内部展开成员 Pass 子分组；`ComputePass` 与 `Copy` Pass 同样纳入外层 Scope 树。 [RHI 命令接口](../../../engine/runtime/rhi/api/gpu.rs) · [RenderGraph 执行](../../../engine/runtime/render/graph/execute.rs)
- **CPU 与 GPU Profiler 层级**：CPU 侧在 `RenderGraph::Execute` 内自动维护与 Scope 树同步的嵌套 `ScopeGuard` 栈及逐逻辑 Pass 录制区间（回调出错时通过 RAII Drop 保证栈平衡）；GPU 侧沿用 `FLXPF001` v1 协议经 `GpuScopeRecord.group_str` 传输完整 Scope 路径，前端 `ProfilerStoreCore` 按同帧同队列的连续路径段派生父级容器条（标记 `GPU_SCOPE_FLAG.DerivedSpan` 并分配对应 `depth`），使时间轴多行嵌套、Call Tree 与 Self Time 聚合直接反映模块包含关系。 [前端状态核心](../../../engine/editor/ui/src/panels/profiler/profilerStoreCore.ts) · [时间轴画布](../../../engine/editor/ui/src/panels/profiler/ProfilerTimelineCanvas.tsx)

### 二进制协议与文件结构

协议使用小端紧凑分块格式 `FLXPF001`（56 字节定长块头，版本 `1`），支持 `SessionHeader`、`MetadataDelta`、`EventBatch`、`SessionEnd`、`FileIndex` 与可选扩展块（`chunk_kind >= 0x8000` 可按长度跳过）。保存与录制文件在末尾追加 `FileIndex` 块与 24 字节 `FLXPFIDX` 页脚（`u64 index_offset + u64 index_len + "FLXPFIDX"`），支持按时间窗口的 O(1) 随机跳转与截断恢复。

各采集与传输队列均有界，背压拥塞时按完整批次丢弃并写入序号缺口与受影响时间区间；分析统计将跨缺口或边界裁剪的条目显式标注为不完整，不将缺失视作零值。

## 场景视口性能 HUD 与 Profiler 面板

### 场景视口性能 HUD

[ViewportHud](../../../engine/editor/ui/src/panels/ViewportHud.tsx) 挂载于场景视口右下角，通过 Wasm 导出 `engine_profiler_hud` 读取独立 80 字节二进制摘要 `HudFrameStats`，按约 150 ms 节流轮询本地编辑器状态，与全局 Zustand Store 隔离。

- 默认简洁视图显示本地场景 **CPU** 与 **GPU** 毫秒数（无能力显示 `N/A`，等待读回显示 `…`）。
- 展开后增加 **Frame**、**Game** / **Render** / **RHI**、**Draw Calls**、**Triangles** 以及 GPU Pass 覆盖数和校准状态。
- 除展开/收起按钮外不拦截视口指针事件；切换至模型、材质或贴图预览标签时隐藏，切换工程或场景时立即清除旧读数。
- 关闭 Profiler 面板、停止详细采集、连接远端目标或回放 `.fprof` 文件期间，HUD 仍持续反映本地场景。

### Profiler 面板、右侧联动侧栏、本机录制与分段回放

[ProfilerPanel](../../../engine/editor/ui/src/panels/profiler/ProfilerPanel.tsx)（底部停靠区）与 [ProfilerSidebarPanel](../../../engine/editor/ui/src/panels/profiler/ProfilerSidebarPanel.tsx)（右侧停靠区 `profiler-details`）经独立的 [profilerUiStore](../../../engine/editor/ui/src/panels/profiler/profilerUiStore.ts) 协作，与专用 [Profiler Worker](../../../engine/editor/ui/src/panels/profiler/profilerWorker.ts) 通信，将二进制解码、有界环形历史淘汰、可视区裁剪、尖峰保留降采样、搜索匹配与区间聚合全部移出主线程：

- **工作台联动与空间分配**：底部切入 **Profiler** 标签时，右侧停靠区自动展开并切换至 **Profiler 详情** 侧栏；切离 **Profiler** 标签且右侧仍停留在 **Profiler 详情** 时自动恢复原右侧面板，底部全部纵向空间留给控制栏、帧耗时概览与时间轴 Canvas。
- **Rendering 曲线合并与按需加载**：`Rendering` 模块时间轴仅绘制单行合并双曲线，叠加 **Draw Calls** 与 **Triangles** 并各自按自身 `max` 独立归一化缩放；**Dispatch** 与 **Render Passes** 不绘制曲线，点击 Rendering 合并曲线、帧概览、帧步进或任意 Scope 时，由右侧 **详情** 页按需调用 `getFrameDetails` / `getScopeDetails` 展示该帧完整四项 Rendering 指标与窗口统计。实时采集期间不逐帧自动执行 `analyzeRange`，仅在切换右侧 **调用树**、**反向**、**热点**、**统计** 页签、框选时间区间或手动点击 **刷新** 时按需聚合（Self Time 扣除同轨直接子区间并集）。
- **交互能力**：支持数据源切换（当前编辑器 / 远程设备与 Web 中转实例 / 文件回放）、待命与启停、暂停浏览与恢复跟随、按模块动态开关采集、顶部帧耗时概览跳转、双 Canvas 同步时间轴（平移、缩放、折叠、悬浮详情、单击选中、双击聚焦、Shift 框选、搜索上下跳转、逐帧步进）；自定义模块注册的 Counter 轨道保持独立曲线绘制。
- **浏览器本机录制与回放**：持续录制全程保留在浏览器本机，不上传编辑器后端、不受 `--read-only` 限制且不污染工程目录。交互式浏览器优先使用 `showSaveFilePicker` 顺序直写磁盘 `.fprof`，无弹窗环境自动回退至 Worker OPFS（`createSyncAccessHandle` / `createWritable`）并在停止后导出 `.fprof`。打开 `.fprof` 文件后，Worker 通过 `File.slice()` 读取 `FLXPFIDX` 索引并按可视时间窗口按需分页加载。 [本机存储与索引回放](../../../engine/editor/ui/src/panels/profiler/profilerStorage.ts)

## 自动化验证入口与边界

自动化测试位于 [Rust 单元测试](../../../engine/runtime/profiler/tests.rs)、[Worker 核心单测](../../../engine/editor/ui/src/panels/profiler/profilerCore.test.mjs) 与 [端到端验证套件](../../../engine/tools/profiler.test.mjs)，覆盖范围如下：

- `cargo test --workspace --release --locked`：验证关闭 `profiler` 时宏零求值、开启时 `FLXPF001`/`FLXPFIDX` 编解码、RenderGraph 合并组、RFC 6455 WebSocket 升级以及原生单连接和双实例 Web 中转。
- `node --test engine/editor/ui/src/panels/profiler/profilerCore.test.mjs`：验证环形窗口淘汰、Self Time 并集扣除、Call Tree / Bottom-up / Hotspots / 区间统计、截断恢复与 `File.slice()` 按需分段回放。
- `node --test engine/tools/profiler.test.mjs`：在具备对应工具链的桌面主机上验证 Web、Windows DX12、Windows PC Vulkan 与 Android ARM64 Vulkan APK 四端默认剔除与 `--profiler` 导出对比（含 `cargo tree` 依赖树、`FALX_PROFILER_RUNTIME_V1` 哨兵、Web 脚本与 Android `INTERNET` 权限），并运行浏览器 WebGPU HUD、本地零网络 Profiler 采集、OPFS 录制回放、双实例 `falx-web-server` 中转、Windows DX12 / PC Vulkan 远端单连接采集及 RenderGraph 面板回归。
- Android ARM64 实机远端采集需连接物理设备执行 `adb forward tcp:9100 tcp:9100` 与 `external_data_path()/profiler.toml` 验证，不在无真机 CI 套件覆盖范围内。

### 2,048 米城区漫游

[城市数据与路线](../../../engine/runtime/tests/city_roam/city.rs)用固定坐标生成 64 个 Level、4,096 个 32 米 Cell、262,144 个模型实例。路线经过静止、45 米每秒过界、960 米每秒压力穿越、折返、瞬移和回访。固定步长为 1/60 秒。各阶段独立报告中位数、P95、P99 与最大值。

```powershell
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_roam --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_roam_unbudgeted --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features ecs-monitor --test city_roam -- --ignored --exact city_system_timings --nocapture
cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- --ignored --exact city_gpu --nocapture --test-threads=1
```

- [CPU 漫游](../../../engine/runtime/tests/city_roam.rs)包括命令提交、成品安装、帧调度、增量提取、RenderScene 同步与上传队列收集。虚拟文件按需生成，模拟 GPU 回执。对照开启与关闭预算两组结果时，一起检查访问、重复读取、挂卸次数、驻点就绪、延后帧和退出后的租约。
- `city_system_timings` 单独打开 ECS Monitor，按阶段列出实际执行的系统。依赖判断、结构提交、绑定与提取分别计时。并行时不能直接把系统时间相加。
- [内存测试](../../../engine/runtime/tests/city_roam/memory.rs)用 `--ignored --exact memory::city_memory --test-threads=1 --nocapture` 单独运行。加 `--features ecs-monitor` 可查看组件名。常规耗时对照关闭 Monitor 和内存计数。表预留、组件内联及资产统计已经部分或全部包含在跟踪堆中，不应相加。
- [Windows Vulkan 漫游](../../../engine/tools/shader-build/tests/city_gpu.rs)离屏绘制 1280 × 720 的低多边形城区。`wall` 包含串行等待 GPU 的开销，`gpu` 来自硬件时间戳。冷态单列 Shader 编译、设备打开与首轮绘制。额外像素校验使用同相机的空场景作参照，放在计时区间外。测试不包含真实项目的磁盘或网络传输，不能据此预测手机帧率。
- 另设 `FALX_CITY_TRACE_FIRST_DRAW=1` 重跑 Vulkan 用例，可查看冷启动各帧的 CPU 作用域。诊断开销应与常规绘制分开。参见[同机三轮对照与实测范围](../../plans/2026-12-27-ecs-runtime-optimization/results.md)。

#### 百万建筑和分层 HLOD

[高密度场景](../../../engine/runtime/tests/city_roam/metro.rs)沿用同一张 2,048 米见方的地图。64 个 Level 始终持有各自的城区代理。每个 Level 有 64 个 32 米街区 Cell 和单独存放这 64 个街区代理的文件。4,096 个街区各定义 256 栋建筑和 128 辆车，合计 1,048,576 栋建筑、524,288 个车辆位置。测试只在请求到达时生成对应文件。

| 层级 | 切换规则 |
| --- | --- |
| 城区 HLOD | 距城区中心 330 米内可切换到 64 个街区代理，退出阈值 363 米。代理文件按区域边界 365 米加载、390 米卸载 |
| 街区 HLOD | 距街区中心 100 米内可切换到 256 栋建筑，退出阈值 110 米。明细文件按边界 120 米加载、136 米卸载 |
| 单体 LOD | 4,096 种几何各有四档，阈值依次为 28、52、80、160 米。最粗档作为替换入口，包含共享材质和按档覆盖 |

父级代理等到整组子项的入口档就绪再让出显示。车辆随明细文件创建和销毁。测试场景的 `attach_traffic` 在新网格首次进入扩展调度时根据车辆资源标识生成车道起点和步长，`drive` 只查询有 `TrafficLane` 和局部变换的实体。两者间有命令同步点。车辆沿各自街区内的车道循环，不参与静态建筑的替换组。每个明细文件有 384 个实体，超过默认每帧 256 个实体的软预算，因此要同时看整文件提交、延后帧和实际运动数量。

单测 ECS 时用 `city_hlod_ecs` 记录各阶段耗时，用 `city_hlod_ecs_timings` 单独定位系统开销。两者都调用 [Application::simulate](../../../engine/runtime/application/application.rs)。计时包含相机命令、成品安装、模拟驻留回执、玩法和世界系统、资源请求与回收队列。文件生成、回执模拟器和逐帧检查在计时区间外。测试跳过 UI 绘制列表、渲染场景提取与同步、CPU 绘制帧构造和实际 GPU 工作。完整 CPU 路径保留在 `city_hlod_roam`，Vulkan 绘制单独运行。

跑真实文件时先 [Cook](../../../engine/tools/resource-build/tests/city_cook.rs)，接着在新进程执行 [city_hlod_files](../../../engine/runtime/tests/city_roam.rs)，最后再运行 `city_verify` 全量核对版本、哈希、局部表和依赖。这样可以测到应用首次打开时的工作量。操作系统仍可能缓存刚写入的文件。逐帧对齐时设置 `FALX_CITY_TRACE=1`，同时记录读取量、解压、解码、挂卸载行数、切档和活动车辆数。

```powershell
cargo test --release --locked -p falx-build --test city_cook -- --ignored --exact city_cook --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_files --nocapture --test-threads=1
cargo test --release --locked -p falx-build --test city_cook -- --ignored --exact city_verify --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_install --nocapture --test-threads=1
```

[双版本对照脚本](../../../engine/tools/cell-layout-benchmark.ps1)将普通帧、堆分配、Vulkan、阶段计时分进程测量。`city_hlod_file_progress` 单独核对每帧的资源目标和释放。预编译结束后按轮交替执行，每轮重新生成地图，遇到并行编译就丢弃受影响的结果。详见 [Cell v8 百万城市实测](../../plans/2026-12-29-ecs-cell-layout/results.md) 和[早期流送对照](../../plans/2026-12-28-ecs-world-streaming-v2/source-acceptance.md)。

`city_hlod_install` 取瞬移产生的同一批文件装入空 AssetStore，计时只覆盖安装和计数。它可以定位整帧慢在文件安装还是 ECS 挂载。用 `FALX_CITY_TRACE=1` 按帧对齐安装、准备、结构提交、释放和绑定，保留单文件超预算次数。对同一配置重复计时，分别取各次运行的指标，复测时避开其他编译任务。

用 [`memory::city_hlod_ecs_memory`](../../../engine/runtime/tests/city_roam/memory.rs) 在独立进程跑同一条纯 ECS 路线。驻点的 `inline` 是活跃实体组件按布局计算的内联字节数，`dense_reserved` 按表容量计，`live` 和 `peak` 是整个进程从测试开始跟踪的 Rust 堆请求量，包含虚拟文件、资产和校验数据。各项有重叠。分阶段的 `bytes_per_frame` 只统计帧计时区间内的分配请求，回收不会抵消该值。分配计数会改变耗时，比较帧时间时单独跑 `city_hlod_ecs`。

用 `city_hlod_math` 单独测一次距离和四个进入阈值的比较。测试在驻点取已挂载的四档建筑，分别从连续坐标数组和带规则索引的包围球读取数据，按跨区路线重复取样 1,024 次并核对两组档位和。固定样本只测算术和读取，不含 ECS 查询、滞回、预取、HLOD、资源或绑定工作。

跨区 128 帧的 `boundary LOD` 分别记录扫描数、完整选档数、复用决策数和目标从一个有效档位切到另一个有效档位的次数。首次出现和退出均不计入 `switches`。目标档位可以先变化，显示要等新资源就绪。`boundary total` 另统计交给资源系统的任务数、实际重建的材质依赖图数和修改的绑定数。结合 `full binding refreshes`、读取次数和移动量判断是否存在重复工作。用 `city_hlod_progress` 逐帧从固定网格和目标 LOD 租约重建唯一资源集合，与进度系统的总数和成员逐一核对。

```powershell
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_math --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_ecs --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact memory::city_hlod_ecs_memory --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features ecs-monitor --test city_roam -- --ignored --exact city_hlod_ecs_timings --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_progress --test-threads=1
cargo test --release --locked -p falx-runtime --test city_roam -- --ignored --exact city_hlod_roam --nocapture --test-threads=1
cargo test --release --locked -p falx-runtime --features ecs-monitor --test city_roam -- --ignored --exact city_hlod_system_timings --nocapture --test-threads=1
cargo test --release --locked -p falx-shader-build --features city-gpu --test city_gpu -- --ignored --exact city_hlod_gpu --nocapture --test-threads=1
```

路线在原有跨区、穿越、折返、瞬移和回访前后增加城外观测，延长落点停留以检查挂载队列排空。相机静止时车流继续运动。高速穿越时近景可能来不及展开，解读耗时要同时看 `activity` 中的实际移动车辆和精细街区数量。

用 `scene::streaming::lod_cut::rules::tests::rule_layout` 检查选档组件布局。64 位 Release 下，`WorldBounds` 和 `Lod` 各 16 字节，`LodState` 为 12 字节。三列合计 44 字节。每个可选 HLOD 组号另占 4 字节。本次 Windows 测得 `LodLeases` 内联 48 字节，`MeshBinding` 24 字节。租约容器的外部分配、共享表和 ECS 预留容量单独计量。

`still LOD` 的 `eligible` 是满足查询条件的节点数累计值，`visited` 是通过变化筛选后进入选档循环的行数，`evaluated` 是完整选档数。三者可以不同。即使后两项为零，读取变化标记、更新车辆和传播变换仍然消耗 CPU。结合 [System 执行顺序](ecs.md#一帧中各个-system-的工作)和单独开启的 Monitor 排查。

[逐帧检查](../../../engine/runtime/tests/city_roam/metro_audit.rs)从首轮城区代理齐备开始，在计时区间外检查每个街区。纯 ECS 路线读取实际提交的 `MeshBinding`、固定网格、可见性与 `WorldTransform`，绘制路线读取 RenderScene 的可见网格和世界矩阵。每处应恰好由城区代理、街区代理或完整的 256 个建筑位置之一覆盖。车辆按连续两帧同一实体的位移计数。Vulkan 另与同机位的空场景做像素比较，驻点使用整幅图，其余帧采样。覆盖检查反映模型提交情况，像素比较用于排查整帧空白，不能排除所有轮廓跳变。

Vulkan 输出的 `stage/<阶段>/...` 分别记录命令和资源安装、帧调度、上传同步、绘制提交、等待 GPU 与结果收集。每段独立计算分位数，整帧延迟直接读取 `wall`。开展两种场景的对照时保持设备和构建配置一致，同时记录各自的实际激活量、材质复杂度与预热状态。
