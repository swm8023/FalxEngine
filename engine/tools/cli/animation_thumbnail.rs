//! Software pose thumbnail rasterizer for `AnimationClip` and `AnimationGraph` assets.
//! Performs pure-CPU sparse morph blending and linear blend skinning before handing
//! the static posed mesh to `crate::mesh_thumbnail::render`.
use crate::mesh_thumbnail::{self, Surface};
use falx_runtime::{
    animation::{AnimationClock, Player, Program, Skeleton},
    fileloader::{
        cooked::{AnimationClipAsset, MeshAsset, MeshVertex, MorphTargets, SubMesh, TrackProperty},
        uid::AssetUid,
    },
    foundation::math::{Mat3, Mat4, Vec3},
    rig::Rig,
};
use std::sync::Arc;

#[inline]
fn safe_unit(v: Vec3, fallback: Vec3) -> Vec3 {
    if v.is_finite() && v.length_squared() > 1e-16 {
        v.normalize()
    } else {
        fallback
    }
}

fn apply_matrix_to_vertex(v: &mut MeshVertex, m: Mat4) {
    if !m.is_finite() {
        return;
    }
    let pos = (m * Vec3::from_array(v.position).extend(1.0)).truncate();
    if !pos.is_finite() {
        return;
    }
    let a = m.x_axis.truncate();
    let b = m.y_axis.truncate();
    let c = m.z_axis.truncate();
    let cof = Mat3::from_cols(b.cross(c), c.cross(a), a.cross(b));
    let orientation = if a.dot(cof.x_axis) < 0.0 { -1.0 } else { 1.0 };
    let base_nrm = Vec3::from_array(v.normal);
    let normal = safe_unit((cof * base_nrm) * orientation, base_nrm);
    let base_tan = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
    let t = Mat3::from_cols(a, b, c) * base_tan;
    let tangent = safe_unit(t - normal * t.dot(normal), base_tan);
    v.position = pos.to_array();
    v.normal = normal.to_array();
    v.tangent = [tangent.x, tangent.y, tangent.z, v.tangent[3] * orientation];
}

fn compute_aabb(points: impl Iterator<Item = Vec3>) -> ([f32; 3], [f32; 3]) {
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    let mut any = false;
    for p in points {
        if p.is_finite() {
            lo = lo.min(p);
            hi = hi.max(p);
            any = true;
        }
    }
    if any {
        (lo.to_array(), hi.to_array())
    } else {
        ([0.0; 3], [0.0; 3])
    }
}

