> 摘要：Falx 物理组件、碰撞制作、60 Hz 固定步、Gameplay 查询、动画协作、分区卸载与验收入口。

# 物理系统

## 从编辑器运行一次碰撞

在仓库根目录执行以下命令，生成一个本地斜坡、触发区和箱堆工程，然后打开编辑器。示例由[生成器](../../../engine/tools/physics-demo.mjs)产生，不依赖 examples 下的私有素材。再次生成会覆盖该验证工程的源文件。

```powershell
node engine/tools/physics-demo.mjs
.\restart_editor.ps1 -Project build/verification/physics-demo/project -Web
```

在检查器给静止地面添加「碰撞体」。给箱子同时添加「碰撞体」和「刚体」，选动态。盒体尺寸是完整边长，局部中心可以偏离模型原点。可以按模型包围盒适配并调整手柄。显示菜单的「物理调试」用于核对线框、触发区和接触法线。进入 Play 后检查球是否穿过触发区、推动箱子。停止后，编辑世界保留作者设置的位置。运行时速度、约束句柄、接触和插值历史都不写回工程。

### 组件配置

以下片段放在同一个场景实体的 `[entities.components]` 中，沿用场景已有的名称、层级和变换。

```toml
"falx.rigid_body" = { kind = "dynamic", mass = 2.0, ccd = true }
"falx.collider" = { shape = "box", size = [1.0, 1.0, 1.0], layer = 2, mask = 5, friction = 0.5, restitution = 0.2 }
```

| 组件 | 数据和用途 |
| --- | --- |
| `falx.rigid_body` | `static` 跟随场景，`kinematic` 由玩法或动画提交目标，`dynamic` 由模拟积分并回写。质量以千克计。只有碰撞体时默认为静态。 |
| `falx.collider` | `box`、`sphere`、`capsule`、`cylinder`、`convex_hull`、`tri_mesh`。胶囊半高只计直段。触发区设 `sensor = true`。层和掩码均为位集，双方的层都必须通过对方掩码。 |
| `falx.collision_source` | 可选单独的几何 UID。省略时使用当前模型的 LOD 0。组合凸包通过 `split_submeshes = true` 为各封闭子网格分别生成凸包。 |
| `falx.physics_material`、`falx.physics_material_ref` | 材质实体提供摩擦和恢复系数。使用者可用 `entity` 指向同一 Cell 的持久 ID。移除引用可恢复碰撞体自己的参数。 |
| `falx.character_motor` | 运动学直立胶囊。根位姿在胶囊中心，可配置坡度、台阶、贴地距离、重力和跳速。若同时添加碰撞体，角色接管形状，保留过滤与材质。 |
| `falx.joint` | 从当前刚体连接同一文件的另一刚体。目标 `target` 取实体持久 ID，0 表示暂不连接。支持固定、球形、铰链、滑轨、绳索和弹簧。锚点用本地米制坐标，转动范围用弧度。 |

动态物体优先使用独立根节点和凸形。避免在非均匀缩放的父级下旋转刚体，带剪切的矩阵无法用刚体旋转和平移精确表示。普通变换动画应驱动运动学物体。角色使用带根运动的动画时，避免同时施加相同的移动输入，否则两段位移会叠加。

[碰撞几何 Cook](../../../engine/tools/resource-build/cook/map/collision.rs) 将模型转换成 Cell 内的局部几何。[运行时缓存](../../../engine/runtime/physics/geometry.rs) 按几何版本和缩放复用形状。静态环境可用三角网格，动态模型请用凸包。渲染 LOD、隐藏和 GPU 网格回收不负责开关碰撞。分区的文件挂卸、活动门和实体销毁会在同步时更新空间查询与约束。只在当前世界保存裸 Entity，跨帧持有命中引用时用 `hit.handle()`，下次通过 `world.resolve_entity` 复核。

## 固定步和读写顺序

[世界调度](../../../engine/runtime/application/world_frame.rs) 在运行的 Play 世界中共享一份 [FixedClock](../../../engine/runtime/animation/clock.rs)。每秒 60 步，一次显示帧最多补算 8 步，超出部分舍弃并保留不足一步的余量。暂停不推进物理。无角色的世界同样推进。高刷新率下，渲染提取对相邻位姿进行[显示插值](../../../engine/runtime/physics/interpolation.rs)，物理查询和玩法读取固定步数据。

1. 处理输入和 UI，发布活动状态及场景查询，执行每帧的 `on_update`。
2. 每个固定步调用 `on_fixed_update`。用 `ctx.input()` 读取按键和指针，零步帧的输入边沿会留到下一步，追赶时不会每步重复。
3. 同步碰撞、关节、形状和刚体。推进普通角色移动和跳跃。动画提供根运动意图，角色控制器进行扫掠并提交实际位移。碰墙后不积攒待补的路程。
4. Rapier 积分，写回动态刚体、速度、接触和运动状态。调用 `on_after_physics`。两个固定回调中的 `ctx.fixed_tick` 是同一编号。
5. 提交视觉姿态、层级和流送变更，再发布查询结果。只做无绘制模拟时也执行固定步。

