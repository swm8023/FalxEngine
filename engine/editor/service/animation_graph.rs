//! Shared authoring and inspection commands. Saving is a two-phase operation:
//! prepare text here, then let the project server commit it against the base hash.
use crate::DirectoryProject;
use falx_build::registry::{AssetRegistry, source_to_package_path};
use falx_runtime::{
    animation::{AnimationClock, GraphSource, Player, Program, Value, inspect_world},
    application::{Application, WorldCommand},
    ecs::{EcsWorld, EcsWorldExt, Entity, Resource},
    fileloader::uid::{AssetUid, ResourceKind, builtin_uids},
    filesystem::validate_path,
    foundation::{
        Error, Result, WorldId, ensure,
        math::{Mat4, Vec3},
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

pub(crate) const WORLD_MODEL_PREVIEW: WorldId = WorldId(2);
pub(crate) const PREVIEW_SUBJECT: u32 = 5;
const SUFFIX: &str = ".animgraph.json";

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
    Ok((path, program))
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
    },
    Inspect,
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
        } => {
            let (_, program) = prepare_graph(source)?;
            app.dispatch(PreviewGraph {
                program: Arc::new(program),
                time,
                parameters,
                action,
            })
        }
        Request::Inspect => Ok(app.dispatch(InspectPlay)),
    }
}

struct InspectPlay;

impl WorldCommand for InspectPlay {
    type Reply = Json;
    fn apply(self, app: &mut Application) -> Json {
        app.worlds
            .get_mut(&WORLD_PLAY)
            .map_or_else(|| json!([]), |world| inspect_world(&mut world.ecs))
    }
}

struct PreviewGraph {
    program: Arc<Program>,
    time: f32,
    parameters: BTreeMap<String, Value>,
    action: Option<String>,
}

impl WorldCommand for PreviewGraph {
    type Reply = Result<Json>;

    fn apply(self, app: &mut Application) -> Result<Json> {
        ensure(
            app.active_world == Some(WORLD_MODEL_PREVIEW),
            "预览窗口已关闭",
        )?;
        ensure(self.time.is_finite() && self.time >= 0., "无效的预览时间")?;
        let world = app
            .worlds
            .get_mut(&WORLD_MODEL_PREVIEW)
            .ok_or_else(|| Error("无预览世界".into()))?;
        // The input is an absolute seek. A new instance ensures that backward
        // seeks and parameter edits cannot inherit triggers or send game events.
        let mut player = Player::from_store(self.program, &app.assets)?;
        for (name, value) in self.parameters {
            player.set(&name, value)?;
        }
        if let Some(name) = self.action {
            player.play(&name)?;
        }
        // An exit-phase gate may open between the origin and the cursor.
        // Replay the same fixed ticks as Play, plus a fractional final tick.
        if player.program().source.transitions.is_empty() {
            player.advance(self.time)?;
        } else {
            let steps = self.time / AnimationClock::STEP;
            ensure(steps <= 1_048_576., "预览时间过长")?;
            for _ in 0..steps as u32 {
                player.advance(AnimationClock::STEP)?;
            }
            if steps.fract() > 0. || self.time == 0. {
                player.advance(steps.fract() * AnimationClock::STEP)?;
            }
        }
        player.solve()?;
        world
            .ecs
            .try_resource_scope::<RigPreview, _>(|ecs, preview| {
                ensure(
                    preview.skeleton == player.program().source.skeleton
                        && preview.rig == player.skeleton().rig,
                    "请打开与动画图匹配的模型骨架",
                )?;
                preview.present(
                    ecs,
                    &world.source_id_to_entity,
                    &[],
                    Vec3::ZERO,
                    player.globals(),
                    |index| player.palette(index),
                )
            })
            .ok_or_else(|| Error("请先打开模型骨架预览".into()))??;
        Ok(player.snapshot())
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
    pub clip: Option<AssetUid>,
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
