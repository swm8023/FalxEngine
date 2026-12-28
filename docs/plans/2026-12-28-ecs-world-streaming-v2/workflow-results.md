# H2 · 真实工程和目标端

本工作树基线 `4412723`，G 新 UI 尚未合并。工作区、HTTP 服务、CPU、硬件读回、编辑器操作分别记账。仅在本工作树运行，未改原工程、原缓存和主仓库输出。

## 可复现的保存冲突，交集成

`engine/tools/cli/project_server/map_cache/save.rs` 的 `merge` 直接比较 `row.components.get(k)` 和 `v.as_ref()`。源端 `Document::normalize` 规范化为浮点值。JS 读写 JSON 把整数值浮点表示从 `0.0` 变为 `0`，在 `serde_json::Value` 层不同。两个样例均复现，控制组逐个保留浮点表示后通过，未改任何产品实现。

```powershell
$env:FALX_CLI = (Resolve-Path target/release/falx-cli.exe).Path
$env:FALX_CITY_JS_ROUNDTRIP = 'play'
node --test --test-name-pattern "isolates Play" engine/tools/web-compression.test.mjs
$env:FALX_CITY_JS_ROUNDTRIP = 'save'
node --test --test-name-pattern "isolates Play" engine/tools/web-compression.test.mjs
$env:FALX_CITY_JS_ROUNDTRIP = $null
node --test --test-name-pattern "isolates Play" engine/tools/web-compression.test.mjs
```

- 冷开后保持版本不变，移动 small-scene 实体 7 或 world-streaming-demo 实体 9 至 X=6400。普通 JS 编码使 POST /api/project/map Play 返回 500，PUT 保存返回 409，均报 `conflict [7]` 或 `conflict [9] falx.transform`。没有并发修改。代码位置见 `map_cache.rs::Request::apply`、`save.rs::merge` 和 `api_save_map`。
- 集成须复查 Web `editor_map_command` 的 Next、Save、Saved，桌面同名命令，及 G 传输层是否重编码请求体。包括 `MapRequest::ticket` 在序列化前后是否一致，避免只修比较却无法确认。以上 HTTP 复现不能证明未合并的页面必现。
- 对照组保留浮点形式，冷开分别编码 1、10 个 Cell，再开零编码、零写入。临时 Play 与正式版本分离，Play 后源文件逐字节不变。重发保存回执相同，旧版本仍可读，旧基线提交冲突，重开新服务均命中，保存 Cell 分别 2678、889 B，新 Play 读回与重开相同。入口和 Cell 的 no-store、ETag、304 均验证。此项验证工程服务，没有直接写 World。

## 星陨前线服务路径

在 `build/verification/ecs-v2-h-validation/starfall` 使用只读来源的独立副本，不包含原 .falx。通过 bootstrap 和 gameplay 索引定位入口与四个场景。只读服务在内存发布版本，平台各 4 个不同 Play 版本。机库 → daybreak → cinder → eclipse → 机库，前四次各编码 1 个常驻 Cell，返回机库命中且零编码，工程版本未变。表中为单次请求至收到入口的墙钟 ms，同机有并发编译。

| 平台 | front | daybreak | cinder | eclipse | 返回 |
|---|---:|---:|---:|---:|---:|
| Web | 186.87 | 790.38 | 542.46 | 668.19 | 30.79 |
| PC | 200.88 | 757.20 | 480.24 | 512.30 | 30.60 |
| Android | 202.18 | 654.07 | 523.92 | 574.36 | 33.29 |

每个入口实际读取约 1.4 KB。此表没有计入玩法模块、场景切换、资源就绪和帧呈现。

## Release 与各目标

Windows x64，Rust 1.99.0，Node 26.3.1，Android SDK 35 / Build Tools 35.0.1 / NDK 27.2.12479018。全部命令从本工作树根执行，清除 CARGO_TARGET_DIR、CARGO_BUILD_TARGET_DIR、CARGO_BUILD_BUILD_DIR 和 FALX_TEST_TARGET_DIR。使用本树 target，隔离副本只复制工程输入，不继承原缓存。

