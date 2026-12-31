> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：实施 Agent 与审阅者

# 主线 5：Morph Target 面部形变、Dual-Quaternion 蒙皮与 FBX 导入

## 目标

补齐 FalxEngine 在面部表情/融合变形、近景写实防扭转塌陷蒙皮以及主流 DCC 行业格式导入上的三大高阶能力：贯通 glTF/FBX 的 Morph Target（BlendShape）全链路、在 Compute 蒙皮管线提供可选 Dual-Quaternion Skinning（DQS），以及在宿主机 `falx-build` 引入 `ufbx` 实现开箱即用的 Binary/ASCII FBX 完整导入。

## 决策基线

### 需求决策

- Morph Target 必须与现有 GPU Compute 蒙皮、双缓冲速度场（TAA/Motion Blur）、主线 2 的 `AnimCurves` 与主线 3 的 `FLXANM02` 量化压缩无缝衔接，使角色表情动画、嘴型同步与曲线驱动面部形变开箱可用。
- Dual-Quaternion Skinning（DQS）作为按网格/部件可选开启的蒙皮模式（默认保持 LBS 兼容并保留非均匀缩放骨骼表现），避免无条件替换 LBS 破坏带非均匀缩放的特效/风格化骨骼。
- FBX 导入仅在宿主机构建链（`#[cfg(not(target_arch = "wasm32"))]`）引入 `ufbx` crate 并允许更新 `Cargo.lock`；`falx-runtime` 与 `wasm32`/Android 运行时保持 100% 纯 Rust，不引入任何 C/C++ 运行时依赖。
- 物理布娃娃、布料模拟与 Motion Matching 明确不在本主线范围内。四端验收沿用主线 1 约定（包含最终 Android ARM64 APK 构建、v2/v3 签名、16 KiB 对齐与四端 `.fpak` 字节一致校验）。

### 技术决策

- **Morph Target 全链路架构**：
  - **资产层**：在 `MeshAsset` 中新增稀疏存储的 `MorphTargets`（仅保存非零增量顶点的 `(vertex_index, delta_position, delta_normal, delta_tangent)` 与目标名称表），在 `FLXANM02` 中新增 `TrackProperty::MorphWeight` 量化浮点权重轨道；glTF 导入完整解析 `primitives[].targets`、`mesh.weights` 与 `"weights"` 动画通道。
  - **运行时与绑定**：在 `Player` 与 `SkinPose` 旁建立轻量 `MorphWeights(Arc<[f32]>)`（由动画片段 Morph 轨道、姿态图 `AnimCurves` 同名映射及 Gameplay `player.set_morph(name, weight)` 按优先级合成），与 `SkinPart` 一同按当前显示 LOD 网格的 Morph 名称表重映射。
  - **GPU Compute 融合**：在合批 Compute 蒙皮着色器（`skinning.wesl`）进入骨骼蒙皮之前，按当前活跃非零 Morph 权重累加顶点位置/法线/切线增量，再进入 LBS 或 DQS 骨骼变换并写入双缓冲 `deformed` VB，天然获得完整的面部/形变像素速度场与阴影一致性；`SkinBounds` 同步将 Morph 极端包络并入动态包围盒避免表情大幅形变被错误剔除。
- **Dual-Quaternion Skinning（DQS）变体**：
  - 通过 `SkinPart` / 网格材质配置 `SkinMode { Linear, DualQuaternion }` 选择着色器变体或分支；
  - 对非缩放/刚性骨骼在 CPU 打包调色板时支持转换单位双四元数（8 个 `f32` / 关节，比 `mat4x4` 减半带宽）并在 Compute 阶段执行最短路径半球对齐的双四元数混合（含旋转与平移提取及精确法线/切线旋转）；若某关节携带非均匀缩放则自动走安全回退或先剥离缩放再施加 DQS，防止体积畸变。
