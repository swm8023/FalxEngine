//! Shared authoring and inspection commands. Saving is a two-phase operation:
//! prepare text here, then let the project server commit it against the base hash.
use crate::DirectoryProject;
use falx_build::registry::{AssetRegistry, source_to_package_path};
use falx_runtime::{
    animation::{
        AnimationBudget, AnimationClock, GraphSource, GroundHit, Player, Program, Value,
        inspect_actor,
    },
    application::{Application, WorldCommand},
    ecs::{EcsWorld, EcsWorldExt, Entity, Resource},
    fileloader::uid::{AssetUid, ResourceKind, builtin_uids},
    filesystem::validate_path,
    foundation::{
        Error, Result, WorldId, ensure,
        math::{Mat4, Quat, Vec3},
    },
    gameplay::WORLD_PLAY,
    render::skinning::SkinPose,
    rig::Rig,
    scene::{LocalTransform, Visibility, WorldTransform},
};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

mod dependencies;

pub(crate) const WORLD_MODEL_PREVIEW: WorldId = WorldId(2);
pub(crate) const PREVIEW_SUBJECT: u32 = 5;
const SUFFIX: &str = ".animgraph.json";
// Each history tick solves the entire visual graph synchronously on the host.
const HISTORY_SECONDS: u32 = 10;

pub fn is_graph_path(path: &str) -> bool {
    path.starts_with("assets/")
        && path.ends_with(SUFFIX)
        && validate_path(path).is_ok()
        && source_to_package_path(path, SUFFIX).is_ok()
}

/// Only the registry can select an existing path. A previously unknown UID
/// gets a canonical filename, never a user-supplied name or directory.
fn source_path(registry: &AssetRegistry, uid: AssetUid) -> Result<String> {
    ensure(
        !uid.is_nil() && !builtin_uids::is_builtin(uid),
        "无效的动画图 UID",
    )?;
    if let Some(rec) = registry.get(uid) {
        ensure(
            rec.kind == ResourceKind::AnimationGraph
                && !rec.is_builtin
                && rec.meta_file.is_none()
                && rec.sub_name.is_none()
                && is_graph_path(&rec.source_file)
                && source_to_package_path(&rec.source_file, SUFFIX)? == rec.package_path,
            "UID 未指向可编辑的动画图",
        )?;
        return Ok(rec.source_file.clone());
    }
    let path = format!("assets/animations/{uid}{SUFFIX}");
    let package = source_to_package_path(&path, SUFFIX)?;
    ensure(
        registry.model(uid).is_none() && registry.resolve_path(package.as_str()).is_none(),
        "动画图 UID 或路径已被占用",
    )?;
    Ok(path)
}

pub fn parse_source(path: &str, bytes: &[u8]) -> Result<GraphSource> {
    serde_json::from_slice(bytes).map_err(|e| Error(format!("{path}: {e}")))
}

pub fn prepare(
    registry: &AssetRegistry,
    source: GraphSource,
    partial: bool,
) -> Result<(String, Program)> {
    let path = source_path(registry, source.uid)?;
    ensure(!source.skeleton.is_nil(), "动画图必须指定骨架网格")?;
    let program = Program::compile(source)?;
    validate_dependencies(registry, &program, partial)?;
    Ok((path, program))
}

