> 由 scope skill 于 2026-12-31 生成
> 状态：已批准 2026-12-31
> 读者：实施 Agent 与审阅者

# 主线 4：美术向动画编辑器 3D 交互、实时调试与资产检视升级

## 目标

将 FalxEngine 双端共享（WebGPU + Windows 原生 WebView2）动画工作台从“程序员友好的表格与 2D 投影工具”升级为面向动画师与策划的五星创作工作台：补齐 3D 视口直接操控 Gizmo、PIE 不断开实时图高亮调试、可拖拽 2D BlendSpace 与贝塞尔曲线编辑、树形骨骼与遮罩染色、斜坡/台阶测试预览地面，以及配套主线 2/3/5 新增能力（子图/多机/SpringBone/压缩检视/重定向/Morph 权重）的可视化编辑入口。

## 决策基线

### 需求决策

- 保持 Web（浏览器 WebGPU）与 Windows 桌面编辑器共用同一套 Rust `editor_animation_graph` 服务与 React/TS 工作台，不出现单端独占功能。
- 启动本主线前，先核查主工作树 `main` 上的既有 UI 重构是否已提交，若已合入则先将特性分支变基至最新 `main`，确保视觉组件与样式 Token 完全对齐；否则基于特性分支完成，保留清晰模块边界便于后续合并。
- 所有编辑操作均接入既有 80 步 Undo/Redo、脏草稿防丢失保护与级联重命名体系，不破坏 `GraphCanvas` 弹出窗口与批量资源预加载稳定性。
- 四端验收门槛：前端 `npm run editor:typecheck`、Node/Playwright 自动化工作台回归、以及 WebGPU 与 Windows DX12/Vulkan 真实双端编辑+PIE 实测。

### 技术决策

- **3D 视口叠加与直接操控 Gizmo**：将现有模型预览的屏幕空间投影管线升级并接入 `AnimationWorkbench` 的 3D 预览视口，提供统一的 3D 骨架线框/关节点拾取、遮罩权重热力图着色（按 `0..1` 权重染色骨骼）、以及 3D 平移/旋转交互 Gizmo，直接拖拽编辑 `Ik`（目标点、极向量、瞄准方向）、`Socket`（平移 + 欧拉角/四元数双向同步）与 `SpringBone` 碰撞胶囊，保留 2D 三视图作为精调辅助视图。
- **PIE 实时调试连接（Live Debug Instance）**：解除“进入动画标签即强制停止 Play”的硬限制——当处于 PIE 且选中角色使用当前打开的动画图时，工作台进入只读实时跟随模式，`GraphCanvas` 与 `PoseGraph` 按检视采样频率实时高亮当前活跃叶状态、过渡进度条、节点实际权重、连线流量热度与已跳过分支；同时保留 180 帧暂停回看与上一帧骨架残影对照。
- **高阶图与曲线交互**：
  - `BlendPad`（2D BlendSpace）升级为交互式画布：支持从片段列表拖入样点、直接拖拽现有样点坐标（实时重算 Delaunay 三角网预览）、画布滚轮缩放与坐标网格吸附；
  - `Timeline` 曲线轨道升级为可展开的 **独立多曲线贝塞尔/线性/阶梯图表编辑区**，支持控制点切线拖拽、多曲线同屏叠画、Y 轴刻度缩放与 `CurveBinding` 目标绑定编辑；
  - `PoseGraph` 补齐弹出独立窗口、框选多选、复制粘贴、右键节点创建菜单、注释分组框，以及主线 2/5 新增节点（`SubGraph`、`CachedPose`、`BlendList`、`AimOffset`、`Fabrik`、`Twist`、`ModifyBone`、`SpringBone`）与 V2 复合条件编辑器；
  - `GraphCanvas` 将 `StateGroup` 升级为可折叠嵌套容器框与双击钻取视图。
- **树形骨骼选择器与预览测试地形**：
  - 提供全局复用 `BoneTreePicker`（层次缩进、搜索过滤、点击定位与 3D 视口联动高亮），取代 `Mask`、`Socket`、`IK`、`Gait`/`Ground`、`SpringBone` 的纯扁平下拉框；
  - 在 `WORLD_MODEL_PREVIEW` 增加可切换的**测试环境预设**（平地 `Y=0`、可调坡度斜坡、可调高度台阶序列、前方阻挡墙），用于直接预览并微调 `Ground` 脚锁、骨盆适配、坡度限位与 3D Motion Warping，同时放宽或分页支持超 10 秒预览重放。
- **资产浏览器缩略图、压缩检视与离线工具面板**：
  - 为 `AnimationClip` 与 `AnimationGraph` 接入渲染后端缩略图与悬停微预览；
  - 在属性检查器与工作台补齐 `FLXANM02` 压缩档位切换、字节体积/压缩比/最大位置角度误差实时对比，以及 `.ikrig.json` / `.retarget.json` 离线重定向配置面板与 Morph Target 权重实时预览滑条。

## 设计视图

### 功能设计

- **所见即所得的 3D 角色调优**：打开任意 `.animgraph.json` 即可在右侧 3D 视口直接点击骨骼、拖动武器挂点 Gizmo（同步欧拉角输入）、拖动手脚 IK 目标与膝盖极点、切换“6 cm 台阶”或“25° 斜坡”地面实时观察 `Ground` 脚锁与 `SpringBone` 摆动。
- **不中断 PIE 的实时图追踪**：点击运行场景后，选中任意角色实例并切到动画图工作台，即可在状态机与姿态图画布上直观看到状态流转、过渡百分比、分支剪枝、曲线输出与 8 项运动质量指标；点击“暂停回看”冻结诊断流，拖动 180 帧历史回看每一帧误差。
- **一站式资产与复用工作流**：在资源浏览器直观区分不同动作缩略图；在片段面板一键切换压缩档位并看到体积与误差对比；在重定向面板配置双骨架映射并导出目标 `.anim.toml`；在 Morph 预览条直接拖动面部表情融合变形并检查曲线驱动效果。