- **宿主机 `ufbx` FBX 导入管线**：
  - 在 `engine/tools/resource-build/` 以 `#[cfg(not(target_arch = "wasm32"))]` 封装 `import_fbx.rs`，使用 `ufbx` 解析 Binary 与 ASCII `.fbx`：自动归一化坐标系至 Falx 右手 `+Y` 上 / `+Z` 前与米制单位、正确烘焙 FBX `PreRotation`/`PostRotation`/`GeometricTransform`/Pivot、提取多子网格材质槽与 UV/切线、构建 `Rig`/`Skin` 权重（支持 >4 骨骼影响）、提取 BlendShape Deformer 为稀疏 `MorphTargets`、按动画 Stack/Layer 采样烘焙为标准 TRS + Morph 轨道；
  - 复用 `registry/animation.rs` 既有确定性子资产 UID 与三级重导身份匹配机制（`唯一原名` → `(原名, track_hash)` → `唯一 track_hash`），确保 `.fbx` 重导入不破坏已有 `.animgraph.json` 与场景引用。

## 设计视图

### 功能设计

- **面部表情与形变动画**：导入带 BlendShape 的 `.glb` 或 `.fbx` 角色后，其面部动画轨道自动参与状态机、分层遮罩、姿态图混合与 `FLXANM02` 压缩；玩法也可通过 `player.set_morph("blink", 1.0)` 或 `AnimCurves` 实时叠加眨眼、口型与受击表情，TAA、阴影与平面反射全部正确呈现。
- **无塌陷写实关节蒙皮**：对写实人物躯干/手臂部件开启 `DualQuaternion` 模式后，前臂 150° 扭转或肩部大幅抬举不再出现“糖果纸”体积塌陷，同时调色板带宽减半。
- **开箱即用 FBX 资产流**：美术直接将 Maya / 3ds Max / Blender / Mixamo 导出的 `.fbx`（含网格+骨架+蒙皮+Morph+动画或纯动画 `.fbx`）拖入 `assets/`，资源注册与 Cook 流程与 `.glb` 一致，重导改关键帧或重排顺序保持 UID 稳定。

### 技术设计

#### 整体方案

主线 5 以“上游归一化 + 下游最小扩展”为设计原则：FBX 在导入层 `falx-build` 即被完整归一化为与 glTF 完全同构的内部中间表示（`ImportedModel` / `MeshAsset` / `AnimationClipAsset`），因此运行时、Cook 压缩、ECS、动画图与编辑器无需区分资产来源是 `.glb` 还是 `.fbx`。Morph Target 与 DQS 复用主线 1 的合批 Compute 蒙皮管线，在单一 `skinning.wesl` 着色器族中以关键字/管线变体零额外 Pass 完成“Morph 叠加 → LBS/DQS 骨骼蒙皮 → 双缓冲输出”。

#### 关键结构

- **`MorphTargets`（稀疏存储）**：`names: Vec<String>`、`default_weights: Vec<f32>`、`target_offsets: Vec<u32>`、`deltas: Vec<MorphDelta>`（`vertex_index: u32`, `dp: [f32; 3]`, `dn: [f32; 3]`, `dt: [f32; 3]`），上传为只读 Storage Buffer，零权重或无 Morph 的网格完全跳过绑定与读取。
- **`DualQuat` 调色板格式**：`struct DualQuat { real: [f32; 4], dual: [f32; 4] }`（32 B/关节），Compute 端逐顶点累加时以主权重的 `real` 为基准做点积符号翻转（`dot < 0` 取反），防止反号双四元数抵消，再归一化还原旋转与平移。
- **`FbxImportAdapter`（宿主机专用）**：基于 `ufbx` 的无状态解析器，配置 `ufbx_axes_right_handed_y_up` + `unit_meters = 1.0` + `space_conversion = modify_geometry`，统一输出 `MeshAsset`、`Rig`、`MorphTargets`、`MaterialSpec` 与 `AnimationClipAsset` 目录和 `track_hash`。

