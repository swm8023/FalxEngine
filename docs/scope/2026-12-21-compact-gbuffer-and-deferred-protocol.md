> 由 scope skill 于 2026-12-21 生成
> 状态：已批准 2026-12-21
> 读者：实施 Agent 与审阅者

# 紧凑 GBuffer 布局与可扩展延迟着色协议

## 目标

当前 FalxEngine 延迟渲染管线对主视图和平面反射捕获使用 4 张或 6 张全 `Rgba16Float` GBuffer（每像素 32 B / 48 B），在 GBuffer 中通过 FP16 位技巧塞入 15-bit `ObjectID` 与 15-bit `MaterialID`、第二套几何法线 `GeomNormal` 以及烘焙光/自发光载荷，并将延迟路径硬编码限定在内置 `lit` Shader，导致显存与带宽开销高（主视图+平面捕获瞬态池约 222 MiB）、6-RT 扩展布局超出 WebGPU 默认 32 B/sample 与 16 采样纹理限制、超过 32768 槽位时整视图退回 `TiledForward`、且自定义 Shader 无法进入统一延迟管线。

本次改造旨在将延迟渲染重构为固定 **4×32-bit GBuffer（16 B/px）+ BasePass 直出 `MRT 0 SceneColor`** 的低带宽架构，移除 `ObjectID/MaterialID` 随机查表、`GeomNormal` 独立存储与 `4/6 RT` 动态变体，并建立公共 `falx::gbuffer` 着色器协议使自定义 Shader 可接入延迟管线，同时保持对旧 Shader 库与未声明 Deferred Pass 的自定义 Shader 向后兼容。

## 决策基线

### 需求决策

- **固定 4-RT 低带宽目标**：桌面与 WebGPU 统一使用固定 4 张 32-bit GBuffer（16 B/px）加 `MRT 0 SceneColor`，彻底移除 `deferred_layered` / `tiled_lighting_layered`（6-RT）动态变体，并在不请求 WebGPU 扩展附件/纹理上限的前提下覆盖所有支持的延迟材质。
- **主视图与平面捕获的 `SceneColor` 格式**：主视图 `SceneColor` 在设备支持时使用 `Rg11b10Ufloat`（4 B/px），不支持时自动回退 `Rgba16Float`（8 B/px）；平面捕获 `PlanarColor` 保持 `Rgba16Float`（8 B/px）以无损保存 `.a` 中的反射深度与透镜有符号距离。
- **零 `ObjectID/MaterialID` 与零槽位上限**：Lighting Pass 不再读取持久化 `ObjectBuffer` / `MaterialBuffer`，移除 32768 槽位上限导致的整视图 `TiledForward` 降级。
- **逐像素复杂材质与自定义 Shader 扩展**：
  - 通过 4-bit `ShadingModelID`（16 个槽位）与 40~48 bit 逐像素扩展/自定义通道完整覆盖逐像素贴图驱动的 ClearCoat（含独立清漆法线）、Cloth/Sheen、Anisotropic（含清漆与逆反射组合）、Foliage/Subsurface、SpecularTint/薄膜干涉/逆反射。
  - 开放公共 `falx::gbuffer` 打包协议，允许工程自定义 `.shader.toml` 声明 `[passes.deferred]` 进入延迟管线；未声明 `[passes.deferred]` 的自定义 Shader（如既有风格化前向 Shader）继续自动路由至 `ForwardOpaqueExtras`。
  - 极少数单像素同时组合多种互斥贴图通道（无法装入单一 ShadingModel 通道布局）的材质按 Draw 回退至等深度 `ForwardOpaqueExtras`（共享 `LightTiles`），不触发整视图降级或新增 MRT。
- **向后兼容**：旧版 Cooked Shader 库缺少新 Deferred/Lighting 变体时继续沿用既有的 `TiledForward` / `Forward` 回退语义；`LightingPath` 枚举（`Forward` / `TiledForward` / `DeferredPrimary` / `Deferred`）对外行为保持不变。
- **明确不做**：本轮不切换全引擎 Reversed-Z（保持 `Depth32Float` Standard-Z）；本轮不实现 Android Mobile 3-RT Subpass Memoryless 路径（但 `GBuffer A/B/C` 布局与未来 3-RT 保持同源）；本轮不实现 Deferred Decals（后续走 DBuffer Decal 路线）。

