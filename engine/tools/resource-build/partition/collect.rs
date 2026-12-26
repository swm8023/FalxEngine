//! Walk explicit Cell domains within the current scene. A Level remains an Entity
//! with a soft reference to its target, even when it shares a CellBox.

use falx_runtime::{
    fileloader::ecs_asset::{Document, FalxComponent, Record},
    foundation::{Error, Result, Transform},
    residency::AssetLoadMode,
    scene::components::{
        DataLayersSpec, DisplayName, Hierarchy, LevelRefSpec, LoadModeSpec, LodSpec, Pose,
        SectionBoxMode, SectionBoxSpec, Visible,
    },
};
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

fn compose_transform(parent: Transform, local: Transform) -> Transform {
    if parent == Transform::default() {
        return local;
    }
    Transform {
        translation: parent.point(local.translation),
        rotation: [
            parent.rotation[0] + local.rotation[0],
            parent.rotation[1] + local.rotation[1],
            parent.rotation[2] + local.rotation[2],
        ],
        scale: [
            parent.scale[0] * local.scale[0],
            parent.scale[1] * local.scale[1],
            parent.scale[2] * local.scale[2],
        ],
    }
}

fn pose_to_transform(pose: &Pose) -> Transform {
    Transform {
        translation: pose.translation,
        rotation: pose.rotation,
        scale: pose.scale,
    }
}

fn transform_aabb(offset: Transform, min: [f32; 3], max: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    if offset == Transform::default() {
        return (min, max);
    }
    let mut out_min = [f32::INFINITY; 3];
    let mut out_max = [f32::NEG_INFINITY; 3];
    for ix in 0..2 {
        for iy in 0..2 {
            for iz in 0..2 {
                let corner = [
                    if ix == 0 { min[0] } else { max[0] },
                    if iy == 0 { min[1] } else { max[1] },
                    if iz == 0 { min[2] } else { max[2] },
                ];
                let p = offset.point(corner);
                for axis in 0..3 {
                    out_min[axis] = out_min[axis].min(p[axis]);
                    out_max[axis] = out_max[axis].max(p[axis]);
                }
            }
        }
    }
    (out_min, out_max)
}

fn has_payload_components(rec: &Record) -> bool {
    rec.components.keys().any(|k| {
        !matches!(
            k.as_str(),
            DisplayName::KEY
                | Hierarchy::KEY
                | Pose::KEY
                | Visible::KEY
                | SectionBoxSpec::KEY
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
                && rec.components.contains_key(SectionBoxSpec::KEY)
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
    root_world_transform: Transform,
    world_offset: Transform,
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
            let mut h = rec.require::<Hierarchy>()?;
            h.parent = None;
            rec.put(h);
            rec.put(Pose {
                translation: root_world_transform.translation,
                rotation: root_world_transform.rotation,
                scale: root_world_transform.scale,
            });
        }
        // Transform authored `falx.lod.bounds_override` by the parent/level world offset.
        if world_offset != Transform::default()
            && let Some(mut lod) = rec.read::<LodSpec>()?
            && let Some((center, radius)) = lod.bounds_override
        {
            let max_scale = world_offset.scale[0]
                .abs()
                .max(world_offset.scale[1].abs())
                .max(world_offset.scale[2].abs())
                .max(1e-4);
            lod.bounds_override = Some((world_offset.point(center), radius * max_scale));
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
    next_manual_box_id: u32,
    out: Vec<CollectedUnit>,
}

impl CollectContext {
    fn walk_document(
        &mut self,
        doc: &Document,
        incoming_domain: PartitionDomain,
        incoming_layers: &BTreeSet<String>,
        world_offset: Transform,
    ) -> Result<()> {
        let play_doc = doc.for_play()?;

        let mut by_id: HashMap<u32, Record> = HashMap::with_capacity(play_doc.entities.len());
        let mut children: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
        for rec in play_doc.entities {
            let h = rec.require::<Hierarchy>()?;
            children.entry(h.parent).or_default().push(rec.id);
            by_id.insert(rec.id, rec);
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
        parent_world: Transform,
    ) -> Result<()> {
        let rec = by_id
            .get(&node_id)
            .ok_or_else(|| Error(format!("missing entity {node_id}")))?;
        let local = rec
            .read::<Pose>()?
            .map(|p| pose_to_transform(&p))
            .unwrap_or_default();
        let node_world = compose_transform(parent_world, local);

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
        if let Some(sb) = rec.read::<SectionBoxSpec>()? {
            sb.validate()?;
            for name in &sb.data_layers {
                if !name.trim().is_empty() {
                    layers.insert(name.clone());
                }
            }
            let child_domain = match sb.mode {
                SectionBoxMode::Persistent => PartitionDomain::Persistent,
                SectionBoxMode::AutoPartition => PartitionDomain::AutoPartition {
                    always_loaded: sb.always_loaded,
                },
                SectionBoxMode::Manual => {
                    let box_id = self.next_manual_box_id;
                    self.next_manual_box_id = self.next_manual_box_id.saturating_add(1);
                    let label = rec
                        .read::<DisplayName>()?
                        .map(|n| n.value)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("ManualBox_{box_id}"));
                    let bounds_override = sb
                        .bounds_override
                        .map(|(min, max)| transform_aabb(node_world, min, max));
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
                single.components.remove(SectionBoxSpec::KEY);
                let mut h = single.require::<Hierarchy>()?;
                h.parent = None;
                single.put(h);
                single.put(Pose {
                    translation: node_world.translation,
                    rotation: node_world.rotation,
                    scale: node_world.scale,
                });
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
                let mut h = single.require::<Hierarchy>()?;
                h.parent = None;
                single.put(h);
                single.put(Pose {
                    translation: node_world.translation,
                    rotation: node_world.rotation,
                    scale: node_world.scale,
                });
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
    let mut ctx = CollectContext {
        next_manual_box_id: 1,
        out: Vec::new(),
    };
    let empty_layers = BTreeSet::new();
    ctx.walk_document(
        doc,
        PartitionDomain::AutoPartition {
            always_loaded: false,
        },
        &empty_layers,
        Transform::default(),
    )?;
    Ok(ctx.out)
}
