> 由 scope skill 于 2026-12-11 生成
> 状态：已批准 2026-12-11
> 读者：实施 Agent 与审阅者

# UE Tiengen 真实美术资产导入与项目自有 Shader 全链路打通

## 目标

当前 FalxEngine 仓库内置的样例工程（`examples/small-scene/`）仅包含极简程序化网格与贴图，难以充分检验新版浏览器编辑器的多目录资源浏览、缩略图缓存与真实美术资产渲染效果；同时，引擎对工程自有 Shader（`assets/**/*.shader.toml` + `.wesl`）的支持存在三处断点：CLI 未收集材质引用的自定义 Shader、Runtime 前向管线未按材质 `shader` UID 路由变体、浏览器编辑器尚不支持热编译工程自有 WESL Shader。

本次任务旨在：
1. 在**完全只读、不改动本地 UE/P4 仓库**的前提下，编写可复用的无头 UE5 Python 导出脚本，从本地 `E:/C7/MainlineNoEngine/Client/C7.uproject` 导出 `Tiengen` 混合资产包并组装为本地展示工程 `examples/tiengen-demo/`（加入 `.gitignore`，保护公司 P4 美术资源不入 Git 历史且不影响 `examples/small-scene/` 基准测试）。
2. 全链路打通项目自有 Shader（`.shader.toml` + `.wesl`）从资源注册、CLI 跨平台编译（Web WGSL / DX12 DXIL / Vulkan SPIR-V）、Runtime `PbrRenderer` 按材质 `shader` UID 路由渲染、到浏览器编辑器自动热编译预览与材质 Shader 选择的完整闭环，并在 `examples/tiengen-demo/` 中以真实自有 Shader 跑通验证。

## 决策基线

### 需求决策

- **本地展示工程隔离策略**：新建本地目录工程 `examples/tiengen-demo/` 并将其加入 `.gitignore`；不修改 `examples/small-scene/` 的既有基准资产与回归测试，确保公司内部 UE 美术资源不进入 Git 仓库。
- **UE Tiengen 混合资产大礼包范围**：
  - 资产来源：本地 `E:/C7/MainlineNoEngine/Client/Content/Arts/Environment/`（由匹配 BuildId 的 `D:/UE/kgcode-release-c7/Engine/Binaries/Win64/UnrealEditor-Cmd.exe` 无头导出，严禁修改 UE 工程任何文件）。
  - 资产组合（约 12–15 个静态网格 + 独立 PBR 贴图 + HDRI）：覆盖湖畔地标（如祭台、雕像、灯柱、雕刻树、岩石、装饰件）与城区建筑模块（商铺门面、柱子、转角、石阶），按自由目录树分类放置（`assets/models/lake/`、`assets/models/building/`、`assets/textures/`、`assets/materials/`、`assets/env/`、`assets/shaders/`、`assets/scenes/`）。
  - 体积控制：导出 `.glb` 时将烘焙贴图分辨率上限控制在 512×512（独立贴图与 HDRI 亦控制在浏览器友好尺寸），确保在浏览器 WebGPU 编辑器中流畅加载、快速生成 `.falx/thumbnails/` 缩略图。
  - 场景组装：提供完整可浏览的 `assets/scenes/main.scene.toml`（合理缩放对齐米制单位、布光与环境 IBL、层级分组），通过编辑器「工程 ▾ → 打开本地目录…」即可直接打开、编辑、保存并命中 `.falx/thumbnails/` 缓存。
- **可复用导出工具**：在仓库保留无头 UE Python 导出脚本（`engine/tools/ue-export-tiengen.py`），支持通过命令行参数指定 UE 工程路径与输出目录，方便后续按需追加导出更多资产。
- **项目自有 Shader 全链路能力**：
  - 工程内 `assets/**/*.shader.toml` + `.wesl`（支持 `import engine::...` 复用引擎公共 PBR 模块）可被 `.material.toml` 通过 `shader = "<uid>"` 引用。
  - 在 `examples/tiengen-demo/assets/shaders/` 中提供至少 1 套真实项目自有 Shader（如 `tiengen_stylized.shader.toml` + `tiengen_stylized.wesl`，在引擎 PBR 基础上叠加风格化边缘光/石雕表面增强效果）并绑定到部分 Tiengen 材质上，与默认内置 `Lit` 材质同场景混用渲染。
  - 浏览器编辑器在打开含自定义 `.shader.toml` 的工程时，自动调用本地 CLI 同源接口编译并热加载最新 `shaders.fshader`；在材质检查器中提供 `Shader` 下拉选择器（可切换内置 `Lit` 与工程自定义 Shader 并实时刷新视口）。