#### 实现流程

1. **FBX / glTF 统一导入流**：资产扫描识别 `.fbx`（宿主机）与 `.glb`/`.gltf` → `import_fbx` / `import_gltf` 提取规范化几何、蒙皮权重、稀疏 `MorphTargets` 与 TRS + Morph 动画轨道 → 走统一 `registry/animation.rs` 三级身份重导分配稳定 UID → Cook 编码为带二进制 `Rig`/稀疏 Morph 的 `MeshAsset` 与 `FLXANM02` 压缩片段。
2. **运行时 Morph 与 DQS 求值流**：`Player::solve_on` 同步混合骨骼姿态、Morph 轨道与同名 `AnimCurves`/Gameplay 覆写 → `commit_palettes` 按显示 LOD 重映射骨骼调色板（LBS 写 `Mat4`，DQS 写 `DualQuat`）与 `MorphWeights` → 合批 Compute Pass 先按活跃 Morph 权重叠加顶点增量再执行 LBS/DQS 蒙皮，写入 `deformed` 当前缓冲供 Velocity/GBuffer/Shadow/Planar 共享读取。

### 预估改动面

- **导入与资源构建模块**（`Cargo.toml`、`Cargo.lock`、`engine/tools/resource-build/`）：宿主机引入 `ufbx`、新增 `import_fbx.rs`、扩展 `import_gltf.rs`/`gltf_animation.rs`/`registry/` 支持 Morph Target 与 `.fbx` 注册重导。
- **格式与运行时动画模块**（`engine/runtime/fileloader/cooked.rs`、`engine/runtime/animation/`）：`MeshAsset` 稀疏 `MorphTargets`、`FLXANM02` Morph 权重轨道、`Player` Morph 混合与 Gameplay 接口、`SkinPart` 的 `SkinMode`。
- **渲染与着色器模块**（`engine/runtime/render/skinning*`、`engine/assets/shaders/system/skinning.wesl`、`engine/tools/shader-build/`）：Compute Morph 预叠加、DQS 着色器变体、`SkinBounds` Morph 包络保守扩展。
- **Wiki 更新目标**：`docs/wiki/engine/character-animation.md` 与 `docs/wiki/engine/asset-loading.md`。

## 验收

- Morph Target 全链路与速度场 → 导入含 BlendShape 及权重动画的 `.glb` 与 `.fbx` 模型，运行期通过动画轨道、`AnimCurves` 与 `player.set_morph()` 驱动表情形变，阴影、动态包围盒与 TAA 速度场均随形变更新且无鬼影；通过 Cook 单元测试、着色器编译测试与 WebGPU/DX12/Vulkan 渲染回归验证。
- Dual-Quaternion 蒙皮正确性 → 在 150° 前臂扭转对比用例中，开启 `DualQuaternion` 的蒙皮网格截面体积保持率显著优于 LBS，反号四元数邻接骨骼无撕裂，法线与切线正交；通过 CPU/GPU 数值单测与离线着色器测试验证。
- FBX 导入与重导稳定性 → 使用覆盖 Binary/ASCII、Pre/Post Rotation、蒙皮、BlendShape 与多动画栈的 FBX 测试样本导入后，网格、骨架、权重、Morph 与动画轨迹与对照 glTF 数值一致；修改关键帧或重排动画栈重导保持既有 sub-asset UID 不变；通过 `falx-build` 自动化测试与 `wasm32` 条件编译检查（确保 `wasm32` 零 `ufbx` 依赖）验证。
- 四端总验收收口 → 全部 5 条主线合流后，主机与 `wasm32` Release 测试与 Clippy `-D warnings` 全绿，WebGPU / Windows DX12 / Windows Vulkan 完整演练与 100/500 人性能基准通过，Android ARM64 APK 构建 + v2/v3 签名 + 16 KiB 对齐 + 四端 `.fpak` 资源字节一致性校验通过；通过端到端自动化套件与验收记录验证。
