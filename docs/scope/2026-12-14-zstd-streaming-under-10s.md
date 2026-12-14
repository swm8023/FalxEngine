> 由 scope skill 于 2026-12-14 生成
> 状态：已批准 2026-12-14
> 读者：实施 Agent 与审阅者

# 统一 zstd 压缩与 10 秒内无损流式加载优化

## 目标

当前在 `examples/college-office`（682 个注册资产，场景引用 469 个外部 `.fcook`，合计 1,675 MiB）服务端热缓存态下，通过浏览器打开场景虽可在 1.2–1.9 秒呈现首帧，但全量资产收敛耗时约 40–42 秒，Wasm 线性内存膨胀至 1.96 GiB；在 1 Gbps 局域网环境下，仅传输 1,675 MiB 未压缩载荷的物理下限即约 17 秒。经 Chrome CDP CPU 采样与磁盘基准定位，主要瓶颈来自三处：流式进度状态触发 React 全树高频重绘（~24 秒）、Wasm 线性内存冗余拷贝与 GPU 上传后长期滞留贴图 CPU 像素（~3.5 秒 + 1.96 GiB 内存占用）、以及未压缩 1.64 GiB `.fcook` 传输与无 HTTP Keep-Alive（本机 ~4.6 秒 / 1 Gbps 局域网 ~17 秒）。

本次优化目标是在**不降低任何画面或资产质量**、**前端不缓存任何资产数据**的前提下，将 `examples/college-office` 服务端热缓存态的完整场景加载收敛时间压缩至 **10 秒内**（覆盖本机 `127.0.0.1` 与 1 Gbps 同局域网访问，涵盖 `falx-cli editor`、`falx-cli serve` 与独立 `falx-web-server` Web 发布模式），同时将浏览器 Wasm 线性内存峰值控制在 400 MiB 以内。

## 决策基线

### 需求决策

- **性能目标与覆盖范围**：服务端 `.falx/cache/` 或发布包 `*.fpak` 就绪（热缓存态）时，完整加载 `examples/college-office` 至 `assetsSettled=true` 的总耗时：本机 `< 5 秒`、1 Gbps 局域网 `< 10 秒`；首帧可交互渲染（`psoWarm=true`）继续保持 `< 2 秒`。
- **零画质降级**：不降低贴图分辨率、不裁剪 Mip 链、不改变任意平台的压缩格式与编码质量，所有解码结果与未压缩 `.fcook` 逐字节一致。
- **前端零缓存硬约束**：浏览器端不得使用 IndexedDB、Cache API、HTTP 持久化缓存或 `localStorage` 缓存任何资产二进制数据；所有资产与引导请求保持 `cache: "no-store"`，每次刷新页面均从服务端实时获取。
- **三模式一致覆盖**：优化同时覆盖纯 Web 单工程编辑器（`falx-cli editor` 与 `falx-cli serve`）、独立服务端 Web 发布模式（`falx-web-server` + `*.fpak` v3），并保证 Native（Windows DX12 / PC Vulkan）与 Android 启动器无缝消费统一格式。
- **不破坏既有交互能力**：保留贴图编辑器（`TextureEditorView`）本地 Mip / 通道 / 缩放预览交互与按需加载逻辑，保持零原始资源暴露（`/assets/*` 403）与零 `.falx/manifest.json`（404）。
- **明确不做**：本次不将「服务端空缓存首次冷 Cook 351 张贴图」纳入 10 秒目标；不更改 `.fpak` v3 容器头部版本号；不引入有损压缩或低清占位预览替代最终资产。

### 技术决策