- **明确不做**：
  - 不将 `examples/tiengen-demo/` 中的 UE 美术二进制资产提交到 Git 仓库。
  - 不在浏览器 WASM 内直接内置离线 WESL/Naga 编译器（浏览器编辑器通过同源 CLI 服务编译，离线时优雅回退内置 `Lit`）。
  - 不改变现有 `Lit` PBR 4-Pass 的 uniform/texture 绑定槽位约定（自定义前向 Shader 遵循同一组绑定约定以直接接入 `ForwardOpaquePass`）。

### 技术决策

- **UE 无头导出链路**：使用 `D:/UE/kgcode-release-c7/Engine/Binaries/Win64/UnrealEditor-Cmd.exe` 搭配 `-run=pythonscript -script=... -nop4 -nosourcecontrol -unattended`，调用内置 `GLTFExporter`（`unreal.GLTFExporter.export_to_gltf` + `GLTFExportOptions` 设定 `bake_material_inputs`、`default_material_bake_size = 512`）导出标准 `.glb`，并导出选定 `Texture2D` / `TextureCube` 为 `.png` / `.hdr`（必要时对导出结果执行坐标轴/缩放校验，确保 `falx-build` 的 `import_gltf` 与 `import_texture` 100% 兼容）。
- **`ShaderLibrary` UID 路由扩展（向后兼容）**：
  - `falx_runtime::fileloader::shader::ShaderLibrary` 增加 `#[serde(default)] pub shader_uids: BTreeMap<String, String>`（映射规范化 `AssetUid` 字符串至 `variant.shader` 清单路径），保持现有版本 1 `.fshader` 解码完全向后兼容。
  - `PbrShaders::forward()` 接收材质的 `shader: AssetUid`，优先按 `shader_uids` 查找对应 `variant.shader` 的 `forward_opaque` 变体；找不到时自动回退至内置 `engine/lit.shader.toml`（保障离线或未编译状态下永不黑屏崩溃）。
- **CLI 自定义 Shader 编译与同源服务接口**：
  - `engine/tools/cli/project_assets.rs` 的 `project_shader_library()` 扫描工程中 `.material.toml` 所引用的自定义 `.shader.toml` 与注册表中的自定义 Shader，为其按需展开变体（`USE_BASE_COLOR_TEXTURE` / `USE_ALPHA_MASK` 等）并调用 `falx_shader_build::build_assets` 编译至 Web WGSL / DX12 DXIL / Vulkan SPIR-V，写入 `library.shader_uids`。
  - `falx-cli editor` 新增同源 `POST /api/shaders/compile` 路由（复用与 `/api/export/*` 相同的同源 `Origin` 安全校验与输入大小限制），接收工程 ZIP 字节流并返回 Web 目标的 `shaders.fshader` 二进制。
- **前端自动热编译与材质 Shader 选择器**：
  - `WasmEngineBridge` 封装 `compileProjectShaders()`：当 `state.assets` 含有非内置 `ShaderLibrary`（`.shader.toml`）时，打包当前工程 ZIP 请求 `POST /api/shaders/compile`，成功后将响应字节流通过 `editor_load_shaders` 热注入 WebGPU 渲染器；失败时输出告警日志并平滑回退内置 `Lit`。
  - `InspectorPanel` 的材质编辑器区域增加 `Shader` 选择下拉（内置 `Lit` + 工程内全部 `ShaderLibrary` 资产），并在 `ContentBrowserPanel` 过滤器中补齐 `ShaderLibrary`（Shader）类型筛选。

## 设计视图

### 功能设计

