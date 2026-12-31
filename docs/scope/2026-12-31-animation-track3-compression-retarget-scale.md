> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：实施 Agent 与审阅者

# 主线 3：动画关键帧量化压缩、离线跨骨架重定向与规模化性能

## 目标

解决 FalxEngine 动画系统在商业规模项目与移动/Web 端落地时的三大天花板——内存膨胀（原始未压缩 f32 关键帧与 JSON `Rig`）、多体型内容无法复用（无跨骨架重定向）、以及百人至千人同屏 CPU/GPU 扩展性受限（单线程串行、AoS 标量混合、重复 FK、无自适应 URO 与骨骼 LOD），将资产管线与规模化性能提升至五星水准。

## 决策基线

### 需求决策

- 动画压缩编解码器 100% 纯 Rust 自研，零 C/C++ FFI 依赖，四端（WebGPU/Wasm、Windows DX12/Vulkan、Android ARM64）解码结果一致；允许升级 `FLXANM02` 与 `MeshAsset` 二进制格式并刷新 Cook 缓存键。
- 跨骨架重定向本阶段实现**离线重定向工具链**（支持配置与 CLI/编辑器触发导出标准 `.anim.toml`，不阻塞运行时热路径），支持不同身高/比例/骨骼命名的人形与通用多链骨架复用动作，输出动作自动保留或按比例缩放根位移。
- 规模化优化必须坚守既有正确性红线：关键角色（`critical = true`）、玩法事件通知和带 `socket` 事件的精确时刻采样不得因 URO、骨骼 LOD 或并行调度而丢失或降精度。
- 四端验收门槛沿用主线 1 约定，并额外以 100 人 / 500 人基准对比优化前后内存体积、单步 CPU P50/P95/P99 耗时与 GPU 蒙皮开销。

### 技术决策

- **`FLXANM02` 纯 Rust 量化压缩格式**：
  - Cook 期执行**常量/静态轨道剥离**（与 Rest 相等的轨道直接剔除，恒定非 Rest 轨道降为单值常量）；
  - 旋转轨道采用 **Smallest-Three 48-bit 量化四元数**（2 bit 最大分量索引 + 3×15 bit 有符号量化，保留符号正化）；平移与缩放轨道采用 **每轨道局部 AABB 范围 + 16-bit 量化**；时间轴按片段精度采用 16-bit 归一化时间戳（超长片段自动回退 32-bit）；
  - 提供可配置误差阈值（默认位置误差 `0.5 mm`、旋转误差 `0.05°`）的 **关键帧自适应削减**（Ramer-Douglas-Peucker 风格迭代剔除），并在 `.meta` 中提供档位（`Lossless` / `High` / `Standard` / `Compact`）；
  - 采样期在 `Player` 实例内维护每轨轻量化 **keyframe 游标缓存**（相邻步 O(1) 命中，跳帧回退二分搜索），大幅削减 `O(log K)` 搜索成本。
- **二进制 `Rig` 与按需 Clip 驻留**：
  - 将 `MeshAsset` 内嵌的 `Rig` 从 `serde_json` 改为紧凑二进制编码，降低网格加载耗时与包体；
  - 扩展 `demand::animation_demand` 支持基于状态机可达集/活跃槽位的 **Clip 分级按需驻留策略**（小图默认全量常驻，大动作库允许标注 `streaming` 按需预取与 LRU 回收）。
- **离线 IK Rig 跨骨架重定向（`IkRig` + `RetargetProfile`）**：
  - 定义 `.ikrig.json`（声明根/骨盆骨、参考 T-Pose/A-Pose 朝向校正、以及若干命名肢体链如 `Spine`、`LeftArm`、`RightLeg`、`Head`）与 `.retarget.json`（源/目标 `IkRig` 链映射、链级 IK/FK 模式、根高度与步幅缩放因子）；
  - 重定向求解器按固定采样率提取源动作每帧：先对齐参考姿态差异，再按链归一化方向与相对旋转映射至目标骨链，末端链可选开启脚/手位置 IK 目标对齐，根骨按目标与源骨盆高度比缩放平移，导出为标准 `.anim.toml` 并报告最大末端误差报告。