/// Pure-CPU morph + skinning pre-pass producing a static `MeshAsset` ready for
/// `crate::mesh_thumbnail::render`.
pub fn skin_mesh_for_thumbnail(
    mesh: &MeshAsset,
    palette: &[Mat4],
    morph_weights: Option<&[f32]>,
) -> MeshAsset {
    let mut vertices = mesh.vertices.clone();
    let vcount = vertices.len();

    // 1. Optional sparse morph target pre-pass matching `skinning.wesl`.
    if let (Some(morphs), Some(weights)) = (&mesh.morph_targets, morph_weights)
        && !morphs.is_empty()
        && vcount > 0
    {
        let mut dp = vec![Vec3::ZERO; vcount];
        let mut dn = vec![Vec3::ZERO; vcount];
        let mut dt = vec![Vec3::ZERO; vcount];
        let mut touched = vec![false; vcount];
        for (target_idx, &w) in weights.iter().enumerate().take(morphs.target_count()) {
            if !w.is_finite() || w.abs() <= 1e-6 {
                continue;
            }
            for delta in morphs.target_deltas(target_idx) {
                let vi = delta.vertex_index as usize;
                if vi >= vcount {
                    continue;
                }
                dp[vi] += Vec3::from_array(delta.dp) * w;
                dn[vi] += Vec3::from_array(delta.dn) * w;
                dt[vi] += Vec3::from_array(delta.dt) * w;
                touched[vi] = true;
            }
        }
        for (vi, v) in vertices.iter_mut().enumerate() {
            if !touched[vi] {
                continue;
            }
            let base_pos = Vec3::from_array(v.position) + dp[vi];
            let orig_nrm = Vec3::from_array(v.normal);
            let base_nrm = safe_unit(orig_nrm + dn[vi], orig_nrm);
            let orig_tan = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
            let morphed_tan = orig_tan + dt[vi];
            let base_tan = safe_unit(morphed_tan - base_nrm * morphed_tan.dot(base_nrm), orig_tan);
            if base_pos.is_finite() {
                v.position = base_pos.to_array();
                v.normal = base_nrm.to_array();
                v.tangent = [base_tan.x, base_tan.y, base_tan.z, v.tangent[3]];
            }
        }
    }

    // 2. Linear blend skinning (or single-matrix rigid transform when unskinned).
    if let Some(binding) = &mesh.binding
        && !binding.weights.is_empty()
        && !palette.is_empty()
        && vcount > 0
        && binding.weights.len().is_multiple_of(vcount)
    {
        let stride = binding.weights.len() / vcount;
        for (i, v) in vertices.iter_mut().enumerate() {
            let mut skin_mat = Mat4::ZERO;
            let mut any_weight = false;
            for inf in &binding.weights[i * stride..(i + 1) * stride] {
                for (&joint, &w) in inf.joints.iter().zip(&inf.weights) {
                    if w != 0.0
                        && w.is_finite()
                        && let Some(&jm) = palette.get(joint as usize)
                    {
                        skin_mat += jm * w;
                        any_weight = true;
                    }
                }
            }
            if any_weight {
                apply_matrix_to_vertex(v, skin_mat);
            }
        }
    } else if palette.len() == 1 {
        let rigid = palette[0];
        for v in &mut vertices {
            apply_matrix_to_vertex(v, rigid);
        }
    }

    // 3. Recompute tight mesh and per-submesh AABBs.
    let (aabb_min, aabb_max) = compute_aabb(vertices.iter().map(|v| Vec3::from_array(v.position)));
    let submeshes = mesh
        .submeshes
        .iter()
        .map(|sub| {
            let start = sub.first_index as usize;
            let end = start
                .saturating_add(sub.index_count as usize)
                .min(mesh.indices.len());
            let (s_min, s_max) = if start < end {
                compute_aabb(mesh.indices[start..end].iter().filter_map(|&idx| {
                    let vi = idx as i64 + sub.base_vertex as i64;
                    usize::try_from(vi)
                        .ok()
                        .and_then(|u| vertices.get(u))
                        .map(|v| Vec3::from_array(v.position))
                }))
            } else {
                (aabb_min, aabb_max)
            };
            SubMesh {
                slot_id: sub.slot_id.clone(),
                name: sub.name.clone(),
                first_index: sub.first_index,
                index_count: sub.index_count,
                base_vertex: sub.base_vertex,
                default_material: sub.default_material,
                aabb_min: s_min,
                aabb_max: s_max,
            }
        })
        .collect();

    MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices: mesh.indices.clone(),
        submeshes,
        aabb_min,
        aabb_max,
    }
}

fn rigid_node_index(rig: &Rig) -> Option<usize> {
    rig.nodes
        .iter()
        .enumerate()
        .find(|(i, n)| n.mesh.is_some() && rig.active(*i))
        .map(|(i, _)| i)
        .or_else(|| rig.roots.first().copied())
        .or_else(|| (!rig.nodes.is_empty()).then_some(0))
}

fn palette_from_globals(rig: &Rig, has_weights: bool, globals: &[Mat4]) -> Vec<Mat4> {
    if has_weights && let Some(skin) = rig.skins.first() {
        return skin
            .joints
            .iter()
            .zip(&skin.inverse)
            .map(|(&j, inv)| {
                let g = globals.get(j).copied().unwrap_or(Mat4::IDENTITY);
                g * Mat4::from_cols_array(inv)
            })
            .collect();
    }
    rigid_node_index(rig)
        .and_then(|idx| globals.get(idx).copied())
        .map(|m| vec![m])
        .unwrap_or_default()
}