#### 1. UE Tiengen 资产导出与本地样例工程组装
- 执行 `engine/tools/ue-export-tiengen.py` 无头脚本：
  - 只读加载 `E:/C7/MainlineNoEngine/Client/C7.uproject`，按预设资产清单导出湖畔地标与城区建筑静态网格至 `examples/tiengen-demo/assets/models/{lake,building}/*.glb`，导出选定贴图至 `assets/textures/*.png` 与环境贴图至 `assets/env/*.hdr`。
  - 若某些 UE 贴图或 CubeMap 无法直接输出标准 `.hdr`/`.png`（如受压缩格式或导出器限制），脚本记录明确日志并按预设候选回退到同目录可用资产，确保最终导出清单完整且均能通过 `falx-cli cook` 校验。
- 组装目录工程 `examples/tiengen-demo/`：
  - `project.toml`、`settings/render.toml`（配置合理多 `.fpak` 分包规则 `shared.fpak` + `game.fpak`）、`scripts/README.txt`。
  - `assets/shaders/tiengen_stylized.shader.toml` + `tiengen_stylized.wesl`（工程自有 PBR 风格化 Shader）。
  - `assets/materials/*.material.toml`（部分引用内置 `Lit`，部分引用 `tiengen_stylized.shader.toml` 的 `AssetUid`）。
  - `assets/scenes/main.scene.toml`（包含方向光、点光、Environment IBL、MainCamera、湖畔地标组与城区建筑展示组，形成完整可旋转欣赏的微缩场景）。
  - 运行 `falx-cli cook --directory examples/tiengen-demo --platform web` 生成 `.falx/registry.json`、`.falx/manifest.json`、伴生 `.meta` 与懒构建缓存。

#### 2. 项目自有 Shader 全链路体验
- **CLI 工具链**：
  - `falx-cli inspect --project <dir> --platform <web|dx12|vulkan>` 清晰列出工程自有 `.shader.toml` 及其编译出的全部变体；
  - `falx-cli pack` 与 `falx-cli export` 自动把自定义 Shader 的目标字节码（Web WGSL / DX12 DXIL / Vulkan SPIR-V）打入对应平台产物，导出的独立 Web/DX12 播放器按材质 `shader` UID 渲染出与内置 `Lit` 截然可区分的视觉效果。
- **浏览器编辑器**：
  - 打开包含自定义 `.shader.toml` 的工程（本地目录、ZIP 或 HTTP 目录）后，编辑器自动请求 `/api/shaders/compile` 热加载工程 Shader 库，视口立即生效；
  - 双击材质打开材质标签页后，右侧属性面板可自由切换 `Shader`（内置 `Lit` ↔ 项目自定义 Shader），切换瞬间通过间接句柄原地热更新视口材质与渲染管线；
  - 资源浏览器可按 `Shader` 类型筛选查看 `.shader.toml` 资产。

#### 3. 失败处理与边界收敛
- 本地 `/api/shaders/compile` 不可达（如静态部署无本地 CLI 服务）或自定义 `.wesl` 语法报错时：编辑器记录清晰 Error/Warn 日志，视口保持既有内置 `Lit` 管线继续渲染，不崩溃、不黑屏。
- `/api/shaders/compile` 收到非法 ZIP 或跨源 `Origin` 请求时，分别返回 `400` 与 `403`，与 `/api/export/*` 安全策略一致。
- 导出 UE 资产时若个别资产缺失或超限，脚本显式打印跳过的资产路径并继续处理其余资产；不产生任何对 UE/P4 目录的写入或 checkout。

### 技术设计

#### 整体方案