### 技术决策

- **BasePass 直出 `SceneColor`（对标 UE `MRT 0`）**：BasePass 在 `PrePassVelocity` 与 `PostPreAo`（GTAO）之后执行，直接计算 HDR `Emissive + BakedDiffuse（含 baked_scale、contact AO 与清漆衰减）+ Unlit` 写入 `MRT 0 SceneColor`，Planar 捕获同步将 `opaque_alpha` 写入 `PlanarColor.a`；`TiledLighting` 与 `PlanarLighting` 使用新增 RHI 混合态 `Blend::AdditiveRgb`（仅写 RGB、保留 Alpha）叠加直接光与动态 IBL/反射。
- **方案 2A 通道排布（全 32-bit，零 FP16 GBuffer，零跨 RT 拆位）**：
  - `GBuffer A`（`Rgb10a2Unorm`，4 B）作为 TopLayer 存放 `Oct 10+10` 着色法线、`10-bit` 独立 Roughness 与 `2-bit` 标志（`ReceiveShadow`、`HasBake`），使 SSR 等屏幕空间读取只需采样 1 张纹理（4 B/px）。
  - `GBuffer B`（`Rgba8UnormSrgb`，4 B）存放硬件 sRGB `BaseColor.rgb` 与线性 8-bit `MaterialAO / StaticAO`。
  - `GBuffer C`（`Rgba8Unorm`，4 B）存放 `Metallic`、`Specular/F0`、`ExtParam`（按 ShadingModel 复用，`DefaultLit` 直接存独立 8-bit `BakedContactAO`）与 `ShadingModelID (4b) | SelectiveFlags (4b)`。
  - `GBuffer D`（`Rgba8Unorm`，4 B）存放 32-bit `CustomData`，**`DefaultLit` 在 Lighting Pass 跳过读取 `GBuffer D`**（实际读带宽仅 12 B/px）。
- **无 `GeomNormal` 替代方案**：
  - ClearCoat 独立清漆法线写入 `GBuffer D.ba`（`Oct 8+8`）。
  - Planar 镜面朝向判定（`dot(geom_n, plane) >= 0.95` 与距离阈值）前移至 BasePass，通过 `C.a` 3-bit `MirrorSlot`（`0=无, 1..4=plane0..3`）门控，Lighting `@group(0)` 通过 128 B `PlanarReceiver` Uniform 数组读取最多 4 个去重反射平面。
  - Shadow Caster（`ShadowDepth` / `ShadowMask`）启用 RHI `DepthBias` 常量与斜率偏移；Lighting Pass 通过 `Depth32Float` 3-tap min-diff 重建几何法线并附加 `dot(depth_n, shading_n)` 细轮廓回退保护，用于阴影接收面偏移/斜率、阴影终止线 `front_horizon`、RectLight 背面防漏光、GTAO 方向性 Specular Occlusion 与 SSR 起点偏移。
- **Canonical Deferred `@group(0)` 与 `DontCare` 附件访问**：新增 `CanonicalPassKind::Deferred` 统一内置 `lit` 与自定义 Deferred Shader 的 `@group(0)` 布局（`view`、`brdf_lut`、`ibl_sampler`、`screen_ao`），整个几何 BasePass 严格仅绑定一次 `@group(0)`；`GBuffer A/B/D` 使用 `AttachmentAccess::WriteOverwrite`（自动推导 `LoadOp::DontCare`），仅 `SceneColor` 与 `GBuffer C` 执行清屏。
- **WebGPU 基线兼容约束**：BasePass 固定 5 个 Color Attachments（主视图 20 B/sample、回退/Planar 24 B/sample，均满足 `≤ 32 B/sample` 且 `≤ 8` 附件）；`TiledLighting` 采样纹理数固定 16 张（满足 `≤ 16` 基线限制）。

## 设计视图

### 功能设计

