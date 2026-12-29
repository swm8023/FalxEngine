//! Walk explicit Cell domains within the current scene. A Level remains an Entity
//! with a soft reference to its target, even when it shares a CellBox.

use falx_runtime::{
    fileloader::ecs_asset::{Document, FalxComponent, Record},
    foundation::{Error, Result, ensure},
    residency::AssetLoadMode,
    scene::components::{
        CellBox, CellBoxMode, DataLayersSpec, DisplayName, Hierarchy, LevelRefSpec, LoadModeSpec,
        LodSpec, Pose, Visible,
    },
};
use glam::{EulerRot, Mat3, Mat4, Vec3};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug)]
pub struct ManualBoxConfig {
    pub box_id: u32,
    pub label: String,
    pub always_loaded: bool,
    pub bounds_override: Option<([f32; 3], [f32; 3])>,
    pub load_range: Option<f32>,
    pub unload_range: Option<f32>,
}

#[derive(Clone, Debug)]
pub enum PartitionDomain {
    Persistent,
    AutoPartition { always_loaded: bool },
    ManualBox(ManualBoxConfig),
}

#[derive(Clone, Debug)]
pub struct CollectedUnit {
    pub records: Vec<Record>,
    pub domain: PartitionDomain,
    pub inherited_layers: BTreeSet<String>,
}

/// Only a promoted file root needs to express the full parent chain as one
/// Pose. Check each normalized basis axis so a short axis cannot hide shear.
fn promote_root(rec: &mut Record, parent: Mat4, world: Mat4) -> Result<()> {
    let mut hierarchy = rec.require::<Hierarchy>()?;
    if hierarchy.parent.is_none() {
        return Ok(());
    }
    hierarchy.parent = None;
    if parent == Mat4::IDENTITY {
        rec.put(hierarchy);
        return Ok(());
    }
    let linear = Mat3::from_mat4(world);
    let scale = Vec3::new(
        linear.x_axis.length() * linear.determinant().signum(),
        linear.y_axis.length(),
        linear.z_axis.length(),
    );
    let mut pose = Pose {
        translation: world.w_axis.truncate().to_array(),
        scale: scale.to_array(),
        ..Default::default()
    };
    if !pose.valid() {
        return Err(Error(format!(
            "entity {}: invalid partition root Pose",
            rec.id
        )));
    }
    let basis = Mat3::from_cols(
        linear.x_axis / scale.x,
        linear.y_axis / scale.y,
        linear.z_axis / scale.z,
    );
    // Euler extraction is defined only for a rotation. Also check that the
    // stored angles recover it, including near a pitch singularity.
    if !(basis.transpose() * basis).abs_diff_eq(Mat3::IDENTITY, 1e-5) {
        return Err(Error(format!(
            "entity {}: partition root Pose cannot represent shear",
            rec.id
        )));
    }
    let (x, y, z) = basis.to_euler(EulerRot::XYZEx);
    pose.rotation = [x, y, z];
    if !pose.valid() || !basis.abs_diff_eq(Mat3::from_euler(EulerRot::XYZEx, x, y, z), 1e-5) {
        return Err(Error(format!(
            "entity {}: partition root Pose failed to round-trip",
            rec.id
        )));
    }
    rec.put(hierarchy);
    rec.put(pose);
    Ok(())
}

pub(super) fn transform_aabb(
    offset: Mat4,
    min: [f32; 3],
    max: [f32; 3],
) -> Result<([f32; 3], [f32; 3])> {
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for bits in 0..8 {
        let corner = std::array::from_fn(|i| if bits & (1 << i) == 0 { min[i] } else { max[i] });
        let point = offset.transform_point3(Vec3::from_array(corner));
        ensure(point.is_finite(), "non-finite transformed AABB")?;
        lo = lo.min(point);
        hi = hi.max(point);
    }
    Ok((lo.to_array(), hi.to_array()))
}