```powershell
$v = 'build/verification/ecs-v2-h-validation'
npm ci --offline --no-audit --no-fund
npm run editor:typecheck
cargo test --workspace --release --locked --no-fail-fast -- --test-threads=1
cargo build --release --locked -p falx-cli
$env:FALX_CLI = (Resolve-Path target/release/falx-cli.exe).Path
& $env:FALX_CLI build-editor-win --directory "$v/editor-win"
& $env:FALX_CLI build
& $env:FALX_CLI export --project "$v/small-export" --platform android --output "$v/small.apk"
cargo test --workspace --release --locked --features falx-shader-build/city-gpu --test dual_state_lightmap -- --ignored --test-threads=1
node --test --test-concurrency=1 engine/tools/host.test.mjs
$env:FALX_CITY_STARFALL = '1'
node --test --test-concurrency=1 engine/tools/web-compression.test.mjs
```

- 基线工作区 621 通过、20 忽略，TypeScript 通过。桌面端生成 FalxEditor.exe 及共享运行时 DLL，未启动桌面编辑器覆盖现用窗口。Web 和 Android 首次因沙箱拒绝 rust-lld、clang 失败，授权重试后生成 dist/editor 和 23,798,510 B 的 small-scene APK。small-export 是 small-scene 的独立副本。ADB 能列出设备，未获专用测试设备，未安装或接管用户设备，Android 运行、画面及弱网未测。
- 混合光照两条硬件用例 10.66 s 通过，覆盖 DX12 烘焙遮挡以及 Vulkan 双状态与独立页对照。单独构建并串行运行测试二进制，以上命令给出等价复现方法。
- host 11/11，压缩和服务 5/5。JS、Wasm、CSS、Shader 的 Brotli 和 gzip 还原一致。复用未变文件、修复损坏副本、跳过包数据，bootstrap 压缩协商和外部编辑后刷新通过。实测 503 → 截断 → 成功共三次，404 与主动取消各一次。覆盖 Range、条件请求、缩略图任务取消以及 Wasm 空原图启动。
- Shader 用例在 Edge headless 验证。指定对象连续断连四次后触屏重试，第五次恢复，其他对象仅取一次。刷新后重取，浏览无关材质不触发编译，打开检查器才拉取。增量编译、错误行反馈、材质清理和 GBuffer 检查通过。这里的故障注入仅覆盖本地 HTTP 和 Shader，无法代表真实移动网络。

## 浏览器的复现条件与范围

在上述同一终端设置 FALX_CLI。使用自有工程时只在验证目录准备副本。starfall 和 rain 各包含 project.toml、assets、settings、gameplay，来自独立工程的本机输入，不复制构建缓存。额外的工程自带端到端脚本需在 starfall 副本保留 tests 和 source/interface/layout.json。两项均按环境变量显式启用。缺少原工程无法从仓库独立重建。

```powershell
$env:FALX_CITY_STARFALL = '1'
$env:FALX_CITY_RAIN = '1'
node --test --test-concurrency=1 --test-name-pattern "Play and return|Shader downloads|Shader & Material 2.0 demo" engine/tools/browser.test.mjs
& $env:FALX_CLI serve --project "$v/starfall" --host 127.0.0.1 --port 0
# 用上条命令打印的实际端口，在另一个终端运行
node "$v/starfall/tests/editor.mjs" $port
```

- 现版 Web UI 在 Play 前等待 viewport 的 assetsSettled，确认尚未构建玩法。点击 Play 后等模块 200、playing 和资源稳定。Shift+Escape 后等 editing。分阶段计时从导航前算起，包含页面、服务、构建、测试等待和操作时间。首次小场景通过，流送与混合光照首次收到模块 422，独立工程的模块预检也得到 422，响应明示 rust-lld 权限被拒。授权后重跑。
- 单独复用 browser.test.mjs 的 single-project 用例，临时副本只取初始化至首次 psoWarm 和 assetsSettled、从导入 tiles.png 至恢复纹理策略，工作目录改到本任务目录，结束关闭本次浏览器和服务。该段 4.48 s 通过，覆盖平台默认 BC3、Auto、16 px 单图尺寸、Normal BC5、BC7、RGBA8、项目策略写盘与复原。没有运行该长用例剩余的导出、原生窗口与工程 ZIP 操作。