1. **主视图不透明与镂空表面渲染**
   - 渲染顺序维持 `Shadow → PrePassVelocity (Depth32F + Velocity) → PostPreAo (GTAO) → PlanarCaptures → LightTiles → BasePass (GBuffer) → TiledLighting → ForwardOpaqueExtras → Skybox → OpaqueSnapshot → Transparent → PostProcess/ToneMap`。
   - **BasePass**：复用 `PrePass` 深度（`DepthCompare::Equal`，只读深度），同步输出 `SceneColor`（自发光、烘焙漫反射与 Unlit 辐射度）和 `GBuffer A/B/C/D`。不透明材质仍无 `discard` 以保留 Early-Z；`AlphaMode::Mask` 走 `USE_ALPHA_MASK=true` 变体。
   - **TiledLighting**：全屏单次绘制，按 `depth >= 1.0` 提前剔除天空像素，按 `GBuffer C.a` 中 `ShadingModelID == 0` 提前剔除 Unlit 像素，按 `ShadingModelID == 1` 跳过 `GBuffer D` 采样；结合 `LightTiles`、阴影图、IBL、GTAO、SSR 与最多 4 组平面反射计算直接光与动态间接光，经 `Blend::AdditiveRgb` 累加至 `SceneColor`。
2. **平面反射与发散透镜捕获**
   - `PlanarGBuffer` 输出 `PlanarColor (Rgba16Float)` 与同构 `GBuffer A/B/C/D`：`opaque_alpha`（反射深度 `2 + 1/w` 或透镜有符号距离）直接写入 `PlanarColor.a`；发散透镜近/远场标记写入 `GBuffer C.a` bit 4（复用主视图的 `MirrorSlot` 位段，捕获视图无镜面接收器）；房间外大气雾按线性拆分到 BasePass（背景/烘焙/自发光段）与 LightingPass（直接光/IBL 段）保持数学等价。
   - `PlanarLighting`（及发散透镜的 `PlanarLightingFar`）以 `Blend::AdditiveRgb` 叠加至 `PlanarColor`，完整保留 `PlanarColor.a`。
3. **复杂材质与自定义 Shader 行为**
   - 内置 `lit` 材质按所启用的逐像素贴图/特性自动归类至对应 `ShadingModelID`（`Unlit / DefaultLit / ClearCoat / Cloth / Anisotropic / Foliage / SpecularTint`）；若单一不透明/镂空材质同时启用互不兼容的多组扩展贴图（例如清漆独立法线贴图与织物光泽贴图共存），仅该材质对应绘制自动落入 `ForwardOpaqueExtras`。
   - 工程自定义 `.shader.toml` 声明 `[passes.deferred]`（`role = "deferred"`）且引入 `falx::gbuffer` 输出标准 `GBufferOutputs` 时，自动与内置 `lit` 合并进入同一 `GBuffer` RenderPass；未声明 `[passes.deferred]` 或依赖自定义顶点位移导致无法复用预深度的材质分别按既有规则走 `ForwardOpaqueExtras` 或 `Forward`。
4. **失败与降级处理**
   - 设备不支持 `Rg11b10Ufloat` 渲染附件时，主视图 `SceneColor` 无感降级为 `Rgba16Float`（BasePass 24 B/sample 仍满足 WebGPU 基线）。
   - 设备不支持 5 Color Attachments 或旧 Shader 库缺少 `deferred` / `tiled_lighting` 入口时，视图自动降级为 `TiledForward` 或 `Forward`，确保正常出图。

### 技术设计

#### 整体方案

系统按 `rhi ← render/graph ← render/scene_draw ← render/features ← render/pipeline` 单向分层协作，配合 `fileloader::shader` 与 `falx-shader-build` 维护编译期与运行期单一布局真相源：

```mermaid
flowchart LR
    Pre["PrePassVelocity<br/>Depth32F + Velocity"] --> AO["PostPreAo (GTAO)<br/>ScreenAO + BentNormal"]
    Pre --> Tiles["LightTiles (16x16 CS)"]
    AO --> Base["BasePass (GBuffer)<br/>Canonical Deferred @group(0)<br/>MRT0 SceneColor + GBuffer A/B/C/D"]
    Base -- "MRT0: HDR Emissive+Baked+Unlit+Alpha<br/>A/B/C/D: 固定 16 B/px (无 ID / 无 GeomNormal)" --> Light["TiledLighting<br/>AdditiveRgb -> SceneColor<br/>DefaultLit 跳过 D (12 B/px)<br/>PlanarReceiver Uniform (4 slots)"]
    Tiles --> Light
    Base -. "多叶互斥贴图 / 无 Deferred 入口<br/>按 Draw 等深度补画" .-> Extra["ForwardOpaqueExtras"]
    Light --> Sky["Skybox / Snapshot / Transparent / Post"]
```