fn has_payload_components(rec: &Record) -> bool {
    rec.components.keys().any(|k| {
        !matches!(
            k.as_str(),
            DisplayName::KEY
                | Hierarchy::KEY
                | Pose::KEY
                | Visible::KEY
                | CellBox::KEY
                | DataLayersSpec::KEY
                | LoadModeSpec::KEY
        )
    })
}

fn subtree_has_boundary_marker(
    id: u32,
    by_id: &HashMap<u32, Record>,
    children: &HashMap<Option<u32>, Vec<u32>>,
) -> bool {
    if let Some(kids) = children.get(&Some(id)) {
        for &k in kids {
            if let Some(rec) = by_id.get(&k)
                && rec.components.contains_key(CellBox::KEY)
            {
                return true;
            }
            if subtree_has_boundary_marker(k, by_id, children) {
                return true;
            }
        }
    }
    false
}

fn collect_intact_subtree(
    root_id: u32,
    root_world_transform: Mat4,
    world_offset: Mat4,
    by_id: &HashMap<u32, Record>,
    children: &HashMap<Option<u32>, Vec<u32>>,
) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        let mut rec = by_id
            .get(&id)
            .ok_or_else(|| Error(format!("missing entity {id} during partition collection")))?
            .clone();
        if id == root_id {
            promote_root(&mut rec, world_offset, root_world_transform)?;
        }
        // Fixed spheres are in domain space, independent of the member's Pose.
        if world_offset != Mat4::IDENTITY
            && let Some(mut lod) = rec.read::<LodSpec>()?
            && let Some((center, radius)) = lod.bounds_override
        {
            // The largest absolute row sum of AᵀA bounds squared stretch,
            // including shear. Orthogonal axes give the usual max scale.
            let a = Mat3::from_mat4(world_offset);
            let gram = a.transpose() * a;
            let stretch = (gram.x_axis.abs() + gram.y_axis.abs() + gram.z_axis.abs())
                .max_element()
                .sqrt()
                .max(1e-4);
            let center = world_offset.transform_point3(center.into()).to_array();
            lod.bounds_override = Some((center, radius * stretch));
            rec.put(lod);
        }
        if let Some(kids) = children.get(&Some(id)) {
            for &k in kids.iter().rev() {
                stack.push(k);
            }
        }
        out.push(rec);
    }
    Ok(out)
}

struct CollectContext {
    out: Vec<CollectedUnit>,
}

impl CollectContext {
    fn walk_document(
        &mut self,
        doc: &Document,
        incoming_domain: PartitionDomain,
        incoming_layers: &BTreeSet<String>,
        world_offset: Mat4,
    ) -> Result<()> {
        let mut by_id: HashMap<u32, Record> = HashMap::with_capacity(doc.entities.len());
        let mut children: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
        for rec in &doc.entities {
            let h = rec.require::<Hierarchy>()?;
            children.entry(h.parent).or_default().push(rec.id);
            by_id.insert(rec.id, rec.clone());
        }

        let roots = children.get(&None).cloned().unwrap_or_default();
        for root_id in roots {
            self.walk_node(
                root_id,
                &by_id,
                &children,
                incoming_domain.clone(),
                incoming_layers,
                world_offset,
            )?;
        }
        Ok(())
    }