工作区最终重跑 621 通过、0 失败、26 默认忽略，editor:typecheck 重跑通过。新增的 6 个默认忽略用例需要城市数据或独立进程，详见[城市报告](city-results.md)。本树没有运行交互式桌面验收。

### WebGPU 页面

取各用例的首个通过轮次。

| 副本 | 编辑稳定 ms | Play 稳定 ms | 返回编辑 ms | fcook 成功数，编辑/Play/结束 |
|---|---:|---:|---:|---|
| small-scene | 1158 | 1295 | 1314 | 14/14/14 |
| world-streaming-demo | 1123 | 1360 | 15457 | 5/6/14 |
| After the Rain | 15110 | 16093 | 22242 | 714/716/716 |
| 星陨前线机库 | 3335 | 6703 | 6731 | 18/53/53 |

四者编辑阶段没有发起玩法构建。进入 Play 各一次 gameplay 索引和模块构建，两者均返回 200。混合光照在第一机位依次按 1、L、O，人工检查三次视口读回。车库暖光照亮摩托车、墙面与湿路，关灯后右侧反光消失，关门后车库与摩托车被遮住。未采集标准参考图误差。

星陨前线在首个 fcook 请求注入 300 ms 延迟和一次 503，同 URL 自动重试，随后机库日志 ready 6、pending 0，正常返回编辑。这条测试没有限制后续请求的带宽，也没有给战斗地图逐个断网。该工程的 UI 未接入 G。本轮真实 Web 页面的请求记录来自当前 bootstrap、document、catalog、gameplay 和 fcook 路径，版本化地图 POST、PUT 与对象 GET 在另一组服务测试中独立验证。

流送样例连续跑完 14 s 相机循环，靠近时 stage 4 为 13 个挂载盒、4 个展开组，撤离结束进入下一圈 stage 0 时为 2、0。数据层随接近开启、撤离关闭，驱逐计数为正。初版测试在 stage 6 开始即要求 0 个展开组，实测仍有 1 个。检查 gameplay/world_tour.rs 后确认该时刻相机才到 320 m，最后两秒还要退至 520 m。现等到下一圈第一个更新观察上一圈的提交结果，并验证盒数与展开组数一起下降。

### 星陨前线工程自带脚本

服务预检 web 模块 212198 B，再启动工程自带 tests/editor.mjs。走机库、装备和图鉴、三个任务、战斗 HUD、射击、翻滚、支援、画质与光照切换，再退出 Play。机库以及三张地图到达 ready 时依次为 6、184、169、159，pending 均为 0。每次回机库均再次 ready 6，pending 0。脚本记录 WebGPU 设备 1，绘制计数 67234，分组记录 100，错误 0。1280 × 720 下自带 GPU 断言通过，覆盖人物、虫体、地形材质，阴影、GBuffer、AO、运动与历史纹理。未跑可选的 15 镜头双光照巡游。未保存原工程内容、截图或抓取数据到 Git。

## 集成交接

- G 合并后在新 UI 完整走编辑态地图的打开、跨 Cell 移动、保存回执、重开、预览、进入与退出 Play。现版 UI 和 HTTP 版本化操作分开通过，不能代替该联测。特别检查整数浮点往返冲突以及旧版本回执。真实小场景与流送样例都已给出服务级复现。
- Windows 只验证编译及独立硬件测试。星陨前线 PC、Android 只验证工程服务 Play 版本。没有在这些平台运行该工程。WebGPU 离屏和浏览器结果不可推广至实体移动设备或桌面编辑器窗口。未测试真实公网丢包、移动端后台恢复、原工程原地保存、原用户进程重启。
- 16 项总验收与七篇 wiki 由集成统一处理。此分支不包含 UI、运行时、工程服务或样例修复。

2026-12-29 最后一次使用上面的浏览器筛选命令，6/6 通过，无跳过，耗时 79.15 s。以上测试均在本地副本，验证完清除任务目录。普通 JS 往返冲突用单独的环境变量复现，仍保留为未解决项。