- **RHI 层**：扩展纹理格式、渲染能力、RGB 累加混合、Shadow 深度偏移与异构 MRT 目标列表，保持 WebGPU / DX12 / PC Vulkan / Android Vulkan 统一语义。
- **Shader 构建与 ABI 层**：引入 `falx::gbuffer` 共享 WESL 模块与 `CanonicalPassKind::Deferred`，保证离线 DXIL/SPIR-V/WGSL 编译与运行时 `PipelineCache` 生成完全一致的 `@group(0)` 与 MRT 绑定布局。
- **渲染特性层**：`GBuffer` 资源封装 4 张固定格式瞬态纹理并结合 `SceneColor` 组成 5-MRT BasePass；`TiledLighting` 移除 `surfaces`（`lit_materials`/`lit_objects`）绑定并引入 `PlanarReceiver` Uniform；`queue.rs` 移除 `layered` 分支、`INDEX_LIMIT` 槽位门控与 `is_builtin_lit` 硬编码。

#### 关键结构

##### 1. Attachment 与通道位定义（固定 4×32-bit GBuffer + `MRT 0 SceneColor`）

| MRT | 名称 | 格式 | 字节 | 通道分配 | BasePass 访问 |
|---|---|---|---:|---|---|
| `@location(0)` | `SceneColor` | 主视图 `Rg11b10Ufloat`（回退 `Rgba16Float`）；Planar `Rgba16Float` | 4 / 8 | `RGB`: HDR `(Emissive + BakedDiffuse + Unlit) * exposure`；`A`: Planar `opaque_alpha` | `WriteClear(clear)` |
| `@location(1)` | `GBufferA` | `Rgb10a2Unorm` | 4 | `R10`: `oct(N).x`；`G10`: `oct(N).y`；`B10`: `Roughness`；`A2`: `bit0=ReceiveShadow, bit1=HasBake` | `WriteOverwrite` |
| `@location(2)` | `GBufferB` | `Rgba8UnormSrgb` | 4 | `RGB`: `BaseColor`（硬件 sRGB）；`A`: `MaterialAO`（`DefaultLit`/`ClearCoat`）或 `StaticAO`（其余模型） | `WriteOverwrite` |
| `@location(3)` | `GBufferC` | `Rgba8Unorm` | 4 | `R`: `Metallic`（SSS 时为 `Curvature`）；`G`: `Specular`（`F0 = 0.08 * Specular`，`SpecularTint` 时为 `F90`）；`B`: `ExtParam`；`A`: `[3:0]=ShadingModelID, [6:4]=MirrorSlot (0=无, 1..4=plane0..3；Planar 时 bit4=DivergingFar), [7]=SelectiveFlag` | `WriteClear([0; 4])` |
| `@location(4)` | `GBufferD` | `Rgba8Unorm` | 4 | `RGBA`: 32-bit `CustomData`（按 `ShadingModelID` 解释；`DefaultLit` 光照不读取） | `WriteOverwrite` |

##### 2. `ShadingModelID` 多路复用表