fn sample_clip_globals(rig: &Rig, clip: &AnimationClipAsset, time: f32) -> Option<Vec<Mat4>> {
    if let Ok(pose) = rig.sample(Some(clip), time) {
        return Some(pose.global);
    }
    if let Ok(skeleton) = Skeleton::new(rig)
        && let Ok(targets) = skeleton.bind(clip)
    {
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        if skeleton.sample(clip, &targets, time, &mut local).is_ok()
            && skeleton.fk(&local, &mut global).is_ok()
        {
            return Some(global);
        }
    }
    rig.sample(None, 0.0).ok().map(|pose| pose.global)
}

fn default_morph_weights(targets: &MorphTargets) -> Option<Vec<f32>> {
    if targets.is_empty() {
        return None;
    }
    let weights: Vec<f32> = (0..targets.target_count())
        .map(|i| {
            targets
                .default_weights
                .get(i)
                .copied()
                .filter(|w| w.is_finite())
                .unwrap_or(0.0)
        })
        .collect();
    weights.iter().any(|w| w.abs() > 1e-6).then_some(weights)
}

fn sample_clip_morph_weights(
    targets: &MorphTargets,
    clip: &AnimationClipAsset,
    time: f32,
) -> Option<Vec<f32>> {
    if targets.is_empty() {
        return None;
    }
    let mut weights: Vec<f32> = (0..targets.target_count())
        .map(|i| {
            targets
                .default_weights
                .get(i)
                .copied()
                .filter(|w| w.is_finite())
                .unwrap_or(0.0)
        })
        .collect();
    for track_idx in 0..clip.track_count() {
        let Some((target_name, _, TrackProperty::MorphWeight, _)) = clip.track_meta(track_idx)
        else {
            continue;
        };
        let value = clip.sample_track(track_idx, time)[0];
        if !value.is_finite() {
            continue;
        }
        for (weight, name) in weights.iter_mut().zip(&targets.names) {
            if name == target_name {
                *weight = value;
            }
        }
    }
    weights.iter().any(|w| w.abs() > 1e-6).then_some(weights)
}

