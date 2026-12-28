# H2 · 真实工程和目标端

本工作树基线 `4412723`，G 新 UI 尚未合并。工作区、HTTP 服务、CPU、硬件读回、编辑器操作分别记账。仅在本工作树运行，未改原工程、原缓存和主仓库输出。

## 集成前的冲突复现（2e6d0b0）

以下记录保留 H 独立验证时的条件。`FALX_CITY_JS_ROUNDTRIP` 仅适用于该历史提交。集成版默认验证普通 JSON 编码，详见文末的联合回归。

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

## 合并前的交接记录

- G 合并后在新 UI 完整走编辑态地图的打开、跨 Cell 移动、保存回执、重开、预览、进入与退出 Play。现版 UI 和 HTTP 版本化操作分开通过，不能代替该联测。特别检查整数浮点往返冲突以及旧版本回执。真实小场景与流送样例都已给出服务级复现。
- Windows 只验证编译及独立硬件测试。星陨前线 PC、Android 只验证工程服务 Play 版本。没有在这些平台运行该工程。WebGPU 离屏和浏览器结果不可推广至实体移动设备或桌面编辑器窗口。未测试真实公网丢包、移动端后台恢复、原工程原地保存、原用户进程重启。
- 16 项总验收与七篇 wiki 由集成统一处理。此分支不包含 UI、运行时、工程服务或样例修复。

2026-12-29 最后一次使用上面的浏览器筛选命令，6/6 通过，无跳过，耗时 79.15 s。以上测试均在本地副本，验证完清除任务目录。当时普通 JS 往返冲突用单独的环境变量复现，移交集成修复。

## G 与 H 合并后的联合回归

2026-12-29 在集成提交 `5e9256b` 加本次修复上，全部使用当前工作树根目录的 Release 产物和验证副本。上文记录的 H 独立验证可与本节分开复查。操作入口见[集成计划](plan-integration.md)。

### 工程设置、修改与重试

- 带 `root=1` 和工程版本且省略 `uid` 的请求只读工程设置、清单及相应引用。省掉占位几何 UID。未指定根请求时仍校验资源参数。分区地图的内容走版本化对象请求。
- 在原 CLI 复现两个样例的 Play 500 与保存 409 后，统一变更基值比较和保存回执的数字语义。只在比较、计算票据时将安全范围的整数值浮点数视为整数。嵌套对象、负零、小数差异、空值与缺失值、超出 JS 安全范围的 ID 均有测试。客户端使用普通 `JSON.stringify`。
- 按上文服务测试命令复跑 5/5。两个样例均通过临时 Play、丢回执重试与重开，实际基值差 0.125 仍返回 409，原文件不变。小场景和流送样例的保存 Cell 分别为 2678 B、889 B，重开均命中。星陨前线的 Web、PC 和 Android 版本各查四张地图，回机库均命中且零编码。
- 工作区 Release 全量 623 项通过，0 失败，26 项默认忽略。额外的大城和 GPU 验证见[城市记录](city-results.md)。all-targets 检查和 TypeScript 通过，前端 49 项通过，默认跳过的 1 项实连分四组运行。宿主 11/11。重建 Web 静态编辑器的 15 个文件均生成 Brotli 和 gzip 两份，Windows 编辑器构建通过。Android 小场景 APK 23835374 B，仅验证导出。

### 层级、选中和保存

按[界面计划](plan-g-ui.md)的三项环境变量，在同一台机器串行运行以下命令。两端使用本机隔离服务，端口 19367 和 19368。

```powershell
$env:FALX_G_UI = '1'
foreach ($native in '0','1') {
  $env:FALX_G_NATIVE = $native
  foreach ($mode in '0','1') {
    $env:FALX_G_READONLY = $mode
    node --test engine/editor/ui/src/core/mapWorkbench.test.mjs
    if ($LASTEXITCODE -ne 0) {throw 'Map workbench failed'}
  }
}
```

- Edge WebGPU 和 Windows WebView2 各自读写、只读四组均通过。Web 首次 Map POST 返回 503 后恢复。灰项单击没有请求，聚焦时分别记录 6 个相关请求。浏览档位不改版本、不拉几何。各档标出当前、目标与预取，路径从已有目录获得。中央塔切至 LOD1，几何为 cube，已提交材质末位在读写组为 7、只读组为 4。
- 两端读写组把实体 9 的 X 从 18 改到 6400，和塔楼共享槽、LOD1 例外一起保留，未保存时进入 Play。暂停中可选中，停止后恢复塔楼及修改。保存得到新版本。Web 刷新页面再验证覆盖，两端均从灰项重新聚焦，读回 X 为 6400。Windows 未重启整个宿主。

### 四个工程和星陨前线实测

按上文筛选命令复跑 6/6，84.94 s。导航后，空 World 的资源队列可以在首个地图请求前报告 settled。旧的单条件读数只拿到了 bootstrap 和 document，已弃用。四份样例都需要外部资产，测试现等首个成功的 fcook 响应、层级出现、待办归零、着色器就绪和管线预热完成，随后记录编辑阶段。进入 Play 与退出也等到队列与管线就绪。

| 独立副本 | 编辑就绪 ms | Play 就绪 ms | 返回编辑 ms | fcook 200 数，编辑/Play/结束 |
|---|---:|---:|---:|---|
| small-scene | 2376 | 5099 | 5122 | 14/28/28 |
| world-streaming-demo | 2482 | 2737 | 16842 | 3/4/12 |
| After the Rain | 16495 | 16726 | 22876 | 714/716/716 |
| 星陨前线机库 | 3762 | 4307 | 4336 | 18/53/53 |

计时从导航开始累计，包含操作、页面重载和测试等待，fcook 响应数也累计，未包含版本化地图请求。单轮本机服务数据，未限速。小场景在编辑后将实体 7 的 X 由 0 改为 2，保存、刷新并读回后才启动。四个工程进入 Play 前均未构建玩法，Play 各构建一次。流送样例完整漫游中挂载盒从 13 降至 2，展开组从 4 降至 0，观察到驱逐和数据层切换。混合光照样例的三个画面分别显示车库暖灯与湿路反射、熄灯、关门遮挡。星陨前线首个 fcook 注入 300 ms 和一次 503，同一请求重试成功。

在星陨前线隔离副本独立运行 `tests/editor.mjs`。机库、daybreak、cinder、eclipse 依次 ready 6、184、169、159，pending 全为 0，每次回机库均恢复 6 和 0。装备、图鉴、战斗 HUD、射击、翻滚、支援与画质操作通过。WebGPU 记录 1 台设备、70082 次绘制和 95 组，错误 0。1280 × 720 下角色、虫体、地形、GBuffer、阴影、AO、运动与历史纹理断言通过。

本次未运行独立工程的可选 15 机位巡游、Android 实机、真实公网、持续断网或原工程原地保存。上述实连覆盖 Web 和 Windows 编辑器，两者的完整操作范围见各节。独立工程的实际玩法与材质只在 Web 上复验。