| ID | 名称 | `B.a` | `C.rg` | `C.b` (`ExtParam`) | `GBufferD (RGBA8)` | `C.a[7]` (`SelectiveFlag`) |
|---:|---|---|---|---|---|---|
| `0` | `Unlit` | — | — | — | 不读不写 | `0` |
| `1` | `DefaultLit` | `MaterialAO` | `Metallic`, `Specular` | `BakedContactAO (horizon)` | **Lighting 跳过读取** | `0` |
| `2` | `ClearCoat` | `MaterialAO` | `Metallic`, `Specular` | `CoatWeight` | `R`: `CoatRoughness`；`G`: `BakedContactAO`；`BA`: `Oct8×2 CoatNormal` | `1` = 使用 `D.ba` 作为 `coat_n`；`0` = 默认混合法线 |
| `3` | `Cloth` | `StaticAO` | `Metallic=0`, `Specular` | `Translucency` | `RGB`: `sqrt(SheenColor)`；`A`: `SheenRoughness` | `1` = 启用旧标量 `cloth_sheen` 兼容路径 |
| `4` | `Anisotropic` | `StaticAO` | `Metallic`, `Specular` | `Anisotropy` | `R`: `TangentAngle/(2π)`（相对 `BuildOrthonormalBasis(N)`）；`G`: `CoatWeight`；`B`: `CoatRoughness`；`A`: `Retro` | `1` = 叠涂清漆 |
| `5` | `Foliage / Subsurface` | `StaticAO` | `Curvature`, `Specular` | `Translucency / Opacity` | `RGB`: `sqrt(SubsurfaceColor)`；`A`: `BackScatter` | 保留 |
| `6` | `SpecularTint / Film` | `StaticAO` | `Metallic`, `F90` | `Retro` | `RGB`: `sqrt(ColoredF0)`（薄膜干涉已折入 F0）；`A`: `CoatWeight` | 保留 |
| `7..14` | 预留扩展 | `StaticAO` | 16-bit 基础 | 8-bit 扩展 | 32-bit 自定义（Hair / Eye / Toon / 项目扩展） | 自定义 |

##### 3. RHI 与 Shader 协议接口

- **RHI 增量**：
  - `gfx::Format` 增加 `Rgb10a2Unorm`、`Rg11b10Ufloat`；`gpu::Capabilities` 增加 `rg11b10ufloat_renderable: bool`。
  - `gfx::Blend` 增加 `AdditiveRgb`（颜色 `One + One`，Alpha `Zero + One`，`ColorWrites::COLOR`）。
  - `gfx::DepthState` 增加 `bias: DepthBias`（`constant: i32`、`slope_scale: f32`、`clamp: f32`，默认零值；Shadow Pass 设置非零斜率与常量偏移）。
  - `PipelineKey` 支持按 Pass 角色或显式颜色目标格式切片构建异构 MRT `ColorTarget` 列表（`Deferred` 为 `[scene_color_fmt, Rgb10a2Unorm, Rgba8Srgb, Rgba8, Rgba8]`）。
- **Canonical Deferred `@group(0)`**：
  - `@binding(0) view: View`
  - `@binding(1) brdf_lut: texture_2d<f32>`
  - `@binding(2) ibl_sampler: sampler`
  - `@binding(3) screen_ao: texture_2d<f32>`
- **`TiledLighting` `@group(0)`**：
  - 移除 `lit_materials`、`lit_objects`、`gb_spec_sheen`、`gb_coat_fiber`；新增 128 B Uniform `planar_receivers`（4 组 `{ plane: vec4<f32>, transform: vec4<f32> }`）；绑定 `gb_a`、`gb_b`、`gb_c`、`gb_d` 与其余 12 张既有光照/阴影/IBL/深度/速度/反射纹理（合计精确 16 张采样纹理）。
- **公共 WESL 模块 `falx::gbuffer`**：
  - 导出 `SHADING_MODEL_*` 常量、`GBufferOutputs`、`SurfaceGBufferInput`、`DecodedGBuffer`、`pack_gbuffer`、`unpack_gbuffer_c`、`unpack_gbuffer_ab`、`unpack_gbuffer_d`、`oct_pack`、`oct_unpack`、`build_orthonormal_basis`、`encode_tangent_angle`、`decode_tangent_angle`、`reconstruct_geom_normal`。

#### 实现流程

1. **视图准备与材质路由**：
   - 运行时依据 `caps.rg11b10ufloat_renderable` 确定主视图 `SceneColor` 格式（`Rg11b10Ufloat` 或 `Rgba16Float`），`PlanarColor` 固定 `Rgba16Float`；判定延迟能力只需检查 `max_color_attachments >= 5`、`max_color_attachment_bytes_per_sample >= 24`、`max_sampled_textures_per_shader_stage >= 16` 及 `deferred`/`tiled_lighting` 入口存在。
   - 遍历材质时不再检查 `is_builtin_lit` 或 `INDEX_LIMIT`：对任意 Opaque/Mask 材质，若其 Shader 在 `ShaderIndex` 中解析出 `PassTag::Deferred` 且非透射、且内置 `lit` 不存在跨 ShadingModel 互斥贴图组合，则进入主 `GBuffer` 队列；否则单材质回退 `ForwardOpaqueExtras`。
   - 取消 `FrameRendererLists::surfaces` 对 `lit_materials` / `lit_objects` 的跨 Pass 透传，改为在 Lighting Pass 准备 4 组 `PlanarReceiver` Uniform 数据。