fn render_rest_fallback(
    mesh: &MeshAsset,
    size: u32,
    resolve_material: impl FnMut(AssetUid) -> Option<Surface>,
) -> Vec<u8> {
    let palette = if let Some(binding) = &mesh.binding {
        binding
            .rig
            .sample(None, 0.0)
            .ok()
            .map(|pose| palette_from_globals(&binding.rig, !binding.weights.is_empty(), &pose.global))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let morphs = mesh.morph_targets.as_ref().and_then(default_morph_weights);
    let posed = skin_mesh_for_thumbnail(mesh, &palette, morphs.as_deref());
    mesh_thumbnail::render(&posed, size, resolve_material)
}

/// Renders an RGBA8 thumbnail of `mesh` posed at `clip.duration * 0.25`.
pub fn render_clip_thumbnail(
    mesh: &MeshAsset,
    clip: &AnimationClipAsset,
    size: u32,
    resolve_material: impl FnMut(AssetUid) -> Option<Surface>,
) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let sample_time = if clip.duration.is_finite() && clip.duration > 0.0 {
        clip.duration * 0.25
    } else {
        0.0
    };
    let palette = if let Some(binding) = &mesh.binding {
        sample_clip_globals(&binding.rig, clip, sample_time)
            .map(|globals| {
                palette_from_globals(&binding.rig, !binding.weights.is_empty(), &globals)
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let morphs = mesh
        .morph_targets
        .as_ref()
        .and_then(|targets| sample_clip_morph_weights(targets, clip, sample_time));
    let posed = skin_mesh_for_thumbnail(mesh, &palette, morphs.as_deref());
    mesh_thumbnail::render(&posed, size, resolve_material)
}

/// Renders an RGBA8 thumbnail of `mesh` evaluated by `program` after `0.15s`.
pub fn render_graph_thumbnail(
    mesh: &MeshAsset,
    program: &Arc<Program>,
    clips: Vec<Arc<AnimationClipAsset>>,
    size: u32,
    resolve_material: impl FnMut(AssetUid) -> Option<Surface>,
) -> Vec<u8> {
    if size == 0 {
        return Vec::new();
    }
    let Some(binding) = &mesh.binding else {
        return render_rest_fallback(mesh, size, resolve_material);
    };
    let rig = &binding.rig;
    let evaluated = Player::new(Arc::clone(program), rig, clips).and_then(|mut player| {
        const SAMPLE_DT: f32 = 0.15;
        if player.requires_history() {
            let _ = player.advance(0.0)?;
            player.solve()?;
            let step = AnimationClock::STEP;
            let mut rem = SAMPLE_DT;
            while rem > step {
                let _ = player.advance(step)?;
                player.solve()?;
                rem -= step;
            }
            if rem > 0.0 {
                let _ = player.advance(rem)?;
                player.solve()?;
            }
        } else {
            let _ = player.advance(SAMPLE_DT)?;
            player.solve()?;
        }
        Ok(player)
    });

    let Ok(player) = evaluated else {
        return render_rest_fallback(mesh, size, resolve_material);
    };

    let has_weights = !binding.weights.is_empty();
    let palette = if has_weights && !rig.skins.is_empty() {
        player.palette(0).unwrap_or_default()
    } else {
        palette_from_globals(rig, false, player.globals())
    };
    let morph_weights = mesh
        .morph_targets
        .as_ref()
        .and_then(|targets| player.resolve_morphs(targets));
    let posed = skin_mesh_for_thumbnail(
        mesh,
        &palette,
        morph_weights.as_ref().map(|w| w.as_slice()),
    );
    mesh_thumbnail::render(&posed, size, resolve_material)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::import_gltf::builtin_cube_mesh;
    use falx_runtime::{
        animation::GraphSource,
        fileloader::cooked::{MorphDelta, TransformTrack},
        foundation::math::Quat,
        rig::{Binding, Interpolation, Node, Skin, Weights},
    };
    use serde_json::json;

    fn append_box(
        vertices: &mut Vec<MeshVertex>,
        indices: &mut Vec<u32>,
        weights: &mut Vec<Weights>,
        min: Vec3,
        max: Vec3,
        joint: u32,
    ) {
        let cube = builtin_cube_mesh();
        let center = (min + max) * 0.5;
        let extent = max - min;
        let base = vertices.len() as u32;
        for mut v in cube.vertices {
            let p = Vec3::from_array(v.position) * extent + center;
            v.position = p.to_array();
            vertices.push(v);
            weights.push(Weights {
                joints: [joint, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            });
        }
        indices.extend(cube.indices.into_iter().map(|i| base + i));
    }

    fn skinned_morphed_character_mesh() -> MeshAsset {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let mut weights = Vec::new();

        // Joint 0: vertical torso box.
        append_box(
            &mut vertices,
            &mut indices,
            &mut weights,
            Vec3::new(-0.25, 0.0, -0.25),
            Vec3::new(0.25, 1.0, 0.25),
            0,
        );
        // Joint 1: extended arm box attached at shoulder (0.25, 0.85, 0.0).
        append_box(
            &mut vertices,
            &mut indices,
            &mut weights,
            Vec3::new(0.25, 0.72, -0.14),
            Vec3::new(1.25, 0.98, 0.14),
            1,
        );

        // Morph target "Crest" stretches the top of the torso strongly along +Y and -X.
        let mut crest_deltas = Vec::new();
        for (vi, v) in vertices.iter().enumerate() {
            if weights[vi].joints[0] == 0 && v.position[1] > 0.9 {
                crest_deltas.push(MorphDelta {
                    vertex_index: vi as u32,
                    dp: [-0.6, 0.9, 0.0],
                    dn: [0.0, 0.2, 0.0],
                    dt: [0.0; 3],
                });
            }
        }
        let morph_targets =
            MorphTargets::build_sparse(vec!["Crest".into()], vec![0.0], vec![crest_deltas], 1e-6)
                .unwrap();

        let shoulder = Vec3::new(0.25, 0.85, 0.0);
        let rig = Rig {
            nodes: vec![
                Node {
                    name: "torso".into(),
                    parent: None,
                    mesh: Some(0),
                    skin: Some(0),
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
                Node {
                    name: "arm".into(),
                    parent: Some(0),
                    mesh: None,
                    skin: None,
                    translation: shoulder.to_array(),
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                },
            ],
            roots: vec![0],
            skins: vec![Skin {
                joints: vec![0, 1],
                skeleton: Some(0),
                inverse: vec![
                    Mat4::IDENTITY.to_cols_array(),
                    Mat4::from_translation(-shoulder).to_cols_array(),
                ],
            }],
            diagnostic: None,
        };

        let (aabb_min, aabb_max) =
            compute_aabb(vertices.iter().map(|v| Vec3::from_array(v.position)));
        let index_count = indices.len() as u32;
        MeshAsset {
            hybrid: None,
            binding: Some(Box::new(Binding { rig, weights })),
            morph_targets: Some(morph_targets),
            vertices,
            indices,
            submeshes: vec![SubMesh {
                slot_id: "body".into(),
                name: "character".into(),
                first_index: 0,
                index_count,
                base_vertex: 0,
                default_material: None,
                aabb_min,
                aabb_max,
            }],
            aabb_min,
            aabb_max,
        }
    }

    fn wave_clip(with_morph: bool) -> AnimationClipAsset {
        let mut tracks = vec![TransformTrack {
            target_node: "arm".into(),
            node_index: Some(1),
            interpolation: Interpolation::Linear,
            property: TrackProperty::RotationQuat,
            times: vec![0.0, 1.0],
            values: vec![
                Quat::from_rotation_z(0.6).to_array(),
                Quat::from_rotation_z(1.4).to_array(),
            ],
        }];
        if with_morph {
            tracks.push(TransformTrack {
                target_node: "Crest".into(),
                node_index: None,
                interpolation: Interpolation::Linear,
                property: TrackProperty::MorphWeight,
                times: vec![0.0, 1.0],
                values: vec![[1.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]],
            });
        }
        AnimationClipAsset {
            name: "wave".into(),
            duration: 1.0,
            looping: true,
            tracks,
            compressed: None,
        }
    }

    fn assert_non_empty_rgba8(img: &[u8], size: u32) {
        assert_eq!(img.len(), (size * size * 4) as usize);
        let bg = &img[..4];
        assert!(
            img.chunks_exact(4).any(|px| px != bg),
            "thumbnail should contain rendered foreground pixels distinct from background"
        );
    }

    #[test]
    fn skin_mesh_for_thumbnail_applies_morphs_skinning_and_recomputes_bounds() {
        let mesh = skinned_morphed_character_mesh();
        let shoulder = Vec3::new(0.25, 0.85, 0.0);
        let arm_rot = Mat4::from_translation(shoulder)
            * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2)
            * Mat4::from_translation(-shoulder);
        let posed = skin_mesh_for_thumbnail(&mesh, &[Mat4::IDENTITY, arm_rot], Some(&[1.0]));

        assert!(posed.validate().is_ok());
        assert!(posed.binding.is_none());
        assert!(posed.morph_targets.is_none());
        // Morphed crest rises to y = 1.9 and rotated arm rises to y ~ 1.85.
        assert!(posed.aabb_max[1] > mesh.aabb_max[1] + 0.7);
        assert!(posed.aabb_min[0] < mesh.aabb_min[0] - 0.5);
        assert_eq!(posed.submeshes[0].aabb_min, posed.aabb_min);
        assert_eq!(posed.submeshes[0].aabb_max, posed.aabb_max);
    }

    #[test]
    fn render_clip_thumbnail_produces_distinct_skinned_and_morphed_images() {
        let mesh = skinned_morphed_character_mesh();
        let size = 64;
        let rest_img = mesh_thumbnail::render(&mesh, size, |_| None);
        let skinned_img = render_clip_thumbnail(&mesh, &wave_clip(false), size, |_| None);
        let morphed_img = render_clip_thumbnail(&mesh, &wave_clip(true), size, |_| None);

        assert_non_empty_rgba8(&rest_img, size);
        assert_non_empty_rgba8(&skinned_img, size);
        assert_non_empty_rgba8(&morphed_img, size);
        assert_ne!(skinned_img, rest_img);
        assert_ne!(morphed_img, rest_img);
        assert_ne!(morphed_img, skinned_img);
    }

    #[test]
    fn render_graph_thumbnail_evaluates_player_and_morphs_distinct_from_rest() {
        let mesh = skinned_morphed_character_mesh();
        let clip_uid = AssetUid::deterministic("thumb-test", "wave");
        let graph_source = |drive_morph: bool| -> GraphSource {
            let curve_bindings = if drive_morph {
                json!([{"curve": "crest_curve", "target": {"kind": "morph", "name": "Crest"}}])
            } else {
                json!([])
            };
            serde_json::from_value(json!({
                "uid": AssetUid::deterministic("thumb-test", "graph"),
                "clips": [{
                    "name": "wave",
                    "asset": clip_uid,
                    "end": 1.0,
                    "curves": [{"name": "crest_curve", "keys": [[0.0, 1.0], [1.0, 1.0]]}]
                }],
                "states": [{"name": "wave", "pose": {"kind": "clip", "clip": "wave"}}],
                "initial": "wave",
                "curve_bindings": curve_bindings
            }))
            .unwrap()
        };

        let size = 64;
        let rest_img = mesh_thumbnail::render(&mesh, size, |_| None);
        let clip = Arc::new(wave_clip(false));

        let prog_skin = Arc::new(Program::compile(graph_source(false)).unwrap());
        let graph_skin = render_graph_thumbnail(&mesh, &prog_skin, vec![Arc::clone(&clip)], size, |_| None);

        let prog_morph = Arc::new(Program::compile(graph_source(true)).unwrap());
        let graph_morph = render_graph_thumbnail(&mesh, &prog_morph, vec![clip], size, |_| None);

        assert_non_empty_rgba8(&graph_skin, size);
        assert_non_empty_rgba8(&graph_morph, size);
        assert_ne!(graph_skin, rest_img);
        assert_ne!(graph_morph, rest_img);
        assert_ne!(graph_morph, graph_skin);

        // Mismatched clip count falls back gracefully to rest pose without panicking.
        let fallback = render_graph_thumbnail(&mesh, &prog_skin, Vec::new(), size, |_| None);
        assert_non_empty_rgba8(&fallback, size);
        assert_eq!(fallback, rest_img);
    }

    #[test]
    fn render_clip_thumbnail_handles_unskinned_rigid_mesh_rotation() {
        let mut cube = builtin_cube_mesh();
        for v in &mut cube.vertices {
            v.position[0] *= 2.0;
            v.position[1] *= 0.4;
        }
        let (aabb_min, aabb_max) =
            compute_aabb(cube.vertices.iter().map(|v| Vec3::from_array(v.position)));
        cube.aabb_min = aabb_min;
        cube.aabb_max = aabb_max;
        cube.submeshes[0].aabb_min = aabb_min;
        cube.submeshes[0].aabb_max = aabb_max;
        cube.binding = Some(Box::new(Binding {
            rig: Rig {
                nodes: vec![Node {
                    name: "bar".into(),
                    parent: None,
                    mesh: Some(0),
                    skin: None,
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                }],
                roots: vec![0],
                skins: Vec::new(),
                diagnostic: None,
            },
            weights: Vec::new(),
        }));
        let clip = AnimationClipAsset {
            name: "tilt".into(),
            duration: 1.0,
            looping: true,
            tracks: vec![TransformTrack {
                target_node: "bar".into(),
                node_index: Some(0),
                interpolation: Interpolation::Linear,
                property: TrackProperty::RotationQuat,
                times: vec![0.0, 1.0],
                values: vec![
                    Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array(),
                    Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array(),
                ],
            }],
            compressed: None,
        };
        let size = 64;
        let rest_img = mesh_thumbnail::render(&cube, size, |_| None);
        let tilted_img = render_clip_thumbnail(&cube, &clip, size, |_| None);
        assert_non_empty_rgba8(&tilted_img, size);
        assert_ne!(tilted_img, rest_img);
    }
}
