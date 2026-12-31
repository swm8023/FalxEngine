//! Playback is a preview-world operation. No scene or authoring state is mutated.
use super::*;
use crate::service::animation_graph::{self, RigPreview as Preview};
use falx_runtime::{
    application::{Application, WorldCommand},
    ecs::{EcsWorld, Entity},
    fileloader::cooked::AnimationClipAsset,
};
use serde_json::json;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

struct ResetRigPreview;

impl WorldCommand for ResetRigPreview {
    type Reply = ();

    fn apply(self, app: &mut Application) {
        if let Some(world) = app.worlds.get_mut(&WORLD_MODEL_PREVIEW) {
            Preview::reset(&mut world.ecs, &mut app.lifecycle);
        }
    }
}

pub(super) fn reset() {
    runtime::with(|s| s.app.dispatch(ResetRigPreview));
}

pub(crate) fn removed(uid: AssetUid) {
    runtime::with(|s| {
        let preview = s
            .app
            .worlds
            .get(&WORLD_MODEL_PREVIEW)
            .and_then(|world| world.ecs.get_resource::<Preview>());
        if preview.is_some_and(|p| {
            p.skeleton == uid
                || p.requested_clip == Some(uid)
                || p.program.as_ref().is_some_and(|program| {
                    program.source.uid == uid || program.assets().any(|(id, _)| id == uid)
                })
        }) {
            s.app.dispatch(ResetRigPreview);
        }
    });
}

