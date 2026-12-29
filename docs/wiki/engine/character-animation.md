> 摘要：说明角色动画图的创作、导入、Cook、ECS 装配、固定步事件、碰撞与 IK 接口，以及在双编辑器中检查实际姿态的方法。

# 角色动画图与骨骼运行时

从仓库根目录生成两名信使的临时样例。生成器输出一个独立工程路径。工程里保留了旧节点动画，两个角色共用一张动画图。

```powershell
$demo = node engine/tools/character-animation/project.mjs
.\restart_editor.ps1 -Project $demo -Web
```

Windows 桌面端去掉 `-Web`。打开资源浏览器的 `assets/animations/locomotion.animgraph.json`。把预览参数 `speed` 设为 0、1、3，分别检查待机、步行、跑步。设为 2 可以观察走跑权重和左右脚同步标记。叠加 `Fire` 看上身和枪口，切到 `Roll` 看全身动作和时间轴。预览支持暂停、步进、拖动和循环，预览输入不会写回默认参数。保存后运行场景，在「动画实例」切换角色并暂停回看最近的诊断快照。暂停回看只冻结诊断采集，场景继续运行。

## 从文件到执行计划

- glTF 和 GLB 可同时含网格和动作，也可只含动作。独立 `.anim.toml` 保留目标路径、原节点索引、插值方式和关键帧数据。旧版缺字段时按无索引、线性插值处理。重导入优先匹配唯一原名，再匹配唯一轨道内容。遇到歧义，分开执行改名和改关键帧两次导入。
- `.animgraph.json` 自带 UID。`skeleton` 引用含 Rig 的几何子资产，`clips[].asset` 引用动作子资产。多个命名片段可以切自同一动作。`start` 与 `end` 使用源文件绝对秒，标记、事件、曲线和动作段使用片段内相对秒。重名骨骼使用从根开始的完整路径，例如 `Root/Hips/Spine`。
- `Program::compile` 检查参数、条件、状态、采样点、遮罩、槽和时间范围，生成索引、二维三角形与动作计划。Cook 还会用真实骨架与各轨道做绑定检查。图以 `AnimationGraph` 资源写入包，`FLXAGR01` 后保存编译计划与图源。加载时重编译比对，避免执行损坏的索引。图引用的网格与片段也参与依赖分析和驻留管理。
- Web 与 Windows 共用 `editor_animation_graph` 的校验、回读、保存准备、预览和 Play 检视。写盘走工程服务的基线校验及热更新。预览使用模型世界的独立 Player，从起点重放到指定时间，事件只供显示。

## ECS 装配与执行次序

给带网格的角色根实体添加「角色动画」，选动画图。下例使用生成样例的 UID。`stride` 表示两次常规视觉采样至少相隔几个固定步。`critical` 让关键挂点每步更新。启用 `root_motion` 之前先确定玩法的移动控制器。

```toml
[entities.components]
"falx.character_animator" = { graph = "1b1db482-5dfe-47b9-90c6-142bed72ac33", stride = 1, critical = false, root_motion = false }
```

| 对象 | 组件及约定 |
| --- | --- |
| 角色根 | `CharacterAnimator` 保存配置，与 `falx.animator` 互斥。`RuntimeAnimator` 持有独立 Player、事件和实际位移，运行状态不落盘。 |
| 可换装部件 | 给直属子网格添加 `"falx.skin_part" = { skin = 0 }`。关节按当前显示 LOD 的 Rig 重映射，主骨架和各部件可以有不同的关节排列。 |
| 装备挂点 | 给直接子实体添加 `"falx.socket_binding" = { socket = "Muzzle" }`。Play 时该实体局部变换由挂点接管。装备自身的缩放和美术偏移可放在下一层。 |

世界调度先处理场景和玩法输入，再绑定角色，按 60 Hz 推进状态机、槽、事件和运动。单帧最多补算 8 步，超出部分舍弃。基础姿态支持 Clip、布尔选择、1D 和 2D 混合。槽从下到上叠加，可指定子树遮罩或相对参考姿态的加法。运动由显式曲线或运动骨骼提取。`CharacterController::move_root` 负责裁决实际位移，受阻后不追补。默认控制器自由移动，`MovementBounds` 可限定角色中心范围。需要碰撞扫描或地面信息时在世界中替换 `CharacterPhysics` 的实现，传入的根位姿和查询位置均用根的父空间。

视觉求解依次混合局部姿态、剥离提取出的运动、计算全局矩阵、应用瞄准和双骨约束、处理脚底目标。`Player.ik` 使用模型空间的 `Aim` 与 `Limb`，手部可用武器握把和肘部极向量。`FootPlacement` 通过 `ground` 查询接地，超过最大距离或查询未命中就放弃该次约束。随后更新挂点、传播层次变换，最后为选中的网格提交关节矩阵。

## 玩法接入

在玩法更新中通过 `ctx.animator(entity)` 取当前实例。依赖尚未到齐时可能返回空值。只在按键触发等边沿启动一次动作，保留返回的令牌供 `jump` 或 `cancel` 使用。

```rust
use falx_runtime::animation::Value;

if let Some(mut actor) = ctx.animator(entity) {
    actor.player.set("speed", Value::Float(speed))?;
    if fire_pressed {
        let token = actor.player.play("Fire")?;
        // 保存在当前实体的玩法状态中。
        self.fire_token = Some(token);
    }
}
```

- 普通移动持续推进。翻滚示例封锁上身槽，0.75 秒后可被打断。跨越事件点会记录 `Point`，进入或退出持续区间会记录 `Begin` 或 `End`。打断会结束已有区间。混合时由主片段派发基础事件。
- 读取 `RuntimeAnimator.events` 获取上次推进批次的事件。用 `event.clip` 和 `event.notify` 访问图源中的通知名及载荷。事件带世界、实体、图版本、固定步、令牌、循环和步内偏移。动作合法性、弹药和伤害由玩法判断。附带的挂点矩阵取固定步末的根父空间位置。`ctx.animation_socket` 读取最近已传播的世界空间挂点。
- 以程序构建角色时，也能直接使用 `Program::compile` 和 `Player::new`。每步由调用者执行 `advance`，需要显示时再执行 `solve`，调用 `palette` 或 `socket` 读取结果。`sample_clip` 提供无事件的 0 到 1 相位采样。

## 调试与资源生命周期

同一世界的同版图和依赖共享不可变绑定，每个实例单独维护采样数组、时钟、动作和事件。完整新绑定就绪前保留旧实例。切换图版本会重置动作并避免复用之前的令牌。失活、移除或卸载时释放绑定，重入重建。检查 `AnimationDiagnostic` 和实例快照可以定位错绑、缺轨道和控制器问题。

`AnimationBudget` 可限制每帧普通视觉求解次数并给隐藏角色降频。关键挂点事件会触发当步求解。渲染根据关节影响盒更新动态范围，多视图共享变形结果，成功提交后才推进历史。通过 `PbrRenderer::last_skinning_stats()` 查看调度数、调色板上传量和显存估算。

实现见 [图源类型](../../../engine/runtime/animation/schema.rs)、[编译与 Cook](../../../engine/tools/resource-build/animation_graph.rs)、[角色调度](../../../engine/runtime/animation/character.rs)、[渲染](../../../engine/runtime/render/skinning.rs) 和 [样例图](../../../engine/tools/character-animation/graph.mjs)。