- **统一单份无损 `zstd` `.fcook` 存储**：`.falx/cache/<platform>/<uid>.fcook` 与 `.fpak` v3 内部条目均只保存**单份**标准 RFC 8878 `zstd` 无损压缩后的 `.fcook` 字节（编码采用 `zstd` 等级 3，不维护双份旁路 `.gz` 文件，磁盘与网络体积同步从 1,679 MiB 降至 ~717 MiB）；递增 `COOKER_VERSION`（`3 → 4`）使既有未压缩磁盘缓存自动失效重建。
- **全平台统一解码与向后兼容**：`falx-runtime` 的 `CookedAsset::decode_auto` 自动检测标准 zstd 帧魔数（`0x28 0xB5 0x2F 0xFD`）并经纯 Rust `ruzstd` 透明解压，同时继续兼容未压缩旧 `.fcook` 字节流。
- **Web 端共享 Worker 并行解压池**：新增独立轻量纯 `ruzstd` Wasm 解码模块与 Web Worker 池（默认按 `navigator.hardwareConcurrency` 钳位至 4–6 个 Worker），由 Web 编辑器与 Web 发布播放器共同复用；压缩字节与解压结果均以 Transferable `ArrayBuffer` 零拷贝在主线程与 Worker 间传递，避免主线程卡顿，且在 `http://` 与 `https://` 下行为完全一致。
- **服务端 HTTP/1.1 Keep-Alive 与高并发连接管理**：`StaticServer` 支持 HTTP/1.1 Keep-Alive 持久连接复用（带短空闲超时与有界并发连接池，防止多标签页或高并发流式请求饿死工作线程），消除数百次重复 TCP 握手，并兼容 Vite 开发代理转发。
- **前端 React 订阅隔离与进度节流**：将高频变动的 `streamProgress` 从 `useEditorStore` 拆离（或仅由状态栏订阅独立轻量 store），并做 ~100 ms 节流（`settled` 时立即同步）；收窄高频工作台面板的 Zustand selector，消除流式加载期间的整树重绘。
- **Wasm 零拷贝解码、增量依赖查询与 GPU 上传后释放 CPU 像素**：
  - `runtime::take_input()` 使用 `std::mem::take` 替换 `Vec::clone`，消除大贴图整块内存拷贝；
  - 流式应用资产时仅针对新到达资产的直接依赖做增量检查，避免每次遍历全量 `loaded_keys` 复解析 `.meta`；
  - Web 端 `TextureAsset` 与 `IblAsset` 上传 WebGPU 成功后，在 `AssetStore` 中保留资产版本号并释放 CPU 侧像素缓冲；贴图编辑器主动打开单张贴图时若其 CPU 像素已释放，按需单次拉取该贴图到当前标签页有限工作区（最多 4 张活跃预览，切工程/保存 `.meta`/关闭工程即清空，不做跨会话持久化缓存）。

## 设计视图

### 功能设计

1. **打开场景与流式呈现**：
   - 用户打开编辑器或 Web 发布页面后，首帧仍在 `< 2 秒` 内渲染出主场景，随后状态栏进度条以平滑节流频率（约 10 Hz）更新已加载资产计数，工作台各面板（层级、资源浏览器、检查器、视口导航）全程无卡顿。
   - 所有 `.fcook` 均以 `cache: "no-store"` 从服务端拉取；服务端命中磁盘单份 zstd `.fcook` 或 `.fpak` v3 条目后直接零重压下发，前端由后台 Worker 池并行解压并实时热注入渲染器直至 `assetsSettled=true`。
2. **贴图编辑器交互兼容**：
   - 场景主视口贴图上传 WebGPU 后即释放 CPU 像素以节省 Wasm 内存；当用户双击某张贴图打开贴图编辑器标签页时，若该贴图尚在工作区缓冲中则直接本地解码指定 Mip/通道，否则按需单次请求 `/.falx/cache/<platform>/<uid>.fcook` 并在 Worker 中解压供当前标签页交互使用；修改 `.meta` 保存后清除该 UID 旧工作区并重新拉取。
3. **错误处理与兼容性**：
   - 若某 `.fcook` 非 zstd 帧（如内建资产或旧缓存），Worker 解压器与 `CookedAsset::decode_auto` 均原样透传解析，不报错；若 zstd 数据损坏，解码返回明确错误并计入流式失败计数，不中断其余资产加载。
   - 若运行环境不支持 Web Worker（极端降级场景），前端自动回退将压缩字节直接交由主线程 `CookedAsset::decode_auto` 解压，保持功能可用。

### 技术设计

#### 整体方案

系统围绕「**单份 zstd 存储 → Keep-Alive 高速传输 → 后台 Worker 并行解压 → 零拷贝上 GPU 并释放 CPU 像素 → 零 React 整树重绘**」五段流水线协作：

```mermaid
sequenceDiagram
    participant UI as StatusBar / Workbench UI
    participant Stream as ProjectClient / file-system.js
    participant Pool as Zstd Worker Pool (4–6 Workers)
    participant Srv as StaticServer (Keep-Alive)
    participant Wasm as Editor / Web Runtime (Wasm)
    participant GPU as WebGPU GpuResourceCache

    Stream->>Srv: GET /.falx/cache/web/<uid>.fcook (cache: no-store, Keep-Alive)
    Srv-->>Stream: 单份 zstd .fcook 二进制 (零重压直出)
    Stream->>Pool: postMessage(compressedBuf, [compressedBuf])
    Pool-->>Stream: postMessage(rawFcookBuf, [rawFcookBuf])
    Stream->>Wasm: input(rawFcookBuf) -> editor_apply_cooked_asset / mount decode
    Wasm->>Wasm: take_input() 零拷贝解码 + 仅查新依赖 O(1)
    Stream-->>UI: 节流 100ms 更新独立 streamProgressStore (其余面板 0 重绘)
    Wasm->>GPU: 帧绘制上传 Texture / IBL -> 成功后释放 AssetStore CPU 像素
```