### Gameplay

使用 [GameplayPhysics](../../../engine/runtime/gameplay/physics.rs) 的 `raycast`、`sphere_cast`、`capsule_cast`、`cast_shape` 及 `overlap_*`。默认排除触发器。查询在世界空间执行，形状扫掠的位移包含长度。结构变动或传送后需要立即查询时，可显式调用 `ctx.physics().sync()`。正常调度会自动同步。

```rust
use falx_runtime::{
    foundation::{Result, math::Vec3},
    gameplay::{GameplayContext, GameplayHost},
    physics::PhysicsQueryFilter,
};

#[derive(Default)]
pub struct Behavior;

impl GameplayHost for Behavior {
    fn on_fixed_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        let Some(owner) = ctx.owner else { return Ok(()) };
        let filter = PhysicsQueryFilter { exclude: Some(owner), ..Default::default() };
        let mut scene = ctx.physics();
        if let Some(hit) = scene.raycast(Vec3::Y * 3., -Vec3::Y, 5., filter) {
            scene.apply_force(hit.entity, Vec3::Y * 2.);
        }
        Ok(())
    }
}
```

`apply_force` 累加当前步的力，持续推力应每步提交。`apply_impulse` 提交一次冲量。用 `move_character` 设置移动意图和跳跃请求，`character_state` 返回接地、竖直速度与实际位移。

在 `on_after_physics` 读 `ctx.physics_events()`。按 Enter、Stay、Exit 和传感器标志分类。接触事件含世界位置、从 A 指向 B 的法线和冲量。触发器没有接触点，结束事件的端点可能已经卸载。开火时筛选 `RuntimeAnimator.events` 中与当前步匹配的通知，使用 `ctx.event_socket_world` 转换枪口，再射线检测。由玩法决定伤害、火花和音效。枪口按动画通知在步内采样，碰撞场景使用当步已提交结果。

### 关节、载具和骨骼

一扇宽 2 米、局部原点在中心的门可使用以下铰链。假设门框实体 ID 为 12，原点在铰链处，两端的本地 Y 轴重合，门和门框都有物理对象。以下配置放在门上。

```toml
"falx.joint" = { kind = "revolute", target = 12, anchor = [-1.0, 0.0, 0.0], axis = [0.0, 1.0, 0.0], limited = true, lower = 0.0, upper = 1.57 }
```

以下扩展通过 Rust 组件配置。需要保存载具参数、断裂强度或骨骼映射时，由项目 Gameplay 在加载后建立这些组件。

- [关节与断裂](../../../engine/runtime/physics/backend/joints.rs) 可直接创建 `PhysicsJoint`，用 `JointMotor` 控制铰链或滑轨，用 `BreakableJoint` 设断裂阈值。读取 `joint_break_events` 获取断裂位置和受力。载荷由最后一个求解子步的冲量估算，瞬间峰值可能被低估。断裂会解除约束，碎块需提前做好独立刚体。
- [射线轮车辆](../../../engine/runtime/physics/backend/vehicles.rs) 在动态车身上放置 `RaycastVehicle::four_wheel(0.7, 1.2)`，两项参数分别为半轮距和半轴距，单位是米。用 `VehicleInput` 提交总驱动力、制动力与转向弧度，刹车优先。通过 `VehicleState` 读取车速及轮心、接地点、悬挂和轮胎冲量。
- [布娃娃](../../../engine/runtime/animation/character/ragdoll.rs) 将场景中已有的物理刚体映射到有动画的骨骼，可逐骨骼调权重、淡入或淡出。角色根和物理实体仍各自拥有自己的位姿。卸载后重新检查绑定，旧世界的句柄不能复用。

## 诊断

| 现象 | 优先检查 |
| --- | --- |
| 看到模型但射线未命中 | 碰撞体是否存在、Cell 是否活动、过滤位是否双向匹配，查触发器要启用 `include_sensors`。 |
| 画面位置和命中点相差一点 | 对照固定步编号和插值权重。以固定步数据判定伤害，在表现层处理平滑。 |
| 触发器没有接触法线 | 触发器仅报告重叠。高速对象启用 CCD，同一固定步可能同时收到进入和离开事件。 |
| 线框显示为虚线盒子 | 检查几何是否就绪。调试投影对网格边数和显示数量设有上限，碰撞求解仍用实际形状。 |
| 休眠数量少、耗时高 | 对照 `stats().sleeping`、接触数、持续施力和每帧的变换写入。分开看首次创建、活跃和休眠开销。 |

## 构建和验证

