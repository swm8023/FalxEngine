import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { amberCourse, course, groundQuery, helpers, previewGuide, steer, support } from "./locomotion.mjs";

const range = {
  name: "Falx Courier Range",
  banner: "COURIER RANGE    /    {mode}    /    intent / actual per step",
  behaviorUid: "d104c7c3-97b8-4c65-bc38-92d87fb06f6c",
  uiUid: "6bf46074-7849-4cfe-ad01-88140017c5fd",
};
const wallFace = -3;
const clearance = 1;

// Fixed ticks, X/Z velocity in m/s and an optional one-shot command. The
// selected beat holds its velocity, but only its leading edge starts an action.
export const drill = {
  ticks: 420,
  teal: [
    [0, 0, -3], [12, 0, -3, "Fire"], [48, 0, -1, "Reload"],
    [88, 0, -1, "Roll"], [108, 0, -1, "Fire"], [140, 0, -1, "Fire"],
    [166, -1, 0], [196, 1, 0], [226, 0, 3, "Fire"],
    [309, 0, 0, "Reload"], [408, 0, 0],
  ],
  amber: [
    [0, 0, 1], [28, 0, 1, "Reload"], [152, 0, 0], [182, 0, -3],
    [197, 0, -3, "Fire"], [258, 0, 0], [280, 0, 1, "Roll"],
    [343, 0, -1], [412, 0, 0],
  ],
};

export function rangeBase(scene) {
  // Retain small-scene's environment, lights, camera and floor in this copy.
  const [header, ...rows] = scene.split("[[entities]]");
  const floor = rows.findIndex(row => row.includes('"Courtyard Floor"'));
  if (floor < 0) throw new Error("Missing small-scene floor");
  const stage = rows.slice(0, floor + 1).map(row => {
    if (!row.includes('"falx.camera"')) return row;
    const eye = "[3.6, 4.2, 9.0]";
    return row.replace(/eye = \[[^\]]+\]/, "eye = " + eye)
      .replace(/translation = \[[^\]]+\]/, "translation = " + eye)
      .replace(/look_at = \[[^\]]+\]/, "look_at = [0.0, 0.85, -0.2]");
  });
  return [header.replace(/^name = .+$/m, 'name = "Courier range"'), ...stage].join("[[entities]]");
}

function rangeScene({ level, actors, lamps }, slots, mode) {
  const { behaviorUid, uiUid, sceneUid } = mode;
  if (sceneUid) {
    level = level.replace(/^uid = .+$/m, `uid = "${sceneUid}"`)
      .replace(/^name = .+$/m, `name = "${mode.name}"`);
  }
  let next = Number(level.match(/^next_id = (\d+)/m)[1]);
  function entity(name, components) {
    const id = next++;
    level += `
[[entities]]
id = ${id}
[entities.components]
"falx.name" = { value = "${name}" }
"falx.hierarchy" = { order = ${id - 1} }
${components}
`;
  }
  const box = (name, position, size, material) => entity(name,
    `"falx.transform" = { translation = ${JSON.stringify(position)}, scale = ${JSON.stringify(size)} }
"falx.mesh_renderer" = { mesh = "d7b6e9ed-5167-5e12-8de7-6ee235e18c49", material_overrides = [{ slot = "main", material = "${material}" }] }`);
  box("Range wall", [0, 0.75, wallFace - 0.2], [7, 1.5, 0.4], slots.trim);
  for (const [label, side, color] of [["A", -1, slots.shell], ["B", 1, slots.signal]]) {
    box(label + " wall band", [side * 1.75, 1.28, wallFace], [3.4, 0.13, 0.025], color);
    box(label + " side line", [side * 3.2, 0.004, 0], [0.05, 0.008, 5.8], color);
    box(label + " stop line", [side * 1.63, 0.004, wallFace + clearance], [3.07, 0.008, 0.05], color);
  }
  box("Lane divider", [0, 0.004, 0], [0.06, 0.008, 5.8], slots.trim);
  mode.addTerrain?.(box, slots);
  const refs = ["teal", "amber"].map((key, i) =>
    `${key} = { entity = ${actors[i]} }, ${key}_lamp = { entity = ${lamps[i]} }`);
  entity("Range controls", `"falx.transform" = {}
"falx.ui_document" = { asset = "${uiUid}" }
"falx.behaviors" = { bindings = [{ key = 1, behavior = "${behaviorUid}", overrides = { ${refs.join(", ")} } }] }`);
  return level.replace(/^next_id = (\d+)/m, "next_id = " + next);
}