```mermaid
flowchart TB
    subgraph Export["只读 UE 导出工具链"]
        Py["engine/tools/ue-export-tiengen.py"]
        UE["UnrealEditor-Cmd (kgcode-release-c7)"]
        UEProj["E:/C7/MainlineNoEngine/Client/C7.uproject"]
        Py --> UE --> UEProj
    end

    subgraph Demo["本地样例工程 (examples/tiengen-demo/, .gitignore)"]
        Models["assets/models/{lake,building}/*.glb"]
        Tex["assets/textures/*.png & env/*.hdr"]
        CustomShader["assets/shaders/tiengen_stylized.{shader.toml,wesl}"]
        Mats["assets/materials/*.material.toml (shader = UID)"]
        Scene["assets/scenes/main.scene.toml"]
    end

    subgraph Engine["FalxEngine 自有 Shader 链路"]
        Build["falx-cli project_shader_library()"]
        Api["falx-cli POST /api/shaders/compile"]
        Lib["ShaderLibrary (variants + shader_uids)"]
        Pbr["PbrRenderer / PbrShaders::forward(shader_uid, ...)"]
        UI["Editor UI (Auto Compile + Material Shader Selector)"]
    end

    UE --> Models
    UE --> Tex
    CustomShader --> Build
    Mats --> Build
    Build --> Lib --> Pbr
    UI -->|"POST ZIP"| Api --> Build
    Api -->|"shaders.fshader"| UI --> Pbr
```

#### 关键结构

- **`ShaderLibrary` 路由字段**（`engine/runtime/fileloader/shader.rs`）：
  - `#[serde(default)] pub shader_uids: BTreeMap<String, String>`：将规范化 `AssetUid`（含内置 `builtin_uids::lit_shader()` 与工程内自定义 `.shader.toml` UID）映射到 `ShaderVariant.shader` 路径。
- **`PbrRenderer` 管线键与前向选择**（`engine/runtime/render/pbr_renderer.rs`）：
  - `PbrShaders::forward(self, shader_uid: AssetUid, use_base_color_texture: bool, use_alpha_mask: bool, double_sided: bool) -> Result<PipelineKey>`。
  - `PbrRenderer::draw()` 在按材质/子网格合批或选管线时传入 `material.shader`，按 `shader_uids` 解析目标 shader 路径，优先匹配该 shader 的 `forward_opaque` 变体，未命中时回退至 `engine/lit.shader.toml`。
- **CLI 编译接口与路由**（`engine/tools/cli/project_assets.rs`、`export.rs`、`cli.rs`）：
  - `project_shader_library()` 收集所有自定义 `.shader.toml`（来源：`.material.toml` 引用 + `registry` 注册表中的非内置 `ResourceKind::ShaderLibrary`），按该 shader 声明的材质变体维展开 `ShaderRequest` 并填充 `library.shader_uids`。
  - `export::request()` 增加路由 `"/api/shaders/compile"`：校验同源与输入体积、解析 ZIP 为 `DirectoryProject`、执行 `project_shader_library(root, &project, ShaderTarget::Web)` 并返回 `library.encode()` 字节流。

#### 实现流程

1. **打通项目自有 Shader 全链路（可独立自动化验证，不依赖本机 UE 文件）**：
   - 在 `falx-runtime` 中扩展 `ShaderLibrary::shader_uids` 与 `PbrShaders::forward(shader_uid, ...)` 路由与回退逻辑，补充单测覆盖“多 Shader 变体精确路由 + 缺失回退”。
   - 在 `falx-cli` 中扩展 `project_shader_library()` 收集工程自有 `.shader.toml` + `.wesl` 并生成目标平台变体；新增同源 `/api/shaders/compile` 路由与单元/集成测试（含 400/403 安全检查与自定义 WESL 编译校验）。
   - 在 `engine/editor/ui/` 中接入打开工程自动编译工程 Shader 并热加载（`editor_load_shaders`），在 `InspectorPanel` 材质编辑器添加 `Shader` 下拉选择，在 `ContentBrowserPanel` 过滤器添加 `ShaderLibrary`。
2. **编写 UE 无头导出脚本并生成 `examples/tiengen-demo/`**：
   - 将 `/examples/tiengen-demo/` 加入 `.gitignore`。
   - 编写 `engine/tools/ue-export-tiengen.py`，以只读无头方式调用 `D:/UE/kgcode-release-c7/Engine/Binaries/Win64/UnrealEditor-Cmd.exe` 导出 12–15 个 Tiengen 湖畔 + 城区建筑模型（512px 贴图烘焙上限）、独立 PBR 贴图与 HDRI 环境贴图。
   - 创建 `examples/tiengen-demo/` 的工程清单、项目自有 Shader（`tiengen_stylized.shader.toml` + `tiengen_stylized.wesl`）、材质与组装场景 `main.scene.toml`。