2. **Shadow Pass 与 PrePass**：
   - `ShadowFeature` 保持既有顶点流与绘制调度，PSO 启用 `DepthBias` 常量与斜率偏移以消除无 `GeomNormal` 下的自阴影粉刺。
   - `PrePassVelocity` 与 `PostPreAo` 保持原有执行顺序，确保 `GBuffer` 执行前 `Depth32Float` 与 `screen_ao` 均已就绪。
3. **BasePass (`GBuffer` / `PlanarGBuffer`)**：
   - 绑定一次 Canonical Deferred `@group(0)`（含 `view`、`brdf_lut`、`ibl_sampler`、`screen_ao`），遍历不透明与镂空绘制列表（含内置 `lit` 与自定义 Deferred Shader）。
   - 片元阶段评估材质，将 `Emissive + BakedDiffuse（含 contact AO、多散射能量与清漆衰减）+ Unlit`（Planar 捕获同时叠加雾基底并把 `opaque_alpha` 写入 `.a`）直接输出到 `@location(0) SceneColor`；将表面 BRDF、ShadingModel 与按需编码的 `CustomData` 通过 `falx::gbuffer::pack_gbuffer` 输出到 `@location(1..=4)`。
   - 主视图中若当前物体为平面反射接收器且满足距离与 `dot(geom_n, plane) >= 0.95`，写入 `MirrorSlot = slot + 1`，否则写 `0`。
4. **Lighting Pass (`TiledLighting` / `PlanarLighting` / `PlanarLightingFar`)**：
   - 先采样 `reflection_depth`，若 `depth >= 1.0` 立即 `discard`；随后读 `gb_c`，若 `ShadingModelID == 0` 或发散透镜 `DivergingFar` 标志与当前场不匹配立即 `discard`。
   - 读取 `gb_a`、`gb_b`，仅当 `ShadingModelID > 1` 时读取 `gb_d`；通过 3-tap min-diff 从 `reflection_depth` 重建受轮廓阈值保护的几何法线，根据 `MirrorSlot` 索引 `planar_receivers` 与对应 `plane0..3` 采样平面反射。
   - 遍历 `LightTiles` 局部灯、主方向光与动态 IBL/SSR，将最终辐射度以 `Blend::AdditiveRgb` 累加到 `SceneColor`（Planar 捕获保留 `.a` 且仅叠加经透射率衰减后的光照段）。
5. **后续 Pass 与清理**：
   - 紧接执行 `ForwardOpaqueExtras`、`Skybox`、`OpaqueSnapshot`、`Transparent` 与后处理/色调映射（其中 `OpaqueSnapshot`、`TAA`、`ToneMap` 仅读取 `SceneColor.rgb`，兼容 `Rg11b10Ufloat`）。
   - 同步清理 `wgpu_device` 中专为 6-RT 请求 48 B/sample 与 18 纹理的特殊上限逻辑，并更新 `docs/wiki/engine/architecture.md`。

### 预估改动面

- **RHI 层（`engine/runtime/rhi/`）**：新增 `Rgb10a2Unorm`、`Rg11b10Ufloat`、`Blend::AdditiveRgb`、`DepthBias` 及 `Capabilities::rg11b10ufloat_renderable`，清理 wgpu 6-RT 特化上限请求。
- **Shader 构建与 ABI 层（`engine/tools/shader-build/`、`engine/runtime/fileloader/`、`engine/assets/shaders/`）**：新增 `gbuffer.wesl`（`falx::gbuffer`）与 `CanonicalPassKind::Deferred`，重构 `lit.wesl` / `lit.shader.toml` 移除 6-RT 变体与 `ObjectID/MaterialID` 查表，更新 `TiledLighting` 绑定与深度重建几何法线。
- **渲染管线与特性层（`engine/runtime/render/`）**：更新 RenderGraph 字节估算、异构 MRT PSO 构建、`GBuffer` 瞬态纹理创建与 `DontCare` 策略、`queue.rs` 材质分类与自定义 Deferred 路由、`forward.rs` / `planar.rs` / `shadow.rs` / `pipeline.rs` 的 `SceneColor` 格式选择与 `PlanarReceiver` Uniform 绑定。
- **测试与验证范围**：RHI 格式/混合/偏移单测、Shader 编译与反射跨平台（WGSL/DXIL/SPIR-V）单测（含自定义 `[passes.deferred]` Shader 编译与 Canonical `@group(0)` 校验）、RenderGraph/Pipeline 回归与回退测试、WebGPU/DX12 实机抓帧（验证 MRT 格式、瞬态池显存下降、无校验错误及与 Forward 基线的画质误差对照）。
- **Wiki 目标**：更新 `docs/wiki/engine/architecture.md`（同步最新 4×32-bit GBuffer 布局、BasePass→`SceneColor` 流程、`falx::gbuffer` 自定义 Shader 延迟接入协议与 WebGPU 基线要求）。