底层使用 [Rapier 0.36.1](https://docs.rs/crate/rapier3d/0.36.1)。Falx 的 [Cargo 配置](../../../Cargo.toml) 通过[兼容包](../../../engine/third_party/glam-compat-033/src/lib.rs)将上游对 glam 0.33 的引用转发给引擎内联的 0.34.3。兼容包没有向量或矩阵实现。[物理模块入口](../../../engine/runtime/physics/mod.rs) 在编译时检查向量和四元数可直接互用。升级 Rapier 时同时检查 glamx 与 nalgebra 的版本要求。

Gameplay ABI 5 增加两个固定步回调。编辑器宿主、Gameplay 模块和发布包要一起重建。Web Play 的 SDK 缓存清单和模块标识共用带 ABI 的标签，避免单独构建云端玩法时读到旧的宿主接口。Profiler 可检查 Physics.Sync、Physics.Characters 和 Physics.Step。在 `ctx.physics().stats()` 中检查活跃世界的对象、休眠、接触、约束及跳过数量。

```powershell
cargo test --release --locked -p falx-runtime --lib physics
cargo test --release --locked -p falx-build -p falx-editor --lib --test physics_geometry
cargo test --release --locked -p falx-runtime --lib physics_load_sweep -- --ignored --nocapture
node --test engine/tools/physics-demo.test.mjs engine/editor/ui/src/core/physicsScene.test.mjs
npm run editor:build
$env:FALX_PHYSICS_GIF = "1"
node engine/tools/physics-screenshots.mjs
$env:FALX_PHYSICS_TARGETS = "web,dx12,vulkan,android"
node --test engine/tools/physics/players.test.mjs
```

实拍使用安装好的 Playwright 和 Edge。截图和演示工程输出到 `build/verification/physics-demo/`。Windows 上启用 `FALX_PHYSICS_GIF` 后，另一次连续 Play 会生成 `06-play.gif`，编码需要 pwsh 和 WPF。只需截图时省略该变量。

还可以让 Web 和 Windows 编辑器在点击 Play 后动态编译并加载探测脚本，检查控制台的位移和停止后返回编辑状态。使用已构建的 Web 编辑器和桌面编辑器，桌面端默认从 `dist/editor-win/FalxEditor.exe` 启动。可通过 `FALX_PHYSICS_DESKTOP` 指向独立验证版程序。

```powershell
$env:FALX_PHYSICS_TARGETS = "editor-web,editor-win"
node --test engine/tools/physics/players.test.mjs
```

压力场景统计创建首步以及后续 180 个固定步耗时，包含步前同步与步后回写。另列全活跃、全休眠两个子集，查询单独计时。完整游戏帧还要加上显示帧的同步、渲染和其他系统耗时。

#### 参考测量

2027-01-02 在 Windows、Core Ultra 9 285 上用 [Release 箱堆测试](../../../engine/runtime/physics/tests.rs) 连跑五轮，对每列取五轮中位数。每层最多 100 箱，层间有初始间距。射线沿 100 个不同竖直路径各查询 10 次。单位均为毫秒。

| 动态箱数 | 首步含创建 | 全活跃步数 | 全活跃 P50 | 全活跃 P95 | 全休眠 P50 | 1000 次射线合计 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 0.72 | 35 | 0.19 | 0.41 | 0.04 | 0.27 |
| 500 | 1.54 | 44 | 1.19 | 1.50 | 0.35 | 0.31 |
| 1000 | 3.48 | 52 | 2.92 | 3.65 | 1.06 | 0.32 |

1000 箱场景另有 2 步部分休眠，126 步全休眠。五轮全活跃 P95 的范围为 3.53 到 4.08 毫秒。测试机存在其他后台负载，低刷新率追赶多步时应逐步计费。移动端、浏览器及复杂网格场景需要各自测量。

发布包测试依赖当前的 Release CLI，确认脚本首次射线命中并检查施加冲量后 4 个固定步的位移与速度。脚本异步加载时世界时钟可能已前进，日志额外输出真实 `world_tick`。Android 默认验证 APK。指定专用测试设备的 `FALX_PHYSICS_ANDROID_SERIAL` 后才安装、运行并卸载独立测试包。

需要手动确认 USB 安装的手机，可分开构建和运行。以下命令在同一个 PowerShell 窗口执行。第二步会检查包名与设备上已有应用，安装成功后始终尝试卸载并核对。设备拒绝安装时保留 APK 供重试。

```powershell
$env:FALX_PHYSICS_TARGETS = "android"
$env:FALX_PHYSICS_ANDROID_STAGE = "prepare"
node --test engine/tools/physics/players.test.mjs

# 解锁设备，准备确认安装
$env:FALX_PHYSICS_ANDROID_STAGE = "device"
$env:FALX_PHYSICS_ANDROID_SERIAL = "<测试设备序列号>"
node --test engine/tools/physics/players.test.mjs
```