fn send(data: Result<serde_json::Value>) -> i32 {
    runtime::result(data.and_then(|v| {
        runtime::output(serde_json::to_vec(&v).map_err(|e| Error(e.to_string()))?);
        Ok(())
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_animation_graph() -> i32 {
    let input = runtime::take_input();
    send(EDITOR.with(|editor| {
        runtime::with(|s| animation_graph::execute(&editor.borrow().project, &mut s.app, &input))
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_rig_open() -> i32 {
    send(open())
}
fn open() -> Result<serde_json::Value> {
    let meshes: Vec<(usize, AssetUid)> =
        serde_json::from_slice(&runtime::take_input()).map_err(|e| Error(e.to_string()))?;
    let PreparedRig {
        mut scene,
        preview,
        center,
        response,
    } = runtime::with(|s| s.app.dispatch(PrepareRigPreview(meshes)))?;
    EDITOR.with(|e| project_asset_preview(&e.borrow().project, &mut scene))?;
    // GPU work stays on the browser owner. A failed warm-up leaves the
    // working static preview in place.
    if !preview.rig.skins.is_empty() {
        runtime::with(|s| s.warm_skinning())
            .map_err(|e| Error(format!("GPU 蒙皮不可用，显示静态模型 · {e}")))?;
    }
    runtime::preview_scene(WORLD_MODEL_PREVIEW, &scene, &[])?;
    runtime::with(|s| {
        s.app.dispatch(InstallRigPreview {
            preview,
            center,
            aspect: s.width.max(1) as f32 / s.height.max(1) as f32,
        })
    })?;
    Ok(response)
}

struct PreparedRig {
    scene: SceneAsset,
    preview: Preview,
    center: Vec3,
    response: serde_json::Value,
}

struct PrepareRigPreview(Vec<(usize, AssetUid)>);

impl WorldCommand for PrepareRigPreview {
    type Reply = Result<PreparedRig>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let meshes = self.0;
        let store = &app.assets;
        let mesh = |uid| {
            store
                .get_mesh_by_uid(uid)
                .map(|(_, m)| m)
                .ok_or_else(|| Error("模型尚未加载".into()))
        };
        let first = meshes.first().ok_or_else(|| Error("缺少模型".into()))?.1;
        let source = mesh(first)?;
        let rig = source
            .binding
            .as_ref()
            .ok_or_else(|| Error("缺少模型层级".into()))?
            .rig
            .clone();
        if let Some(message) = &rig.diagnostic {
            return Err(Error(message.clone()));
        }
        let order = rig.order()?;
        let rest = rig.sample(None, 0.)?;
        let mut scene = build_asset_preview_scene(first, None, None);
        let template = falx_runtime::fileloader::cooked::RenderBundle::project(
            &scene.entities.pop().unwrap(),
        )?;
        let mut parts = vec![];
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = -min;
        for (i, node) in rig.nodes.iter().enumerate() {
            let Some(index) = node.mesh.filter(|_| rig.active(i)) else {
                continue;
            };
            let uid = meshes
                .iter()
                .find(|m| m.0 == index)
                .ok_or_else(|| Error("缺少子网格".into()))?
                .1;
            let asset = mesh(uid)?;
            let binding = asset
                .binding
                .as_ref()
                .ok_or_else(|| Error("缺少绑定".into()))?;
            if let Some(message) = &binding.rig.diagnostic {
                return Err(Error(message.clone()));
            }
            let mut entity = template.clone();
            entity.id = PREVIEW_SUBJECT + i as u32;
            entity.name = node.name.clone();
            entity.mesh_renderer.as_mut().unwrap().mesh = uid;
            scene.entities.push(entity.record(4 + i as u32));
            parts.push(i);
            // Bound the bind pose by its joint influences. No vertex readback is needed.
            let mut extend = |v: Vec3| {
                min = min.min(v);
                max = max.max(v);
            };
            if let Some(skin) = node.skin {
                let matrices = rest.palette(&rig.skins[skin]);
                ensure(
                    !binding.weights.is_empty()
                        && binding.weights.len().is_multiple_of(asset.vertices.len()),
                    "无效的蒙皮权重",
                )?;
                let stride = binding.weights.len() / asset.vertices.len();
                for (i, w) in binding.weights.iter().enumerate() {
                    let v = &asset.vertices[i / stride];
                    for (&id, &weight) in w.joints.iter().zip(&w.weights) {
                        let m = matrices
                            .get(id as usize)
                            .ok_or_else(|| Error("关节索引越界".into()))?;
                        if weight > 0. {
                            extend(m.transform_point3(v.position.into()));
                        }
                    }
                }
            } else {
                for v in &asset.vertices {
                    extend(rest.global[i].transform_point3(v.position.into()));
                }
            }
        }
        ensure(!parts.is_empty(), "默认场景中没有可见网格")?;
        let radius = ((max - min).length() * 0.5).max(0.001);
        let root = rig.motion_root();
        let mut joints = std::collections::BTreeSet::new();
        for &i in &parts {
            if let Some(s) = rig.nodes[i].skin {
                joints.extend(rig.skins[s].joints.iter().copied());
            }
        }
        let tree: Vec<_> = order
            .into_iter()
            .filter(|i| joints.contains(i))
            .map(|i| {
                let mut parent = rig.nodes[i].parent;
                while let Some(p) = parent {
                    if joints.contains(&p) {
                        break;
                    }
                    parent = rig.nodes[p].parent;
                }
                json!({"id":i,"name":rig.nodes[i].name,"parent":parent})
            })
            .collect();
        let result = json!({"root":root,"joints":tree,"parts":parts.iter().map(|&i|json!({"id":i,"name":rig.nodes[i].name,"mesh":rig.nodes[i].mesh})).collect::<Vec<_>>()});
        Ok(PreparedRig {
            scene,
            center: (min + max) * 0.5 - Vec3::Y * radius * 0.13,
            response: result,
            preview: Preview {
                skeleton: first,
                rig,
                parts,
                root,
                scale: radius,
                ..Default::default()
            },
        })
    }
}

struct InstallRigPreview {
    preview: Preview,
    center: Vec3,
    aspect: f32,
}

impl WorldCommand for InstallRigPreview {
    type Reply = Result<()>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        ensure(
            app.active_world == Some(WORLD_MODEL_PREVIEW),
            "预览窗口已关闭",
        )?;
        let Self {
            preview,
            center,
            aspect,
        } = self;
        let mut camera = app
            .camera_pose()
            .ok_or_else(|| Error("无预览相机".into()))?;
        let radius = preview.scale;
        let distance = 1.31 * radius / ((camera.fov_y * 0.5).tan() * aspect.min(1.)).atan().sin();
        camera.eye = (center + Vec3::new(0.3, 0.14, 1.).normalize() * distance).to_array();
        camera.look_at = center.to_array();
        camera.near = (distance * 0.005).clamp(0.0001, 0.05);
        camera.far = (distance * 20.).max(320.);
        app.set_camera(camera)?;
        app.camera_cut();
        let world = app
            .worlds
            .get_mut(&WORLD_MODEL_PREVIEW)
            .ok_or_else(|| Error("无预览世界".into()))?;
        preview.install(&mut world.ecs, &app.assets, &mut app.lifecycle);
        Ok(())
    }
}

#[derive(Deserialize)]
struct Request {
    clip: Option<AssetUid>,
    time: f32,
    motion: bool,
    follow: bool,
    hidden: Vec<usize>,
    bones: bool,
    selected: Option<usize>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_rig_sample() -> i32 {
    let request = serde_json::from_slice(&runtime::take_input()).map_err(|e| Error(e.to_string()));
    send(request.and_then(|req| {
        runtime::with(|s| {
            s.app.dispatch(SampleRigPreview {
                req,
                aspect: s.width.max(1) as f32 / s.height.max(1) as f32,
            })
        })
    }))
}

struct SampleRigPreview {
    req: Request,
    aspect: f32,
}

impl WorldCommand for SampleRigPreview {
    type Reply = Result<serde_json::Value>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        ensure(
            app.active_world == Some(WORLD_MODEL_PREVIEW),
            "预览窗口已关闭",
        )?;
        let before = app.camera_pose().ok_or_else(|| Error("无相机".into()))?;
        let mut camera = before;
        let world = app
            .worlds
            .get_mut(&WORLD_MODEL_PREVIEW)
            .ok_or_else(|| Error("无预览世界".into()))?;
        let entities = &world.source_id_to_entity;
        let result = world
            .ecs
            .try_resource_scope::<Preview, _>(|ecs, mut preview| {
                let clip =
                    preview.bind_clip(ecs, &app.assets, &mut app.lifecycle, self.req.clip)?;
                preview.update(
                    ecs,
                    entities,
                    self.req,
                    clip.as_ref()
                        .map(|(version, data)| (*version, data.as_ref())),
                    &mut camera,
                    self.aspect,
                )
            })
            .ok_or_else(|| Error("无预览模型".into()))??;
        if camera != before {
            app.set_camera(camera)?;
        }
        Ok(result)
    }
}

impl Preview {
    fn switch(&mut self, clip: Option<&AnimationClipAsset>) -> Result<Vec<f32>> {
        self.path.clear();
        let mut times = vec![];
        if let Some(c) = clip {
            if c.tracks.is_empty() {
                return Err(Error("片段没有可播放的轨道".into()));
            }
            for t in &c.tracks {
                times.extend_from_slice(&t.times);
            }
            times.sort_unstable_by(f32::total_cmp);
            times.dedup();
            if let Some(r) = self.root {
                for k in 0..=64 {
                    let pose = self.rig.sample(clip, c.duration * k as f32 / 64.)?;
                    self.path.push(pose.global[r].w_axis.truncate());
                }
                self.origin = self.path[0];
            }
        }
        Ok(times)
    }
    fn update(
        &mut self,
        ecs: &mut EcsWorld,
        entities: &std::collections::HashMap<u32, Entity>,
        req: Request,
        clip: Option<(u64, &AnimationClipAsset)>,
        camera: &mut CameraPose,
        aspect: f32,
    ) -> Result<serde_json::Value> {
        let revision = req.clip.zip(clip.map(|(version, _)| version));
        let clip = clip.map(|(_, data)| data);
        let keys = if self.clip != revision {
            self.clip = None;
            let keys = self.switch(clip)?;
            self.clip = revision;
            Some(keys)
        } else {
            None
        };
        let pose = self.rig.sample(clip, req.time)?;
        let offset = self
            .root
            .filter(|_| clip.is_some())
            .map(|r| pose.horizontal(r, self.origin))
            .unwrap_or_default();
        let shift = if req.motion { Vec3::ZERO } else { -offset };
        let follow = if req.motion && req.follow {
            offset
        } else {
            Vec3::ZERO
        };
        if self.follow != follow {
            camera.eye = (Vec3::from(camera.eye) + follow - self.follow).to_array();
            camera.look_at = (Vec3::from(camera.look_at) + follow - self.follow).to_array();
            ensure(camera.valid(), "invalid camera")?;
            self.follow = follow;
        }
        self.present(ecs, entities, &req.hidden, shift, &pose.global, |skin| {
            Ok(pose.palette(&self.rig.skins[skin]))
        })?;
        let proj = camera.projection(aspect);
        let point = |p: Vec3| {
            let p = proj.project(p);
            (p.w > 0.00001).then(|| [0.5 + p.x / p.w * 0.5, 0.5 - p.y / p.w * 0.5])
        };
        let joints = if req.bones {
            pose.global
                .iter()
                .map(|m| point(m.w_axis.truncate() + shift))
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let trs = req.selected.and_then(|i| pose.local.get(i)).map(|t| {
            json!([
                t.translation.to_array().as_slice(),
                t.rotation.to_array().as_slice(),
                t.scale.to_array().as_slice()
            ])
        });
        let mut grid = vec![];
        let mut trail = vec![];
        if req.motion
            && let Some(c) = clip
            && let Some(root) = self.root
        {
            let step = self.scale * 0.5;
            let ground = Vec3::new(self.origin.x, 0., self.origin.z);
            for axis in [Vec3::X, Vec3::Z] {
                for i in -8..=8 {
                    let p = ground + axis.cross(Vec3::Y) * step * i as f32;
                    grid.push([point(p - axis * step * 8.), point(p + axis * step * 8.)]);
                }
            }
            for (i, &p) in self.path.iter().enumerate() {
                if c.duration * i as f32 / 64. < req.time {
                    trail.push(point(p));
                }
            }
            trail.push(point(pose.global[root].w_axis.truncate()));
        }
        Ok(
            json!({"joints":joints,"trs":trs,"grid":grid,"trail":trail,"keys":keys,
                "duration":clip.map(|c| c.duration),"offset":(offset+shift).to_array()}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::registry::{AssetRecord, source_to_package_path};
    use falx_runtime::{
        fileloader::cooked::{TrackProperty, TransformTrack},
        rig::{Binding, Node, Rig},
        scene::{Visibility, assets::fallback_cube_mesh},
    };

    fn clip(end: f32) -> AnimationClipAsset {
        AnimationClipAsset {
            name: "walk".into(),
            duration: end,
            looping: false,
            tracks: vec![TransformTrack {
                target_node: "part".into(),
                node_index: Some(0),
                interpolation: Default::default(),
                property: TrackProperty::Translation,
                times: vec![0., end],
                values: vec![[0.; 4], [4., 0., 0., 0.]],
            }],
            compressed: None,
        }
    }

    #[test]
    fn preview_reopens_evicted_clip_and_follows_the_current_read_across_reimport() {
        use crate::asset_stream::EditorStream;
        use falx_build::registry::{AssetRecord, source_to_package_path};
        for platform in ["pc", "web"] {
            let mut stream = EditorStream::new(platform, 1);
            let uid = AssetUid::deterministic("preview", platform);
            let mut registry = AssetRegistry::default();
            let path = format!("assets/{platform}.anim.toml");
            registry
                .insert(AssetRecord {
                    uid,
                    kind: ResourceKind::AnimationClip,
                    package_path: source_to_package_path(&path, ".anim.toml").unwrap(),
                    source_file: path,
                    is_builtin: false,
                    sub_name: None,
                    sub_index: None,
                    meta_file: None,
                    source_hash: "walk".into(),
                })
                .unwrap();
            let input = serde_json::to_vec(&json!({"partial":true, "registry":registry})).unwrap();
            runtime::with(|s| {
                s.input_len = input.len();
                s.input = input;
            });
            assert_eq!(editor_sync_backend(), 0);
            stream.preview(1, uid, platform.into(), false).unwrap();
            let (ticket, key) = stream.take_reads().pop().unwrap();
            stream.finish(key.clone(), ticket, Ok(clip(1.).encode().unwrap()));
            assert_eq!(stream.take_replies(), [(1, None)]);
            runtime::with(|s| {
                assert!(
                    s.app
                        .reclaim_unused_now()
                        .contains(&(uid, ResourceKind::AnimationClip))
                );
            });
            // Request a new read before the next frame drains EvictAsset.
            stream.preview(2, uid, platform.into(), false).unwrap();
            assert!(stream.take_replies().is_empty());
            stream.pump_play_scene();
            let (old, _) = stream.take_reads().pop().unwrap();
            runtime::output(b"[]".to_vec());
            stream.sync(false, &[uid]).unwrap();
            let (next, _) = stream.take_reads().pop().unwrap();
            assert_ne!(old, next);
            stream.finish(key.clone(), old, Ok(clip(1.).encode().unwrap()));
            assert!(stream.take_replies().is_empty());
            stream.finish(key, next, Ok(clip(2.).encode().unwrap()));
            assert_eq!(stream.take_replies(), [(2, None)]);
            runtime::with(|s| {
                assert_eq!(
                    s.app.assets.get_animation_by_uid(uid).unwrap().1.duration,
                    2.
                );
            });
        }
    }

    #[test]
    fn graph_and_clip_refresh_replace_only_the_in_flight_revision() {
        use crate::asset_stream::EditorStream;

        let mut stream = EditorStream::new("pc", 4);
        let mut registry = AssetRegistry::default();
        for (kind, suffix, name) in [
            (ResourceKind::AnimationGraph, ".animgraph.json", "actor"),
            (ResourceKind::AnimationClip, ".anim.toml", "walk"),
        ] {
            let uid = AssetUid::deterministic("revision", name);
            let path = format!("assets/{name}{suffix}");
            registry
                .insert(AssetRecord {
                    uid,
                    kind,
                    package_path: source_to_package_path(&path, suffix).unwrap(),
                    source_file: path,
                    is_builtin: false,
                    sub_name: None,
                    sub_index: None,
                    meta_file: None,
                    source_hash: "updated".into(),
                })
                .unwrap();
            assert!(stream.enqueue_uid(uid, Some(kind)));
        }
        let ids: Vec<_> = registry.records.keys().copied().collect();
        let previous = stream.take_reads();
        assert_eq!(previous.len(), 2);
        let input = serde_json::to_vec(&json!({
            "partial": true, "registry": registry, "invalidated_uids": ids
        }))
        .unwrap();
        runtime::with(|s| {
            s.input_len = input.len();
            s.input = input;
        });
        assert_eq!(editor_sync_backend(), 0);
        stream.sync(false, &ids).unwrap();
        let next = stream.take_reads();
        assert_eq!(next.len(), 2);
        for (ticket, key) in previous {
            assert!(next.iter().any(|(t, k)| *t != ticket && *k == key));
            stream.finish(key, ticket, Err("stale".into()));
        }
        assert!(stream.warning.is_none());
    }

    fn imported_project(uid: AssetUid, sub_index: Option<u32>) -> DirectoryProject {
        let mut project = DirectoryProject::new("Preview");
        let path = "assets/models/layers.glb";
        project
            .registry
            .insert(AssetRecord {
                uid,
                kind: ResourceKind::Mesh,
                source_file: path.into(),
                package_path: source_to_package_path(path, ".glb").unwrap(),
                meta_file: Some(format!("{path}.meta")),
                sub_name: sub_index.map(|_| "pedestal".into()),
                sub_index,
                source_hash: "imported".into(),
                is_builtin: false,
            })
            .unwrap();
        project
    }

    #[test]
    fn only_asset_previews_accept_a_raw_import_before_geometry_arrives() {
        use falx_runtime::{fileloader::cooked::ResolvedMaterialV2, residency::GpuResidencyEvent};

        let uid = AssetUid::deterministic("test", "pedestal");
        let mut preview = build_asset_preview_scene(uid, None, None);
        assert!(project_asset_preview(&DirectoryProject::new("Unknown"), &mut preview).is_err());
        for index in [None, Some(0)] {
            let project = imported_project(uid, index);
            project_asset_preview(&project, &mut preview).unwrap();
            assert!(preview.models.is_empty());
            let mut scene = preview.clone();
            scene.name = "Level".into();
            let error = falx_build::mesh_source::project_scene(&mut scene, |id| project.model(id))
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&falx_build::mesh_source::model_path(uid))
            );
        }

        let mut app = Application::default();
        app.load_world_in_slot(WORLD_MODEL_PREVIEW, &preview, 640, 480)
            .unwrap();
        app.set_active_world(WORLD_MODEL_PREVIEW).unwrap();
        for variant in ["coat", "flat"] {
            let mut mesh = fallback_cube_mesh();
            assert!(mesh.binding.is_none());
            let material = AssetUid::deterministic("variant", variant);
            mesh.submeshes[0].default_material = Some(material);
            app.install_streamed_asset(uid, CookedAsset::Mesh(mesh));
            app.simulate(0.).unwrap();
            assert!(
                app.lifecycle
                    .entry(material, ResourceKind::Material)
                    .is_some()
            );
            app.install_streamed_asset(
                material,
                CookedAsset::Material(ResolvedMaterialV2::default_standard_lit()),
            );
            app.apply_gpu_residency_events([GpuResidencyEvent::Ready {
                uid,
                kind: ResourceKind::Mesh,
                version: app.assets.get_mesh_by_uid(uid).unwrap().0,
                vram_bytes: 64,
            }]);
            app.simulate(0.).unwrap();
            let world = &app.worlds[&WORLD_MODEL_PREVIEW];
            let e = world.source_id_to_entity[&PREVIEW_SUBJECT];
            let draw = MeshRenderer::projection(&world.ecs, e).unwrap();
            assert_eq!(draw.mesh.uid, uid);
            assert_eq!(draw.materials[0].as_ref().unwrap().uid, material);
        }
    }

    #[test]
    fn asset_preview_keeps_authored_geometry_and_materials_over_import_defaults() {
        let uid = AssetUid::deterministic("test", "authored");
        let mut project = imported_project(uid, Some(1));
        let mut model =
            falx_build::mesh_source::geometry_model(uid, &fallback_cube_mesh().geometry_info())
                .unwrap();
        let geometry = AssetUid::deterministic("test", "lod0");
        let material = AssetUid::deterministic("test", "authored-slot");
        model.levels[0].geometry = geometry;
        model.slots[0].default_material = Some(material);
        project.registry.models.insert(uid, model);
        let mut scene = build_asset_preview_scene(uid, None, None);
        project_asset_preview(&project, &mut scene).unwrap();
        let mut app = Application::default();
        app.load_world_in_slot(WORLD_MODEL_PREVIEW, &scene, 640, 480)
            .unwrap();
        let world = &app.worlds[&WORLD_MODEL_PREVIEW];
        let e = world.source_id_to_entity[&PREVIEW_SUBJECT];
        let draw = MeshRenderer::projection(&world.ecs, e).unwrap();
        assert_eq!(draw.mesh.uid, geometry);
        assert_eq!(draw.materials[0].as_ref().unwrap().uid, material);
    }

    #[test]
    fn rig_commands_own_only_the_current_preview_world() {
        let mut app = Application::default();
        let uid = AssetUid::deterministic("test", "rig-preview");
        let mut mesh = fallback_cube_mesh();
        mesh.binding = Some(Box::new(Binding {
            rig: Rig {
                roots: vec![0],
                nodes: vec![Node {
                    name: "part".into(),
                    parent: None,
                    mesh: Some(0),
                    skin: None,
                    translation: [1., 0., 0.],
                    rotation: [0., 0., 0., 1.],
                    scale: [1.; 3],
                }],
                ..Default::default()
            },
            weights: Vec::new(),
        }));
        app.assets.upsert_mesh(uid, Arc::new(mesh));
        let mut prepared = app.dispatch(PrepareRigPreview(vec![(0, uid)])).unwrap();
        project_asset_preview(&imported_project(uid, Some(0)), &mut prepared.scene).unwrap();
        assert!(prepared.scene.models.is_empty());
        assert!(app.worlds.is_empty());
        app.load_world_in_slot(WORLD_MODEL_PREVIEW, &prepared.scene, 640, 480)
            .unwrap();
        app.set_active_world(WORLD_MODEL_PREVIEW).unwrap();
        app.dispatch(InstallRigPreview {
            preview: prepared.preview,
            center: prepared.center,
            aspect: 4. / 3.,
        })
        .unwrap();
        let sample = |hidden| SampleRigPreview {
            req: Request {
                clip: None,
                time: 0.,
                motion: false,
                follow: false,
                hidden,
                bones: false,
                selected: Some(0),
            },
            aspect: 4. / 3.,
        };
        let result = app.dispatch(sample(vec![])).unwrap();
        assert_eq!(result["trs"][0][0], 1.);
        let world = &app.worlds[&WORLD_MODEL_PREVIEW];
        let e = world.source_id_to_entity[&PREVIEW_SUBJECT];
        assert_eq!(
            world
                .ecs
                .get::<WorldTransform>(e)
                .unwrap()
                .model
                .translation
                .x,
            1.
        );
        app.dispatch(sample(vec![0])).unwrap();
        let mut model =
            falx_build::mesh_source::geometry_model(uid, &fallback_cube_mesh().geometry_info())
                .unwrap();
        for name in ["flat", "glass"] {
            let material = AssetUid::deterministic("variant", name);
            model.slots[0].default_material = Some(material);
            app.dispatch(RefreshPreviewModels(BTreeMap::from([(uid, model.clone())])))
                .unwrap();
            let world = &app.worlds[&WORLD_MODEL_PREVIEW];
            let draw = MeshRenderer::projection(&world.ecs, e).unwrap();
            assert_eq!(draw.materials[0].as_ref().unwrap().uid, material);
        }
        assert!(
            !app.worlds[&WORLD_MODEL_PREVIEW]
                .ecs
                .get::<Visibility>(e)
                .unwrap()
                .0
        );
        let walk = AssetUid::deterministic("test", "walk");
        let sample_clip = || {
            let mut command = sample(vec![]);
            command.req.clip = Some(walk);
            command.req.time = 0.5;
            command.req.motion = true;
            command
        };
        app.install_streamed_asset(walk, CookedAsset::AnimationClip(clip(1.)));
        let first = app.dispatch(sample_clip()).unwrap();
        assert_eq!(first["keys"], json!([0., 1.]));
        assert_eq!(first["trs"][0][0], 2.);
        assert!(app.reclaim_unused_now().is_empty());
        assert!(app.dispatch(sample_clip()).unwrap()["keys"].is_null());
        app.install_streamed_asset(walk, CookedAsset::AnimationClip(clip(2.)));
        let updated = app.dispatch(sample_clip()).unwrap();
        assert_eq!(updated["keys"], json!([0., 2.]));
        assert_eq!(updated["trs"][0][0], 1.);
        app.dispatch(sample(vec![])).unwrap();
        assert!(
            app.reclaim_unused_now()
                .contains(&(walk, ResourceKind::AnimationClip))
        );
        app.dispatch(ResetRigPreview);
        assert_eq!(app.lifecycle.stats().active_leases, 0);
        assert!(
            app.reclaim_unused_now()
                .contains(&(uid, ResourceKind::Mesh))
        );
        assert!(app.dispatch(sample(vec![])).is_err());
    }
}