    fn walk_node(
        &mut self,
        node_id: u32,
        by_id: &HashMap<u32, Record>,
        children: &HashMap<Option<u32>, Vec<u32>>,
        parent_domain: PartitionDomain,
        parent_layers: &BTreeSet<String>,
        parent_world: Mat4,
    ) -> Result<()> {
        let rec = by_id
            .get(&node_id)
            .ok_or_else(|| Error(format!("missing entity {node_id}")))?;
        let node_world = parent_world * rec.require::<Pose>()?.matrices().0;

        let mut layers = parent_layers.clone();
        if let Some(dl) = rec.read::<DataLayersSpec>()? {
            for name in dl.layers {
                if !name.trim().is_empty() {
                    layers.insert(name);
                }
            }
        }

        if let Some(level) = rec.read::<LevelRefSpec>()? {
            level.validate()?;
            layers.extend(
                level
                    .data_layers
                    .into_iter()
                    .filter(|name| !name.trim().is_empty()),
            );
        }

        // Explicit CellBox domain.
        if let Some(sb) = rec.read::<CellBox>()? {
            sb.validate()?;
            for name in &sb.data_layers {
                if !name.trim().is_empty() {
                    layers.insert(name.clone());
                }
            }
            let child_domain = match sb.mode {
                CellBoxMode::Persistent => PartitionDomain::Persistent,
                CellBoxMode::AutoPartition => PartitionDomain::AutoPartition {
                    always_loaded: sb.always_loaded,
                },
                CellBoxMode::Manual => {
                    let box_id = node_id;
                    let label = rec
                        .read::<DisplayName>()?
                        .map(|n| n.value)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("ManualBox_{box_id}"));
                    let bounds_override = sb
                        .bounds_override
                        .map(|(min, max)| transform_aabb(node_world, min, max))
                        .transpose()?;
                    PartitionDomain::ManualBox(ManualBoxConfig {
                        box_id,
                        label,
                        always_loaded: sb.always_loaded,
                        bounds_override,
                        load_range: sb.load_range,
                        unload_range: sb.unload_range,
                    })
                }
            };

            if has_payload_components(rec) {
                let mut single = rec.clone();
                single.components.remove(CellBox::KEY);
                promote_root(&mut single, parent_world, node_world)?;
                self.out.push(CollectedUnit {
                    records: vec![single],
                    domain: child_domain.clone(),
                    inherited_layers: layers.clone(),
                });
            }

            if let Some(kids) = children.get(&Some(node_id)) {
                for &kid in kids {
                    self.walk_node(
                        kid,
                        by_id,
                        children,
                        child_domain.clone(),
                        &layers,
                        node_world,
                    )?;
                }
            }
            return Ok(());
        }

        // Only explicit domains split subtrees. Keep a placement parented to its siblings.
        if subtree_has_boundary_marker(node_id, by_id, children) {
            if has_payload_components(rec) {
                let mut single = rec.clone();
                promote_root(&mut single, parent_world, node_world)?;
                let effective_domain = if single
                    .read::<LoadModeSpec>()?
                    .is_some_and(|m| m.mode == AssetLoadMode::AlwaysResident)
                {
                    PartitionDomain::Persistent
                } else {
                    parent_domain.clone()
                };
                self.out.push(CollectedUnit {
                    records: vec![single],
                    domain: effective_domain,
                    inherited_layers: layers.clone(),
                });
            }
            if let Some(kids) = children.get(&Some(node_id)) {
                for &kid in kids {
                    self.walk_node(
                        kid,
                        by_id,
                        children,
                        parent_domain.clone(),
                        &layers,
                        node_world,
                    )?;
                }
            }
            return Ok(());
        }

        let records = collect_intact_subtree(node_id, node_world, parent_world, by_id, children)?;
        let any_always_resident = records.iter().any(|r| {
            r.read::<LoadModeSpec>()
                .ok()
                .flatten()
                .is_some_and(|m| m.mode == AssetLoadMode::AlwaysResident)
        });
        let effective_domain = if any_always_resident {
            PartitionDomain::Persistent
        } else {
            parent_domain
        };

        self.out.push(CollectedUnit {
            records,
            domain: effective_domain,
            inherited_layers: layers,
        });
        Ok(())
    }
}

/// Unannotated roots use automatic bucketing unless marked AlwaysResident.
pub fn collect_partition_units(doc: &Document) -> Result<Vec<CollectedUnit>> {
    collect_normalized(&doc.for_play()?)
}

pub(super) fn collect_normalized(doc: &Document) -> Result<Vec<CollectedUnit>> {
    let mut ctx = CollectContext { out: Vec::new() };
    let empty_layers = BTreeSet::new();
    ctx.walk_document(
        doc,
        PartitionDomain::AutoPartition {
            always_loaded: false,
        },
        &empty_layers,
        Mat4::IDENTITY,
    )?;
    Ok(ctx.out)
}