#### 关键结构

- **统一压缩 `.fcook` 载荷**：
  - 魔数判别：前 4 字节为标准 zstd 帧魔数 `[0x28, 0xB5, 0x2F, 0xFD]` 视为压缩帧，解压后为标准 `FLXTEX01` / `FLXMSH01` / `FLXIBL01` / `FLXMAT01` / `FLXSCN03` / `FLXANM01` 载荷；不引入自定义封装头。
  - `falx-build` 编码：`DiskCooker` 与 `LazyCooker` 写入磁盘缓存或 `.fpak` v3 条目时统一用 `zstd`（level 3）压缩，`CacheIndexEntry.byte_len` 与 `content_hash` 记录磁盘实际存储的 zstd `.fcook` 字节数与哈希，`COOKER_VERSION` 升级为 `4`。
- **独立 `falx-zstd-decoder` Wasm 模块与 Worker 池**：
  - 轻量独立 crate（仅依赖 `ruzstd` 与 `wasm-bindgen`），导出单一 `decode_zstd(input: &[u8]) -> Result<Vec<u8>, JsValue>`，产物体积控制在 ~50 KiB 量级；
  - 共享 JS Worker 宿主模块（`zstd-worker.js` / `zstdPool.ts`）管理固定大小 Worker 池、FIFO 任务队列、Transferable `ArrayBuffer` 往返、魔数快速直通（非 zstd 不进 Worker）以及 `dispose()` 生命周期清理。
- **GPU 上传后释放 CPU 像素的 `AssetStore` 槽位**：
  - `AssetStore` 中纹理与 IBL 槽位维护 `(version: u64, payload: Option<Arc<T>>)`：`GpuResourceCache` 在成功调用 `upload_texture` / `upload_ibl` 后按 `(uid, version)` 回调释放 `payload`，同时保留 `version` 供 `needs_upload` 比对与阴影 Alpha-Mask 版本追踪（`queue.rs`）使用；热更新新版本时重新写入 `(version + 1, Some(new_arc))`。
- **`StaticServer` Keep-Alive 调度**：
  - 将固定 8 线程阻塞池调整为有界高并发连接处理（如上限 64 个并发连接、每连接 Keep-Alive 复用循环与 5 秒空闲读超时、显式响应 `Connection: keep-alive` / `Connection: close`），并正确处理 `Content-Length` 边界以支持同一 TCP 连接连续服务多个 `.fcook` 请求。
- **前端状态订阅拆分**：
  - 新增极简 `useStreamProgressStore` 专供状态栏进度展示；`ProjectClient.emitProgress()` 按 ~100 ms 节流（`settled` 切换时立即推送）；清理工作台面板对 `useEditorStore()` 的无 selector 整库订阅。

#### 实现流程

1. **构建与存储阶段**：`falx-build` 在 `DiskCooker::cook_uid_bytes` 与 `pak.rs` 打包路径统一执行 `zstd` 压缩写盘/写包；`falx-runtime` 的 `CookedAsset::decode_auto` 与 `CookedAsset::decode` 接入 `ruzstd` 透明解压（含 Native / Android 后台 `AssetIO` 线程）。
2. **服务端 HTTP 层**：`StaticServer` 启用 HTTP/1.1 Keep-Alive 循环与有界并发连接管理；`ProjectServer` 与 `falx-web-server` 保持现有路由不变，直接流式返回单份 zstd `.fcook` 字节。
3. **Web 端流水线**：
   - `falx-cli build`、`editor_dev` 与 `export --platform web` 同步产出并分发 `zstd-decoder.js`、`zstd-decoder_bg.wasm` 与 `zstd-worker.js`；
   - 编辑器 `ProjectClient` 与 Web Player `file-system.js` 均在 `fetch(..., { cache: "no-store" })` 后交由共享 `ZstdWorkerPool` 并行解压，主线程仅接收已解压的原始 `.fcook`；
   - 编辑器主线程调用 `editor_apply_cooked_asset` 时经 `take_input()` 零拷贝移交字节并仅增量解析新到达资产的直接依赖，不再全表重扫 `loaded_keys`；
   - 渲染线程上传 `Texture` / `IBL` 到 WebGPU 后立即释放 `AssetStore` 中对应 CPU 像素缓冲；贴图编辑器按需拉取单张贴图进入有界活跃预览槽（最多 4 张）。

### 预估改动面