- **CPU 极致优化与 ECS 多线程并行**：
  - 在 `Skeleton` 中剥离热循环对 `Rig.nodes`（含 `String`）的访问，改为连续扁平 `parents: Vec<i32>`、`rest_t/r/s` 数组；
  - 引入脏标记消除单次姿态求解中 4–5 次重复全骨架 `fk()`（仅在下游节点实际需要模型空间全局矩阵且局部姿态已被修改时更新最小脏子树）；
  - 姿态覆盖混合热循环改用 **4-wide 批量向量化 `nlerp`（最短路径半球翻转 + 快速归一化）** 替代逐骨三角函数 `slerp`（对大角度过渡保留精度保障）；
  - 启用 `bevy_ecs` 多线程任务池并行执行 `step_characters` 与 `commit_palettes` 中的跨角色求解（利用每实体 `Player` 独立性，线程局部收集预算统计后归并，保持确定性事件顺序与预算游标）。
- **自适应 URO、CPU 骨骼 LOD 与远景人群方案**：
  - 引入**基于相机屏幕占比与视锥可见性的自适应 URO**（自动计算有效视觉采样步长与降频档位，替代手工固定 `stride`）；
  - 引入**CPU 骨骼 LOD**（按距离/网格 LOD 剪枝末梢装饰骨如手指、面部细节骨的采样/混合/FK，未求值子骨复用 Rest 局部变换）；
  - 支持**相同姿态/周期远景人群共享 `SkinPose`**（通过 `CrowdPoseKey` 复用同一 `Arc<[Mat4]>` 调色板与 Compute 蒙皮结果，配合主线 1 的共享去重键实现百人以上低成本群体动画）。

## 设计视图

### 功能设计

- **透明无缝的压缩体验**：导入 glTF/GLB（或主线 5 的 FBX）动作时默认启用 `Standard` 量化压缩，资产体积与运行期内存下降至原未压缩 `f32` 的 1/8 左右，同时允许在 `.meta` 切换 `Lossless`（高精度过场）或 `Compact`（远景/移动端），并输出压缩前后最大位置/角度误差与字节数报告。
- **跨体型动作复用**：项目为标准男/女/高矮 NPC 各建一份 `.ikrig.json` 及 `.retarget.json`，通过 `falx-cli retarget`（及主线 4 编辑器入口）一键将一整批动作重定向生成目标骨架的 `.anim.toml`，立即可挂载至目标动画图，无滑步、歪手或比例坍缩。
- **平滑扩展至百人/千人**：中远景角色自动按屏幕占比平滑降帧（叠加主线 1 的高刷插值仍保持流畅）、自动跳过手指/面部骨骼求值；远景集群（如 500 虫兽或背景人群）启用姿态共享后 CPU 与 GPU 蒙皮开销随“原型相位桶数”而非“总人数”扩展。

### 技术设计

#### 整体方案

主线 3 分为三大互斥模块协同推进：① `falx-build` + `fileloader/cooked.rs` + `rig.rs` 负责 `FLXANM02` 压缩编码/解码、二进制 `Rig` 与采样游标；② `falx-build` + `falx-cli` + `runtime/animation/retarget` 负责离线 `IkRig` 与跨骨架重定向引擎；③ `runtime/animation/{pose,player,character}.rs` 负责扁平数据结构、脏子树 FK、批量 `nlerp`、ECS 多线程并行、屏幕占比 URO、骨骼 LOD 与人群姿态共享。

#### 关键结构

- **`CompressedClipAsset` (`FLXANM02`)**：包含头部元信息、常量通道表（`(bone_hash_or_index, property, value)`）、量化旋转流（Smallest-Three 48-bit）、量化平移/缩放流（每轨 `min/extent` + `u16[3]`）、归一化时间流与每轨索引表；配套 `SampleCursor` 保存每轨上次命中的关键帧区间索引。
- **`IkRig` & `RetargetProfile`**：纯 JSON 源格式（`.ikrig.json` / `.retarget.json`），定义 `RetargetChain { name, start_bone, end_bone, ik_blend }`、参考姿态偏移修正、根骨缩放模式（`GloballyScaled` / `None` / `Manual(f32)`）。
- **`AnimationLodPolicy` & `CrowdPosePool`**：ECS 世界资源，定义屏幕高度占比阈值对应的 `(stride, max_bone_lod, allow_crowd_share)` 分级表；`Skeleton` 预计算每骨骼的 `lod_level: u8`（默认按皮肤权重引用与末梢层级自动推导，支持显式覆写）。