function hud({ uiUid }, locomotion) {
  const labels = [
    ["mode", "COURIER RANGE    /    Waiting for both actors", [1, 1, 1, 1]],
    ["teal", "A    Waiting for the teal courier", [0.34, 0.95, 1, 1]],
    ["amber", "B    Waiting for the amber courier", [1, 0.72, 0.34, 1]],
    ["controls", "1/2 Select   WASD Move   Shift Run   F Fire   R Reload   Space Roll   T Auto", [0.84, 0.87, 0.96, 1]],
  ];
  if (locomotion) labels.push(["contact", "Waiting for foot contacts", [1, 0.85, 0.55, 1]]);
  return `format = "falx.ecs"
version = 1
uid = "${uiUid}"
kind = "ui"
name = "Courier status"
next_id = ${labels.length + 2}

[[entities]]
id = 1
[entities.components]
"falx.name" = { value = "range_panel" }
"falx.hierarchy" = {}
"falx.layout" = { value = { flex_direction = "column", align_items = "flex_start", width = { percent = 100.0 }, padding = { left = { px = 12.0 }, top = { px = 10.0 } } } }
${labels.map(([key, text, color], i) => `
[[entities]]
id = ${i + 2}
[entities.components]
"falx.name" = { value = "${key}" }
"falx.hierarchy" = { parent = 1, order = ${i} }
"falx.layout" = { value = { width = { px = 548.0 }, height = { px = 24.0 }, padding = { left = { px = 10.0 } }, align_items = "center" } }
"falx.background" = { value = [0.015, 0.026, 0.044, 0.9] }
"falx.text" = { value = { content = "${text}", size = ${i === 3 ? 12 : 14}.0, wrap = false, color = ${JSON.stringify(color)} } }
`).join("")}`;
}

const guide = `# 双信使演练

从仓库根目录运行 \`node engine/tools/character-animation/project.mjs --scenario\`。
输出的路径可以直接传给 \`restart_editor.ps1 -Project\`，追加 \`-Web\` 可切换到 Web 编辑器。
打开 assets/animations/locomotion.animgraph.json 查看状态组、Gait 复用姿态和 Reload 三段动作。
在「姿态图」页选择叠加动作 Fire，暂停并拖到 0.25 秒。将 upperWeight 从 1 调到 0，观察举枪分支和手臂变化。
speed 控制移动，upperWeight 只调上半身动作的视觉权重。开火事件和翻滚位移仍由时间线推进。

运行场景后，每 7 秒自动演练一轮。面板显示当前采样片段、每步期望和实际毫米数、已发射次数和已完成换弹次数。
青色 A 边跑边开火，在换弹中段翻滚撞墙。过早开火会被拒绝，进入恢复窗口后可开火。
橙色 B 在自己的跑道独立行走并完成换弹。枪口灯只在实际开火事件时放大。
首次连续演练结束时，A 应开火 3 次、完成换弹 1 次，B 应开火 1 次、完成换弹 1 次。计数会跨轮累加。
首轮玩法日志会记录各次请求，A 在第 108 步附近应显示 Fire denied，第 140 步附近应显示 Fire OK。

## 手动复测

1. 点击运行视口，按 1 或 2 接管 A 或 B。另一个角色停止接收移动命令，已启动的动作可自然结束。T 重新开始自动演练。
2. WASD 移动，Shift 加速。按住 W 靠墙后继续前进，确认期望位移非零而实际位移为零。A、D 沿墙走，S 离墙，应立即按当前步速移动。
3. 移动时按 F 开火，观察腿部和枪口。按 R 完成一次换弹，再按 R 并在约 0.65 秒后按空格。第二次换弹应被翻滚打断，完成次数不增加。
4. 翻滚开始 0.35 秒后点按 F，应显示拒绝。松开并在翻滚开始约 0.85 秒后再按 F，应开火。检查动画实例中两个角色的动作、事件、位移和挂点。

从仓库根目录运行 \`node --test engine/tools/character-animation.test.mjs\` 回归基础夹具、演练场景及资源 Cook。
测试使用预先构建的 Release CLI，支持 FALX_CLI。玩法脚本在编辑器 Play 或导出时编译。
`;

export async function installScenario(project, cast, slots, { locomotion = false } = {}) {
  const mode = locomotion ? course : range;
  const manifest = join(project, "project.toml");
  let source = await readFile(manifest, "utf8");
  if (mode.sceneUid) source = source.replace(/^entry_scene = .+$/m, `entry_scene = "${mode.sceneUid}"`);
  await writeFile(manifest, source.replace(/^name = .+$/m, `name = "${mode.name}"`));
  await mkdir(join(project, "assets/ui"), { recursive: true });
  await writeFile(join(project, "assets/ui/courier.ui.toml"), hud(mode, locomotion));
  await writeFile(join(project, "gameplay/courier_drill.rs"), gameplay(locomotion));
  await writeFile(join(project, "gameplay/courier_drill.rs.meta"),
    `uid = "${mode.behaviorUid}"\nimporter_version = 2\nkind = "behavior"\n`);
  await writeFile(join(project, "README.md"), locomotion ? previewGuide : guide);
  return rangeScene(cast, slots, mode);
}