- **压缩与构建层（`engine/tools/resource-build/`、根 `Cargo.toml` / `Cargo.lock`）**：引入 `zstd`（构建/服务端压缩）与 `ruzstd`（纯 Rust 全平台解压），升级 `COOKER_VERSION` 为 4，统一单份 zstd `.fcook` 写入与 `.fpak` v3 打包。
- **运行时与网络层（`engine/runtime/`）**：`fileloader/cooked.rs` 接入 `ruzstd` 自动解压；`scene/assets.rs` 与 `render/cache.rs`、`render/features/forward/queue.rs` 支持 GPU 上传后释放 Texture/IBL CPU 像素并保留版本号；`platform/http_server.rs` 升级 HTTP/1.1 Keep-Alive 与有界高并发连接池；`application/browser.rs` 新增 `take_input()` 零拷贝接口。
- **轻量 Web Worker 解码器（新增轻量 Wasm crate + `engine/launchers/web/host/` + `engine/tools/cli/` 构建/导出脚本）**：构建并分发独立 `zstd-decoder` Wasm 与 Worker 宿主脚本，接入 Web Player `file-system.js` 与开发/生产编辑器静态产出。
- **编辑器 Wasm 与前端（`engine/editor/`、`engine/editor/ui/`）**：`editor_web.rs` / `asset_ops.rs` 改用 `take_input()`、消除 O(N²) `loaded_keys` 重扫并适配释放后按需读取；前端接入 `ZstdWorkerPool`、拆分 `streamProgress` 独立 store 与 100 ms 节流、收窄面板 selector，确保 `cache: "no-store"` 全程零持久化缓存。
- **测试与文档（`engine/tools/` 测试套件、`docs/wiki/engine/architecture.md`）**：更新 Rust 单测、Host/CLI/Playwright E2E 回归、补充大工程本机与 1 Gbps 限速模拟基准验证，并更新项目 Wiki 架构页。

## 验收

- **画质与无损一致性**：任意资产类型（`Texture`/`Mesh`/`Ibl`/`Material`/`Scene`/`AnimationClip`）经 `zstd` 写入 `.fcook` 或 `.fpak` v3 后由 `CookedAsset::decode_auto` 解码 → 解压载荷与未压缩编码逐字节一致，向后兼容旧未压缩 `.fcook`；`cargo test --workspace` 与 `wasm32` / `pc-vulkan` / `aarch64-linux-android` 跨端检查全通过。
- **单份磁盘存储与体积缩减**：`examples/college-office` 重新 Cook 后检查 `.falx/cache/web/` 与网络总传输量 → 磁盘仅保留单份 zstd `.fcook`（无 `.gz` 旁路），全部 469 个场景 `.fcook` 传输总量 `<= 780 MiB`（较 1,675 MiB 缩减 > 53%）；通过大工程审计脚本实测磁盘文件清单与 HTTP 字节统计。
- **零前端缓存与零原图暴露**：在无头浏览器中打开 `examples/college-office` 并二次刷新 → 全部 `.fcook` 与 `/api/*` 请求均为 `no-store`，IndexedDB / Cache API / 资产级 `localStorage` 写入为 0，原始源图/模型请求为 0，`manifest.json` 请求为 0；通过 Playwright 网络与存储审计断言验证。
- **本机全量加载速度**：本机（`127.0.0.1`）在服务端热缓存态下分别通过 `falx-cli serve` 与 `falx-cli editor` 打开 `examples/college-office` → 首帧 `psoWarm < 2 秒`，全部 469 个资产收敛 `assetsSettled=true` 耗时 `< 5 秒`；通过 Playwright 基准脚本连续 2 轮冷浏览器实测记录。
- **1 Gbps 局域网全量加载速度**：在 1 Gbps 带宽上限（100 MiB/s）条件下打开 `examples/college-office` → 全部 469 个资产收敛 `assetsSettled=true` 耗时 `< 10 秒`；通过带宽限速或真实局域网 Playwright 实测记录。
- **Wasm 内存与主线程流畅度**：`examples/college-office` 收敛完成后检查浏览器运行时指标 → Wasm 线性内存峰值 `< 450 MiB`（较 1,965 MiB 下降 > 75%），流式加载期间无 React 整树重绘长任务风暴；通过 Playwright + Chrome CDP CPU/内存采样实测验证。
- **四端回归与贴图交互兼容**：执行编辑器、独立 Web 发布服务（`FalxWebServer.exe` 加载 zstd `.fpak` v3）、贴图编辑器 Mip/通道预览与 Windows DX12 导出回归 → 全部断言通过且画质与交互零退化；运行 `node --test engine/tools/host.test.mjs engine/tools/cli.test.mjs engine/tools/browser.test.mjs engine/tools/optics.test.mjs` 全部通过。
- **项目 Wiki 同步**：实施完成后更新 [architecture.md](../wiki/engine/architecture.md) 反映单份 zstd `.fcook`、Worker 解压池、Keep-Alive 与 GPU 像素释放机制 → 结构与链接无错误；运行 `wiki-tool.mjs validate docs/wiki` 返回通过。