#### 实现流程

1. **Cook 压缩流**：原始轨道导入 → 剔除冗余/常量通道 → 按档位误差阈值削减关键帧 → 量化编码为 `FLXANM02` 并记录误差/压缩率指标 → 运行时解码零膨胀直接驻留量化缓冲，采样时通过 `SampleCursor` O(1) 定位区间并即时反量化。
2. **离线重定向流**：`falx-cli retarget --profile <p.retarget.json> --input <src> --output <dst.anim.toml>` → 绑定源与目标 `Rig` → 计算两骨架参考姿态世界旋转差 → 逐帧采样源动作、传递骨盆旋转与缩放后平移、按链转移局部/世界旋转并可选求解末端 IK → 写出 `.anim.toml` 与误差报告。
3. **并行与 LOD 调度流**：渲染前视图参数向 `AnimationLodPolicy` 发布相机矩阵与屏幕尺寸 → `step_characters` 并行执行每角色固定步逻辑（主线程收集有序事件）→ 按屏幕占比确定 URO 步长与 `bone_lod`（跳过高 LOD 末梢骨）→ 启用人群共享的远景角色直接索引 `CrowdPosePool` 共享 `Arc<[Mat4]>` → 仅对脏子树运行最小次数 FK 并批量 `nlerp` 混合。

### 预估改动面

- **压缩与资产存储模块**（`engine/runtime/fileloader/cooked.rs`、`engine/runtime/rig.rs`、`engine/tools/resource-build/`）：`FLXANM02` 编解码、误差测量、`.meta` 压缩档位、二进制 `Rig` 与 `SampleCursor`。
- **离线重定向模块**（`engine/runtime/animation/` 新增重定向核心、`engine/tools/resource-build/`、`engine/tools/cli/`）：`.ikrig.json` / `.retarget.json` 解析、求解器、`falx-cli retarget` 命令与双体型对照测试样例。
- **高性能运行时与调度模块**（`engine/runtime/animation/{pose,player,character}.rs`、`engine/runtime/scene/streaming/demand.rs`）：扁平父索引、最小脏子树 FK、批量 `nlerp`、ECS 并行求值、屏幕占比 URO、骨骼 LOD、人群姿态共享与按需 Clip 驻留。
- **Wiki 更新目标**：`docs/wiki/engine/character-animation.md` 与 `docs/wiki/engine/asset-loading.md`。

## 验收

- `FLXANM02` 压缩率与精度 → 标准角色动作库（≥30 骨骼、≥100 关键帧）在 `Standard` 档下内存占用相对原 `FLXANM01` 压缩率 ≥ 6×，还原最大位置误差 ≤ 1 mm、旋转误差 ≤ 0.1°，`Lossless` 档误差 ≤ 1e-4；二进制 `Rig` 加载耗时低于原 JSON 方案；通过压缩精度/体积回归基准验证。
- 离线跨骨架重定向质量 → 构建高矮/比例差异 ≥ 30% 且骨骼命名不同的双人形对照工程，经 `falx-cli retarget` 导出后的行走/攻击动作在目标骨架上脚底/手部相对误差满足阈值、根位移按腿长比例准确缩放且无翻转塌陷；通过双体型重定向自动化回归验证。
- CPU 优化与多线程并行加速 → 扁平父索引、脏子树 FK、批量 `nlerp` 与多线程并行启用后，开启完整 P2 运动节点的 100 人 / 500 人场景单步 CPU P95 耗时显著低于单线程基线，且多线程与单线程产生的事件队列和姿态数值一致；通过确定性对照单测与 `animation_scene_matrix` 性能基准验证。
- 自适应 URO、CPU 骨骼 LOD 与人群姿态共享 → 拉远相机后角色按屏幕占比自动降低求解频率与骨骼 LOD 层级（关键角色与带 `socket` 事件始终保持全精度），远景 500 人集群开启共享后 `SkinningStats::dispatches` 降至相位桶常数级；通过 ECS 集成测试与 DX12/Vulkan/WebGPU 场景回归验证。
- 四端构建与 Clippy 门禁 → 主机与 `wasm32` Release 编译、`cargo clippy -- -D warnings` 与四端资源字节一致校验全绿；通过自动化脚本验证。
