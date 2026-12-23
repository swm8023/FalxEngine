//! Playback is a preview-world operation. No scene or authoring state is mutated.
use super::*;
use falx_runtime::{
    ecs::EcsWorldExt,
    fileloader::cooked::AnimationClipAsset,
    foundation::math::Mat4,
    render::skinning::SkinPose,
    rig::Rig,
    scene::{LocalTransform, Visibility},
};
use serde_json::json;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

struct Preview {
    rig: Rig,
    parts: Vec<usize>,
    root: Option<usize>,
    follow: Vec3,
    clip: Option<AssetUid>,
    origin: Vec3,
    path: Vec<Vec3>,
    scale: f32,
}
thread_local! {static PREVIEW:RefCell<Option<Preview>>=const{RefCell::new(None)};}
pub(super) fn reset() {
    PREVIEW.with(|s| *s.borrow_mut() = None);
}

fn send(data: Result<serde_json::Value>) -> i32 {
    runtime::result(data.and_then(|v| {
        runtime::output(serde_json::to_vec(&v).map_err(|e| Error(e.to_string()))?);
        Ok(())
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_rig_open() -> i32 {
    send(open())
}
fn open() -> Result<serde_json::Value> {
    let meshes: Vec<(usize, AssetUid)> =
        serde_json::from_slice(&runtime::take_input()).map_err(|e| Error(e.to_string()))?;
    let store = runtime::with(|s| s.app.assets.clone());
    let mesh = |uid| {
        store
            .get_mesh(store.mesh_handle(uid))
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
    rig.order()?;
    if !rig.skins.is_empty() {
        runtime::with(|s| s.warm_skinning())
            .map_err(|e| Error(format!("GPU 蒙皮不可用，显示静态模型 · {e}")))?;
    }
    let rest = rig.sample(None, 0.)?;
    let mut scene = build_asset_preview_scene(first, None, None);
    let template =
        falx_runtime::fileloader::cooked::RenderBundle::project(&scene.entities.pop().unwrap())?;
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
    runtime::preview_scene(WORLD_MODEL_PREVIEW, &scene, &[])?;
    let radius = ((max - min).length() * 0.5).max(0.001);
    runtime::with(|s| -> Result<()> {
        let mut camera = s
            .app
            .camera_pose()
            .ok_or_else(|| Error("无预览相机".into()))?;
        let center = (min + max) * 0.5 - Vec3::Y * radius * 0.13;
        let aspect = s.width.max(1) as f32 / s.height.max(1) as f32;
        let distance = 1.31 * radius / ((camera.fov_y * 0.5).tan() * aspect.min(1.)).atan().sin();
        camera.eye = (center + Vec3::new(0.3, 0.14, 1.).normalize() * distance).to_array();
        camera.look_at = center.to_array();
        camera.near = (distance * 0.005).clamp(0.0001, 0.05);
        camera.far = (distance * 20.).max(320.);
        s.app.set_camera(camera)?;
        s.app.camera_cut();
        Ok(())
    })?;
    let root = rig.motion_root();
    let mut joints = std::collections::BTreeSet::new();
    for &i in &parts {
        if let Some(s) = rig.nodes[i].skin {
            joints.extend(rig.skins[s].joints.iter().copied());
        }
    }
    let tree: Vec<_> = rig
        .order()?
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
    PREVIEW.with(|p| {
        *p.borrow_mut() = Some(Preview {
            rig,
            parts,
            root,
            follow: Vec3::ZERO,
            clip: None,
            origin: Vec3::ZERO,
            path: vec![],
            scale: radius,
        })
    });
    Ok(result)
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
    send(PREVIEW.with(|s| {
        let mut state = s.borrow_mut();
        let preview = state.as_mut().ok_or_else(|| Error("无预览模型".into()))?;
        let req =
            serde_json::from_slice(&runtime::take_input()).map_err(|e| Error(e.to_string()))?;
        preview.update(req)
    }))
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
    fn update(&mut self, req: Request) -> Result<serde_json::Value> {
        runtime::with(|s| {
            ensure(
                s.app.active_world == Some(WORLD_MODEL_PREVIEW),
                "预览窗口已关闭",
            )?;
            let assets = &s.app.assets;
            let clip = req
                .clip
                .map(|uid| {
                    assets
                        .get_animation(assets.animation_handle(uid))
                        .map(|(_, c)| c)
                        .ok_or_else(|| Error("片段尚未加载".into()))
                })
                .transpose()?;
            let clip = clip.as_deref();
            let keys = if self.clip != req.clip {
                let keys = self.switch(clip)?;
                self.clip = req.clip;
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
            let mut camera = s.app.camera_pose().ok_or_else(|| Error("无相机".into()))?;
            if self.follow != follow {
                camera.eye = (Vec3::from(camera.eye) + follow - self.follow).to_array();
                camera.look_at = (Vec3::from(camera.look_at) + follow - self.follow).to_array();
                s.app.set_camera(camera)?;
                self.follow = follow;
            }
            let world = s.app.worlds.get_mut(&WORLD_MODEL_PREVIEW).unwrap();
            for &i in &self.parts {
                let e = world.source_id_to_entity[&(PREVIEW_SUBJECT + i as u32)];
                let visible = !req.hidden.contains(&i);
                if world
                    .ecs
                    .get::<Visibility>(e)
                    .is_none_or(|v| v.0 != visible)
                {
                    world.ecs.try_insert_component(e, Visibility(visible))?;
                }
                if !visible {
                    continue;
                }
                let mut model = Mat4::from_translation(shift);
                if let Some(skin) = self.rig.nodes[i].skin {
                    world.ecs.try_insert_component(
                        e,
                        SkinPose(pose.palette(&self.rig.skins[skin]).into()),
                    )?;
                } else {
                    model *= pose.global[i];
                }
                world.ecs.try_remove_component::<LocalTransform>(e);
                let normal_to_world = if model.determinant().abs() > 1e-15 {
                    model.inverse().transpose()
                } else {
                    Mat4::IDENTITY
                };
                world.ecs.try_insert_component(
                    e,
                    WorldTransform {
                        model,
                        normal_to_world,
                    },
                )?;
            }
            let proj = camera.projection(s.width.max(1) as f32 / s.height.max(1) as f32);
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
                json!({"joints":joints,"trs":trs,"grid":grid,"trail":trail,"keys":keys,"offset":(offset+shift).to_array()}),
            )
        })
    }
}
