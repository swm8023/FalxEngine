// The B lane crosses a low platform in both directions. Keep the rendered
// surface, root support, and per-ankle probes in the same parent coordinates.
const step = { left: 0.125, right: 3.125, back: -0.75, front: 0.75, height: 0.06 };

export const course = {
  name: "Falx Courier Footwork",
  sceneUid: "52b2a77f-70d6-42f4-96f0-7bc4da50c719",
  behaviorUid: "56421c1a-562f-44b8-8d10-dc18ca31057b",
  uiUid: "3aafbf4a-78f2-447e-b4a3-38e39ae6555d",
  banner: `FOOTWORK   {mode}     A Flat     B Step +${step.height * 100} cm     Hold G for neutral gait`,
  addTerrain(box, slots) {
    const { left, right, back, front, height } = step;
    const x = (left + right) / 2;
    box("B step", [x, height / 2, (back + front) / 2], [right - left, height, front - back], slots.trim);
    for (const [label, z] of [["near", front], ["far", back]]) {
      box("B " + label + " riser", [x, height / 2, z], [right - left - 0.02, height * 0.7, 0.005], slots.signal);
    }
  },
};

// The original B cue changes direction and starts Roll together. Face away
// from the wall before the request and stop long enough to inspect the landing.
export function amberCourse(track) {
  const i = track.findIndex(cue => cue[3] === "Roll");
  const [tick, x, z] = track[i];
  return [
    ...track.slice(0, i),
    [tick - 14, x, z], [tick, 0, 0, "Roll"],
    [tick + 80, ...track[i + 1].slice(1)],
    ...track.slice(i + 2),
  ];
}

// Insert these helpers only into the P2 gameplay module. The playback clock,
// action arbitration and event-time sweep are shared with the original drill.
export const helpers = `
use falx_runtime::animation::GroundHit;

fn ground_height(p: Vec3) -> f32 {
    if (${step.left}..=${step.right}).contains(&p.x) && (${step.back}..=${step.front}).contains(&p.z) {
        ${step.height}
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Gait {
    rolling: bool,
    yaw: f32,
}

impl Gait {
    fn configure(actor: &mut RuntimeAnimator, cue: Cue, neutral: bool) -> Result<Self> {
        let Cue(_, [x, z], action) = cue;
        let clips = &actor.player.program().source.clips;
        let rolling = action == "Roll"
            || actor
                .player
                .samples()
                .iter()
                .any(|s| clips[s.clip].name == "Roll");
        let speed = x.hypot(z);
        let (stride, yaw) = if neutral || rolling || speed == 0.0 {
            (1.0, 0.0)
        } else {
            let stride = if speed > 2.5 { 1.08 } else { 0.92 };
            let yaw = if x == 0.0 { 0.0 } else { x.signum() * 0.35 };
            (stride, yaw)
        };
        actor.player.set("stride", Value::Float(stride))?;
        actor.player.set("yaw", Value::Float(yaw))?;
        Ok(Self { rolling, yaw })
    }
}

fn request(actor: &mut RuntimeAnimator, action: &str) -> Result<u64> {
    if action != "Roll" {
        return actor.player.play(action);
    }
    // Keep the first 150 ms of authored takeoff. The target is relative to the
    // root at action start, and the controller retains the accumulated turn.
    let target = Motion {
        translation: [0.0, 0.0, 1.5],
        yaw: 0.3,
    };
    actor.player.play_warped("Roll", target, 0.15, 1.0)
}

fn contact(ctx: &GameplayContext<'_>, id: Entity) -> String {
    let Some(q) = ctx
        .world
        .ecs
        .get::<RuntimeAnimator>(id)
        .and_then(|actor| actor.player.quality())
    else {
        return "--".into();
    };
    format!(
        "{} locked   {:.1} mm slip   {:+.0} mm hip",
        q.locked,
        q.slip * 1000.0,
        q.pelvis * 1000.0
    )
}
`;

export const steer = `        // Keep the previous root orientation through the turn, including probes.
        if !self.gait[i].rolling {
            root.rotation = [0.0, self.heading[i], 0.0];
        }`;

export const support = `
        // Move along the commanded heading, then turn the torso away from the
        // travel axis by the same angle the gait node adds back to the pelvis.
        if !self.gait[i].rolling {
            root.rotation[1] -= self.gait[i].yaw;
        }
        root.translation[1] = ground_height(Vec3::from(root.translation));`;

export const groundQuery = `
    fn ground(&self, _: Entity, position: Vec3) -> Option<GroundHit> {
        Some(GroundHit {
            position: position.with_y(ground_height(position)),
            normal: Vec3::Y,
        })
    }
`;

export const previewGuide = `# 双信使运动质量演练

在仓库根目录运行 \`node engine/tools/character-animation/project.mjs --locomotion\`。
将输出目录传给 \`.\\restart_editor.ps1 -Project <目录>\`。加 \`-Web\` 使用 Web 编辑器。

## 动画图预览

打开 assets/animations/locomotion.animgraph.json 的姿态图。全身槽之后依次经过 0.16 秒惯性过渡、步态修正、接地和输出。
在平面预览中固定时间做对照，每次只改变一个参数或旁路一个节点。

1. 将 speed 设为 1，拖到 0.125 秒和 0.625 秒，观察 Walk 左右脚接触。speed 为 0 时站立，为 3 时跑步。
2. 从 stride = 1、yaw = 0 开始，在同一帧试 stride = 0.92 和 1.08，再试 yaw = -0.35 与 0.35 弧度。步幅范围为 0.25 至 2，偏航范围为负 π 到正 π。upperWeight 调上身分支，默认 1。
3. 在诊断中查看锁脚数、滑移和骨盆修正。脚锁在脚底高度不超过 5 毫米时建立，抬高超过 25 毫米时释放。旁路接地后对照同一段步态。切换动作时观察关节角变化和惯性残量。

## Play

每 7 秒循环演练。青色 A 走平地，橙色 B 从台阶后方向前走，跨过 ${step.height * 100} 厘米高的深色台阶，再跑回墙边。
面板显示每个固定步的水平期望和实际位移。末行分别显示两人的锁脚数、持续锁定时的水平滑移和骨盆修正，距离单位为毫米。
按住 G 可以临时把步态参数恢复到 1 和 0，脚锁和根运动仍生效。
首轮 A 边跑边开火，换弹中途翻滚撞墙，恢复期再开火。B 完成换弹后在墙前转身，第 280 步附近开始翻滚，落地后停留约三分之一秒。
翻滚用 play_warped 在动作第 0.15 至 1 秒适配到起点局部前方 1.5 米、偏航 0.3 弧度。原曲线为 2 米。受阻不追补位移，提前打断会终止适配。

点击运行视口，按 1 或 2 接管角色。WASD 移动，Shift 加速，A 或 D 横移时观察上下身朝向。
F 开火，R 换弹，空格翻滚，T 恢复自动演练。选中角色查看动画实例，比较台阶两侧的支撑脚和骨盆。
从仓库根目录运行 \`node --test engine/tools/animation-locomotion.test.mjs\` 检查生成工程、脚部关键帧、场景和玩法绑定。
`;