fn validate_dependencies(registry: &AssetRegistry, program: &Program, partial: bool) -> Result<()> {
    for (id, kind) in program.assets() {
        // A browser catalog only contains the current query. The project
        // service validates every dependency against the authoritative index.
        let valid = registry.get(id).map_or(partial, |r| {
            r.kind == kind && !r.is_builtin && (kind != ResourceKind::Mesh || r.sub_name.is_some())
        });
        if id == program.source.uid || builtin_uids::is_builtin(id) || !valid {
            return Err(Error(format!("动画图引用的 {kind:?} 无效 · {id}")));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Validate {
        source: GraphSource,
    },
    Read {
        uid: AssetUid,
    },
    Write {
        source: GraphSource,
    },
    Preview {
        source: GraphSource,
        time: f32,
        #[serde(default)]
        parameters: BTreeMap<String, Value>,
        action: Option<String>,
        section: Option<String>,
    },
    Inspect {
        entity: Option<String>,
        budget: Option<BudgetSettings>,
    },
}

pub fn execute(project: &DirectoryProject, app: &mut Application, input: &[u8]) -> Result<Json> {
    let request: Request = serde_json::from_slice(input).map_err(|e| Error(e.to_string()))?;
    let registry = &project.registry;
    let prepare_graph = |source| prepare(registry, source, project.is_partial());
    match request {
        Request::Validate { source } => {
            prepare_graph(source)?;
            Ok(json!({"ok":true}))
        }
        Request::Read { uid } => {
            ensure(registry.get(uid).is_some(), "未找到动画图")?;
            let path = source_path(registry, uid)?;
            let bytes = project
                .files
                .get(&path)
                .ok_or_else(|| Error(format!("请先读取动画图 · {path}")))?;
            let source = parse_source(&path, bytes)?;
            ensure(source.uid == uid, "动画图 UID 与资源索引不一致")?;
            serde_json::to_value(source).map_err(|e| Error(e.to_string()))
        }
        Request::Write { source } => {
            let (path, program) = prepare_graph(source)?;
            let source = program.source;
            if let Some(bytes) = project.files.get(&path) {
                ensure(
                    registry.get(source.uid).is_some()
                        && parse_source(&path, bytes)?.uid == source.uid,
                    "拒绝覆盖其他动画图",
                )?;
            }
            let mut content =
                serde_json::to_string_pretty(&source).map_err(|e| Error(e.to_string()))?;
            content.push('\n');
            Ok(json!({"path":path,"content":content}))
        }
        Request::Preview {
            source,
            time,
            parameters,
            action,
            section,
        } => {
            // The document can have unsaved edits under the same UID. Only
            // reuse its immutable plan, and still check the current catalog.
            let cached = app
                .worlds
                .get(&WORLD_MODEL_PREVIEW)
                .and_then(|world| world.ecs.get_resource::<RigPreview>())
                .and_then(|preview| preview.program.as_ref())
                .filter(|program| program.source == source);
            let program = if let Some(program) = cached {
                source_path(registry, source.uid)?;
                validate_dependencies(registry, program, project.is_partial())?;
                Arc::clone(program)
            } else {
                Arc::new(prepare_graph(source)?.1)
            };
            app.dispatch(PreviewGraph {
                program,
                time,
                parameters,
                action,
                section,
            })
        }
        Request::Inspect { entity, budget } => Ok(app.dispatch(InspectPlay { entity, budget })),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetSettings {
    max_visual_solves: Option<u32>,
    hidden_stride: u32,
}

struct InspectPlay {
    entity: Option<String>,
    budget: Option<BudgetSettings>,
}

impl WorldCommand for InspectPlay {
    type Reply = Json;
    fn apply(self, app: &mut Application) -> Json {
        let Some(world) = app.worlds.get_mut(&WORLD_PLAY) else {
            return json!([]);
        };
        if let Some(settings) = self.budget {
            world.ecs.init_resource::<AnimationBudget>();
            world.ecs.resource_mut::<AnimationBudget>().configure(
                settings.max_visual_solves.map(|n| n as usize),
                settings.hidden_stride,
            );
        }
        inspect_actor(&mut world.ecs, self.entity.as_deref())
    }
}

struct PreviewGraph {
    program: Arc<Program>,
    time: f32,
    parameters: BTreeMap<String, Value>,
    action: Option<String>,
    section: Option<String>,
}

impl WorldCommand for PreviewGraph {
    type Reply = Result<Json>;

    fn apply(self, app: &mut Application) -> Result<Json> {
        ensure(
            app.active_world == Some(WORLD_MODEL_PREVIEW),
            "预览窗口已关闭",
        )?;
        ensure(self.time.is_finite() && self.time >= 0., "无效的预览时间")?;
        ensure(
            self.section.is_none() || self.action.is_some(),
            "跳段必须指定动作",
        )?;
        let world = app
            .worlds
            .get_mut(&WORLD_MODEL_PREVIEW)
            .ok_or_else(|| Error("无预览世界".into()))?;
        world
            .ecs
            .try_resource_scope::<RigPreview, _>(|ecs, mut preview| {
                let mut player =
                    preview.bind_graph(ecs, &app.assets, &mut app.lifecycle, &self.program)?;
                self.seek(&mut player)?;
                preview.present(
                    ecs,
                    &world.source_id_to_entity,
                    &[],
                    Vec3::ZERO,
                    player.globals(),
                    |index| player.palette(index),
                )?;
                Ok(player.snapshot())
            })
            .ok_or_else(|| Error("请先打开模型骨架预览".into()))?
    }
}

impl PreviewGraph {
    fn seek(self, player: &mut Player) -> Result<()> {
        // The input is an absolute seek. A new instance ensures that backward
        // seeks and parameter edits cannot inherit triggers or send game events.
        for (name, value) in self.parameters {
            player.set(&name, value)?;
        }
        if let Some(name) = self.action {
            let token = player.play(&name)?;
            if let Some(section) = self.section {
                player.jump(token, &section)?;
            }
        }
        let history = player.requires_history();
        if !history && player.program().source.transitions.is_empty() {
            player.advance(self.time)?;
            return player.solve();
        }
        if history && self.time > HISTORY_SECONDS as f32 {
            return Err(Error(format!(
                "历史预览最长 {HISTORY_SECONDS} 秒。请缩短预览时长，或切换到片段模式查看后续内容。"
            )));
        }
        let steps = self.time / AnimationClock::STEP;
        ensure(steps <= 1_048_576., "预览时间过长")?;
        // A cursor exactly on a tick can round just above it in f32. A
        // spurious tiny step would replace that tick's events and quality.
        let nearest = steps.round();
        let steps = if (steps - nearest).abs() <= f32::EPSILON * steps {
            nearest
        } else {
            steps
        };
        let mut model = Mat4::IDENTITY;
        let mut tick = |dt| -> Result<()> {
            let motion = player.advance(dt)?;
            if history {
                // Compose in the moving root's frame. The preview camera stays
                // centred on the mesh while contacts live in parent space.
                model *= Mat4::from_rotation_translation(
                    Quat::from_rotation_y(motion.yaw),
                    motion.translation.into(),
                );
                ensure(model.is_finite(), "预览根运动超出范围")?;
                player.solve_on(model, &|point| {
                    Some(GroundHit {
                        position: point.with_y(0.),
                        normal: Vec3::Y,
                    })
                })?;
            }
            Ok(())
        };
        // Seed velocity and foot contacts before the first non-zero step.
        if history || self.time == 0. {
            tick(0.)?;
        }
        // Non-temporal graphs still need every exit-phase gate evaluated.
        for _ in 0..steps as u32 {
            tick(AnimationClock::STEP)?;
        }
        if steps.fract() > 0. {
            tick(steps.fract() * AnimationClock::STEP)?;
        }
        if !history {
            player.solve()?;
        }
        Ok(())
    }
}

/// Installed only in the model preview world by editor_rig_open. Both source
/// clip playback and graph inspection present into the same set of mesh parts.
#[derive(Resource, Default)]
pub struct RigPreview {
    pub skeleton: AssetUid,
    pub rig: Rig,
    pub parts: Vec<usize>,
    pub root: Option<usize>,
    pub follow: Vec3,
    pub clip: Option<(AssetUid, u64)>,
    pub(crate) requested_clip: Option<AssetUid>,
    pub(crate) program: Option<Arc<Program>>,
    pub(crate) lease_owner: Option<Entity>,
    pub(crate) rig_version: Option<u64>,
    pub origin: Vec3,
    pub path: Vec<Vec3>,
    pub scale: f32,
}

impl RigPreview {
    pub(crate) fn present(
        &self,
        ecs: &mut EcsWorld,
        entities: &HashMap<u32, Entity>,
        hidden: &[usize],
        shift: Vec3,
        global: &[Mat4],
        palette: impl Fn(usize) -> Result<Vec<Mat4>>,
    ) -> Result<()> {
        for &i in &self.parts {
            let e = *entities
                .get(&(PREVIEW_SUBJECT + i as u32))
                .ok_or_else(|| Error("缺少子网格".into()))?;
            let visible = !hidden.contains(&i);
            if ecs.get::<Visibility>(e).is_none_or(|v| v.0 != visible) {
                ecs.try_insert_component(e, Visibility(visible))?;
            }
            if !visible {
                continue;
            }
            let mut model = Mat4::from_translation(shift);
            if let Some(skin) = self.rig.nodes[i].skin {
                let pose = SkinPose(palette(skin)?.into());
                if ecs.get::<SkinPose>(e) != Some(&pose) {
                    ecs.try_insert_component(e, pose)?;
                }
            } else {
                model *= global[i];
            }
            if ecs.get::<LocalTransform>(e).is_some() {
                ecs.try_remove_component::<LocalTransform>(e);
            }
            if ecs
                .get::<WorldTransform>(e)
                .is_some_and(|t| t.model == model)
            {
                continue;
            }
            let normal_to_world = if model.determinant().abs() > 1e-15 {
                model.inverse().transpose()
            } else {
                Mat4::IDENTITY
            };
            ecs.try_insert_component(
                e,
                WorldTransform {
                    model,
                    normal_to_world,
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