## 验收

- **紧凑 GBuffer 与 `SceneColor` 带宽目标**：主视图与平面捕获的延迟 Pass 绑定固定 5 个颜色目标（主视图 `Rg11b10Ufloat + Rgb10a2Unorm + Rgba8Srgb + Rgba8 + Rgba8` 合计 20 B/sample；Planar 与无 `Rg11b10Ufloat` 回退合计 24 B/sample），纯 GBuffer 为 16 B/px 且 `GBuffer A/B/D` 使用 `DontCare` 加载，瞬态显存与单次 GBuffer 写入字节数较现状 32 B/48 B 下降至少 50% → RenderGraph 快照与 RenderDoc 抓帧中各 Pass RT 格式、LoadOp 及瞬态池统计符合预期；以 Rust 单元测试及 RenderDoc 抓帧核查为证据。
- **WebGPU 基线兼容与零 6-RT 变体**：移除 `deferred_layered` 与 `tiled_lighting_layered` 后，BasePass 附件字节 ≤ 24 B/sample、附件数 = 5，`TiledLighting` 采样纹理数 ≤ 16，且不包含 `lit_objects`/`lit_materials` 绑定 → 离线 Shader 反射测试与 WebGPU/DX12/Vulkan 三端编译校验全部通过；以 `falx-shader-build` 跨平台反射测试与 WebGPU 测试套件为证据。
- **移除槽位上限回退**：场景持久化对象槽或材质槽超过 32768 时不再因 ID 编码限制降级整视图至 `TiledForward` → 构造超过 32768 槽位索引的队列测试仍保持 `LightingPath::Deferred`；以新增运行时单元测试为证据。
- **内置 Lit 全特性与极端复合材质回退**：`DefaultLit`（含 Lightmap + Emissive + `BakedContactAO` + Planar 反射）、`ClearCoat`（含逐像素贴图权重/粗糙度/独立清漆法线）、`Cloth/Sheen`、`Anisotropic`（含叠清漆）、`Foliage`、`SpecularTint/薄膜/逆反射` 与 `Unlit` 均在固定 4-RT 布局下正确着色，且仅单像素互斥多叶贴图组合按 Draw 回退 `ForwardOpaqueExtras` → 对比 `Forward` 路径输出无明显画质退化、无自阴影粉刺与背面漏光，发散透镜与平面反射透明通道精确一致；以编码往返单测、渲染队列分类测试及实机画面对照为证据。
- **自定义 Shader 接入 Deferred 与向后兼容**：工程自定义 `.shader.toml` 声明 `[passes.deferred]` 并引入 `falx::gbuffer` 时与内置 `lit` 共享 Canonical Deferred `@group(0)` 并进入同一 `GBuffer` Pass；未声明 `[passes.deferred]` 的自定义 Shader（含现有风格化 Shader）与旧 Shader 库继续无错降级运行 → 自定义 Deferred Shader 编译、PSO 布局共享及回退路径全部通过；以新增 Shader 构建测试与运行时管线回归测试为证据。
- **文档同步**：实现验收通过后 `docs/wiki/engine/architecture.md` 准确反映新 GBuffer 布局、ShadingModel 协议与自定义 Shader 延迟接入机制 → 文档核对无过时 4/6-RT `RGBA16F` 或 15-bit ID 描述；以最终文档 diff 核查为证据。