3. **端到端验证与视觉自检**：
   - 运行 `falx-cli inspect`、`falx-cli cook`、`falx-cli export --platform web`（及 Windows DX12 导出）验证 `examples/tiengen-demo/` 全资产与自定义 Shader 完整编译打包通过。
   - 使用 Playwright 启动本地 `falx-cli editor` 打开 `examples/tiengen-demo/`，验证自动触发 `/api/shaders/compile`、真实 UE 资产与自有 Shader 在 WebGPU 视口渲染无报错、资源浏览器多目录与缩略图缓存正常，并截图目视自检。

### 预估改动面

- **忽略规则与导出工具**：`.gitignore`（忽略 `/examples/tiengen-demo/`）；`engine/tools/` 新增可复用 UE 无头 Python 导出脚本；本地生成 `examples/tiengen-demo/` 目录工程（不入 Git）。
- **Runtime 渲染与着色器库**：`engine/runtime/fileloader/`（`ShaderLibrary` 新增 `shader_uids` 路由表）、`engine/runtime/render/`（`PbrRenderer` 按材质 `shader` UID 路由前向管线与回退）。
- **CLI 与编译服务**：`engine/tools/cli/`（`project_shader_library` 收集编译项目自有 `.shader.toml` + `.wesl`，编辑器服务新增同源 `/api/shaders/compile` 端点）。
- **编辑器前端**：`engine/editor/ui/`（打开工程自动热编译自定义 Shader、材质检查器 `Shader` 下拉选择、资源浏览器类型过滤补齐 `ShaderLibrary`）。
- **测试与 Wiki**：`cargo test --workspace`（新增自定义 Shader 收集、UID 路由与 `/api/shaders/compile` 测试）、`npm run test:host`、`npm run test:browser`、针对 `examples/tiengen-demo/` 的 `inspect`/`cook`/`export`/Playwright 实测验证，并更新 `docs/wiki/engine/architecture.md`。

## 验收

- 本地样例工程隔离与导出脚本 → `.gitignore` 忽略 `/examples/tiengen-demo/`，本地生成完整可打开的 `examples/tiengen-demo/`（含 12–15 个 Tiengen 湖畔/建筑 `.glb`、独立贴图、HDRI、项目自有 `.shader.toml`+`.wesl` 与组装 `main.scene.toml`），且 UE/P4 仓库零修改；证据：磁盘文件清点、`git status` 与 `p4 opened`（或无修改确认）。
- 项目自有 Shader 跨平台编译与 Runtime 路由 → 包含自定义 `.shader.toml` + `.wesl`（且 `import engine::pbr_lighting`）的工程在 `falx-cli inspect` / `export` 中为 Web（WGSL）与 DX12（DXIL）/ Vulkan（SPIR-V）正确编译并写入 `ShaderLibrary::shader_uids`，`PbrRenderer` 按材质 `shader` UID 路由到自定义前向管线（未找到时安全回退内置 `Lit`）；证据：Rust 单元测试 + `falx-cli inspect --project examples/tiengen-demo` 与导出日志。
- 编辑器自动热编译与材质 Shader 切换 → 本地 `falx-cli editor` 提供同源 `POST /api/shaders/compile`（非法输入 400、跨源 403、合法含自定义 Shader 工程返回 200 `.fshader`）；编辑器打开 `examples/tiengen-demo/` 自动热加载自定义 Shader 并正确渲染，材质编辑器可切换内置 `Lit` 与自定义 Shader 实时生效；证据：Playwright 自动化验证、浏览器零 `pageerror` 与渲染截图目视自检。
- 全套回归与文档同步 → 原有 `examples/small-scene/` 与 `examples/pbr/` 全链路回归全部通过，`docs/wiki/engine/architecture.md` 已同步自有 Shader 路由与编辑器热编译机制；证据：`cargo test --workspace`、`npm run editor:typecheck`、`npm run test:host`、`npm run test:browser` 全部通过。