function gameplay(locomotion) {
  const cues = track => track.map(([tick, x, z, action = ""]) =>
    `    Cue(${tick}, [${x}.0, ${z}.0], "${action}"),`).join("\n");
  return `// @property teal entity
// @property amber entity
// @property teal_lamp entity
// @property amber_lamp entity
use falx_runtime::{
    animation::{
        AnimationClock, CharacterController, CharacterPhysics, Edge, Motion, MovementBounds,
        RuntimeAnimator, Value,
    },
    ecs::Entity,
    foundation::{
        Result, Transform,
        math::{Mat4, Vec3},
    },
    gameplay::{GameplayContext, GameplayHost},
    input::{InputState, KeyCode::*},
    scene::Pose,
};
use std::sync::Arc;
${locomotion ? helpers : ""}
#[derive(Clone, Copy, Default)]
struct Cue(u64, [f32; 2], &'static str);

const TEAL: &[Cue] = &[
${cues(drill.teal)}
];
const AMBER: &[Cue] = &[
${cues(locomotion ? amberCourse(drill.amber) : drill.amber)}
];

// Use the animation clock, even if a display frame covers several fixed steps.
fn scheduled(track: &[Cue], frame: u64, last: Option<u64>) -> Cue {
    let mut cue = *track.iter().rev().find(|cue| cue.0 <= frame).unwrap();
    if last.is_some_and(|t| t <= frame && t >= cue.0) {
        cue.2 = "";
    }
    cue
}

fn manual(input: &InputState) -> Cue {
    if input.keyboard_captured_by_ui {
        return Cue::default();
    }
    let axis = |p, n| (input.is_key_down(p) as i8 - input.is_key_down(n) as i8) as f32;
    let (x, z) = (axis(D, A), axis(S, W));
    let speed = if input.shift_down() { 3.0 } else { 1.0 };
    let scale = speed / x.hypot(z).max(1.0);
    let action = if input.is_key_just_pressed(Space) {
        "Roll"
    } else if input.is_key_just_pressed(R) {
        "Reload"
    } else if input.is_key_just_pressed(F) {
        "Fire"
    } else {
        ""
    };
    Cue(0, [x * scale, z * scale], action)
}

// Only the controller writes roots. Clamp this step's motion, discarding
// blocked travel, and use the same sweep for event-time muzzle positions.
#[derive(Clone, Copy, PartialEq)]
struct Range {
    actors: [Entity; 2],
    heading: [f32; 2],${locomotion ? "\n    gait: [Gait; 2]," : ""}
}

impl CharacterController for Range {
    fn move_root(&self, actor: Entity, root: &mut Transform, intent: Motion, dt: f32) {
        let Some(i) = self.actors.iter().position(|&id| id == actor) else {
            return MovementBounds::default().move_root(actor, root, intent, dt);
        };
${locomotion ? steer : "        root.rotation[1] = self.heading[i];"}
        let (lo, hi) = if i == 0 { (-2.6, -0.6) } else { (0.6, 2.6) };
        MovementBounds {
            min: Vec3::new(lo, 0.0, ${(wallFace + clearance).toFixed(1)}),
            max: Vec3::new(hi, 0.0, 2.0),
        }
        .move_root(actor, root, intent, dt);${locomotion ? support : ""}
    }
${locomotion ? groundQuery : ""}
    fn root_at(
        &self,
        actor: Entity,
        mut start: Transform,
        _: Transform,
        intent: Motion,
        fraction: f32,
    ) -> Mat4 {
        if intent != Motion::default() {
            self.move_root(actor, &mut start, intent, fraction * AnimationClock::STEP);
        }
        Mat4::from(start.affine())
    }
}

#[derive(Default)]
struct Stats {
    shots: u64,
    reloads: u64,
    flash_until: u64,
    command: String,
}

impl Stats {
    fn update(&mut self, actor: &mut RuntimeAnimator, cue: Cue) -> Result<String> {
        // Count actual events from the preceding batch, never requested actions.
        for e in &actor.events {
            if e.event.edge != Edge::Point {
                continue;
            }
            let clip = &actor.player.program().source.clips[e.event.clip];
            match clip.events[e.event.notify].name.as_str() {
                "Fire" if e.socket.is_some() => {
                    self.shots += 1;
                    self.flash_until = e.tick + 8;
                }
                "Reloaded" => self.reloads += 1,
                _ => {}
            }
        }
        let Cue(_, [x, z], action) = cue;
        actor.player.set("speed", Value::Float(x.hypot(z)))?;
        if !action.is_empty() {
            self.command = match ${locomotion ? "request(actor, action)" : "actor.player.play(action)"} {
                Ok(_) => format!("{action} OK"),
                Err(_) => format!("{action} denied"),
            };
        }
        let clips = &actor.player.program().source.clips;
        let clip = actor
            .player
            .samples()
            .last()
            .map_or("-", |s| clips[s.clip].name.as_str());
        let mm = |m: Motion| ${locomotion ? "m.translation[0].hypot(m.translation[2])" : "Vec3::from(m.translation).length()"} * 1000.0;
        let (want, got) = (mm(actor.intent), mm(actor.actual));
        let stop = if got + 0.1 < want { " STOP" } else { "" };
        Ok(format!(
            "{clip}    {want:.0} / {got:.0} mm{stop}    shots {}    reloads {}    {}",
            self.shots, self.reloads, self.command
        ))
    }
}

#[derive(Default)]
pub struct Behavior {
    previous: Option<CharacterPhysics>,
    range: Option<Range>,
    stats: [Stats; 2],
    manual: Option<usize>,
    epoch: Option<u64>,
    last: Option<u64>,
}

impl GameplayHost for Behavior {
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        let (Some(a), Some(b)) = (ctx.bound_entity("teal"), ctx.bound_entity("amber")) else {
            return Ok(());
        };
        let actors = [a, b];
        if actors
            .iter()
            .any(|&id| ctx.world.ecs.get::<RuntimeAnimator>(id).is_none())
        {
            return Ok(());
        }

        let tick = ctx.world.ecs.resource::<AnimationClock>().tick;
        let input = ctx.input();${locomotion ? "\n        let neutral = !input.keyboard_captured_by_ui && input.is_key_down(G);" : ""}
        if !input.keyboard_captured_by_ui {
            if input.is_key_just_pressed(Digit1) {
                self.manual = Some(0);
            } else if input.is_key_just_pressed(Digit2) {
                self.manual = Some(1);
            } else if input.is_key_just_pressed(T) {
                self.manual = None;
                self.epoch = Some(tick);
                self.last = None;
            }
        }
        let elapsed = tick.saturating_sub(*self.epoch.get_or_insert(tick));
        let frame = elapsed % ${drill.ticks};
        let mut commands = [Cue::default(); 2];
        let mode = if let Some(i) = self.manual {
            commands[i] = manual(input);
            ["MANUAL A", "MANUAL B"][i]
        } else {
            commands = [TEAL, AMBER].map(|track| scheduled(track, frame, self.last));
            "AUTO"
        };
        self.last = Some(frame);
        ctx.set_text(
            "mode",
            format!("${locomotion ? course.banner : range.banner}"),
        );

        let mut range = self.range.unwrap_or(Range {
            actors,
            heading: [0.0; 2],${locomotion ? "\n            gait: [Gait::default(); 2]," : ""}
        });
        range.actors = actors;
        for (i, (key, lamp, label)) in [("teal", "teal_lamp", "A"), ("amber", "amber_lamp", "B")]
            .into_iter()
            .enumerate()
        {
            let cue = commands[i];
            let [x, z] = cue.1;
            if x != 0.0 || z != 0.0 {
                range.heading[i] = x.atan2(z);
            }
            let stats = &mut self.stats[i];
            ${locomotion ? `let line = {
                let mut actor = ctx.animator(actors[i]).unwrap();
                range.gait[i] = Gait::configure(&mut actor, cue, neutral)?;
                stats.update(&mut actor, cue)?
            };` : "let line = stats.update(&mut ctx.animator(actors[i]).unwrap(), cue)?;"}
            if !cue.2.is_empty() && self.manual.is_none() && elapsed < ${drill.ticks} {
                ctx.log(format!("Courier {label} tick {frame} {line}"));
            }
            ctx.set_text(key, format!("{label}    {line}"));
            if let Some(id) = ctx.bound_entity(lamp)
                && let Some(mut local) = ctx.world.ecs.get_mut::<Pose>(id)
            {
                let scale = [if tick < stats.flash_until { 0.23 } else { 0.06 }; 3];
                if local.scale != scale {
                    local.scale = scale;
                }
            }
        }
${locomotion ? `        let [left, right] = actors.map(|id| contact(ctx, id));
        ctx.set_text("contact", format!("A   {left}       B   {right}"));
` : ""}        if self.range != Some(range) {
            let mut physics = ctx.world.ecs.resource_mut::<CharacterPhysics>();
            let previous = std::mem::replace(&mut *physics, CharacterPhysics(Arc::new(range)));
            self.previous.get_or_insert(previous);
            self.range = Some(range);
        }
        Ok(())
    }

    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        if let Some(previous) = self.previous.take() {
            ctx.world.ecs.insert_resource(previous);
        }
        Ok(())
    }
}
`;
}