### 技术设计

#### 整体方案

后端在 `engine/editor/service/animation_graph.rs` 与 `animation_preview.rs` 扩展三类协议能力：① 预览世界地形预设（平地/斜坡/台阶/墙体）与精确射线拾取/3D 投影矩阵回传；② 面向 `AnimationClip`/`AnimationGraph` 的离线首帧姿态缩略图渲染与压缩统计/重定向触发命令；③ 兼容只读 PIE 态的 `inspect` 轻量增量遥测（含多状态机与子图节点权重）。前端在 `engine/editor/ui/src/panels/animation/` 构建共享 `ViewportGizmoOverlay`、`BoneTreePicker`、`CurveGraphEditor` 与交互式 `BlendSpaceCanvas`，并与 `editorStore` 的 Play 状态解耦以支持只读实时跟随。

#### 关键结构

- **`PreviewTerrainPreset`**：`Flat` | `Slope { angle_deg: f32 }` | `Stairs { step_height: f32, step_depth: f32 }` | `Wall { distance: f32 }`，在 `PreviewGraph` 中既生成对应预览网格又提供解析 `ground(pos)` / `move_root` 回调。
- **`ViewportOverlayState`**：由 Rust 预览命令返回当前相机 `view_proj`、骨骼世界位置、选中遮罩权重数组、Socket/IK/SpringCollider 世界变换，前端渲染高帧率 SVG/Canvas 交互式 Gizmo 并把拖拽结果折算回模型空间写回草稿（按拖拽手势合并单步 Undo）。
- **`LiveDebugSession`**：在 PIE 期间绑定选中实体与动画图 UID，以固定节流频率把 `inspect` 快照喂给 `GraphCanvas`、`PoseGraph` 与 `Diagnostics`（仅当处于编辑态才解锁写操作，PIE 下所有画布保持只读安全）。

#### 实现流程

1. **3D Gizmo 交互流**：预览帧求解完成 → 返回骨骼与约束世界位置 + 相机矩阵 → 前端 `ViewportGizmoOverlay` 渲染可拾取骨架与 3D 轴柄 → 拖拽轴柄时做屏幕射线-轴/平面求交并换算至角色模型空间 → 经带合并 token 的 `updateDoc` 写入草稿并触发实时预览。
2. **PIE 实时高亮流**：进入 PIE 选中角色 → 打开关联 `.animgraph.json` 时 `editorStore` 允许保留 Play 会话并以 `mode = "live-debug"` 展示只读工作台 → 125 ms 节流拉取 `inspect` 更新节点权重、活跃连线与曲线值 → 退出 Play 自动恢复可编辑草稿态。
3. **资产检视与工具流**：选中动作或图资产 → 后端按需渲染静态姿态缩略图并缓存 → 检查器请求 `compression_stats` 显示体积与误差，修改 `.meta` 压缩档位触发重 Cook 刷新；重定向面板提交 `retarget` 请求调用 `falx-build` 离线求解器并刷新资产树。

### 预估改动面

- **Rust 编辑器服务层**（`engine/editor/service/animation_graph*`、`engine/editor/web/animation_preview.rs`、`engine/editor/thumbnail*`、`engine/launchers/editor-win/`）：地形预设、3D 投影元数据、动画缩略图、压缩检视与重定向/Morph 预览接口。
- **前端动画工作台与壳层**（`engine/editor/ui/src/panels/animation/`、`engine/editor/ui/src/core/`、`engine/editor/ui/src/panels/ViewportStage.tsx`、`engine/editor/ui/src/styles/animation*.css`）：3D 视口 Gizmo 叠加、PIE 实时调试模式、树形骨骼选择与染色、拖拽 BlendSpace、贝塞尔曲线编辑器、V2 姿态图新节点与多曲线面板。
- **自动化测试**（`engine/tools/animation-*.test.mjs`、`character-animation.browser.test.mjs`）：双端工作台交互与 PIE 实时高亮端到端回归。
- **Wiki 更新目标**：`docs/wiki/engine/character-animation.md`。

## 验收

- 3D 视口直操与遮罩染色 → 在 WebGPU 与 Windows 桌面编辑器打开动画图，能在 3D 视口直接拾取骨骼、拖动 IK 目标/极点与 Socket 3D Gizmo（欧拉角与四元数同步）、查看遮罩权重骨架热力染色并支持单步撤销；通过双端浏览器/桌面自动化测试与截图核查验证。
- PIE 实时状态图与姿态图高亮 → 进入 Play 后打开关联动画图不再中止试玩，状态机与姿态图画布实时高亮当前活跃状态、过渡进度、节点权重与跳过分支，并保持只读防误改；通过 WebGPU 与桌面端 PIE E2E 测试验证。
- 高阶交互与预览地形 → 2D BlendSpace 支持拖拽增改样点并实时刷新三角网；曲线编辑器支持贝塞尔切线拖拽与 `CurveBinding` 绑定；切换斜坡/台阶测试地面后预览可实时验证 `Ground` 脚锁与骨盆偏移；通过前端单元测试与 E2E 回归验证。
- 树形选骨、缩略图、压缩检视与新能力面板 → `BoneTreePicker` 覆盖所有选骨字段；资源浏览器显示动作与图缩略图；检查器展示 `FLXANM02` 压缩体积与误差并可切换档位；工作台完整支持编辑 V2 子图/多机/`AimOffset`/`Fabrik`/`SpringBone`、离线重定向与 Morph 权重预览；通过 `npm run editor:typecheck` 与工作台回归套件全绿验证。
