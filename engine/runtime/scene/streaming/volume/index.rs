//! A read-only, ordered sampling index. Only the local list participates in the BVH.
use super::super::{
    demand,
    spatial::{Bounds, SpatialIndex},
};
use super::{VolumeSamplePoint, VolumeSortKey};
use crate::{
    ecs::Entity,
    fileloader::world_format::SpatialAxes,
    foundation::{Error, Result, math::Mat4},
    scene::{Volume, VolumeProfileBinding, VolumeShape, World, WorldTransform, WorldVolumeShape},
    volume::WeightedSource,
};
use glam::Vec3;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct VolumeCandidate {
    pub entity: Entity,
    pub key: VolumeSortKey,
    pub distance: f32,
    pub weight: f32,
}

#[derive(PartialEq)]
struct Source {
    pub entity: Entity,
    pub key: VolumeSortKey,
    label: String,
    volume: Volume,
    shape: WorldVolumeShape,
    binding: VolumeProfileBinding,
}

impl Source {
    fn read(world: &World, entity: Entity, poses: &HashMap<Entity, Mat4>) -> Result<Self> {
        let key = world
            .entity_handle(entity)
            .and_then(|h| world.volume_sort_key(h))
            .ok_or_else(|| Error("missing stable Volume key or shape".into()))?;
        let volume = *world.ecs.get::<Volume>(entity).unwrap();
        let model = if key.local {
            poses
                .get(&entity)
                .copied()
                .or_else(|| world.ecs.get::<WorldTransform>(entity).map(|t| t.model))
                .ok_or_else(|| Error("missing local Volume pose".into()))?
        } else {
            Mat4::IDENTITY
        };
        let shape = world.ecs.get::<VolumeShape>(entity).unwrap().world(model)?;
        shape.bounds(volume.blend_distance)?;
        Ok(Self {
            entity,
            volume,
            shape,
            label: format!("{:?}", key.source),
            key,
            binding: world
                .ecs
                .get::<VolumeProfileBinding>(entity)
                .cloned()
                .unwrap_or_default(),
        })
    }
}

#[derive(Default)]
pub(crate) struct Index {
    globals: Vec<Source>,
    locals: Vec<Source>,
    tree: SpatialIndex<usize>,
    owners: HashMap<Entity, (bool, usize)>,
}

impl Index {
    /// Scene order is independent of storage order, including after a remount.
    pub fn refresh(
        &mut self,
        world: &mut World,
        poses: &HashMap<Entity, Mat4>,
        errors: &mut Vec<String>,
    ) -> (u32, u32) {
        let mut entries = Vec::new();
        for (e, v) in world.ecs.query::<(Entity, &Volume)>().iter(&world.ecs) {
            if !v.weight.is_finite() {
                errors.push(format!("Volume {e:?}: non-finite weight"));
            } else if v.enabled && v.weight > 0. && demand::active(&world.ecs, e) {
                match Source::read(world, e, poses) {
                    Ok(source) => entries.push(source),
                    Err(error) => errors.push(format!("Volume {e:?}: {error}")),
                }
            }
        }
        entries.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let mut duplicates = std::collections::HashSet::new();
        for pair in entries.windows(2) {
            if pair[0].key == pair[1].key && duplicates.insert(pair[0].key.clone()) {
                errors.push(format!("duplicate Volume key {:?}", pair[0].key));
            }
        }
        if !duplicates.is_empty() {
            entries.retain(|s| !duplicates.contains(&s.key));
        }
        let globals = entries.partition_point(|s| !s.key.local);
        if self.globals == entries[..globals] && self.locals == entries[globals..] {
            return (0, 0);
        }
        let affected = |old: &[Source], new: &[Source]| {
            old.iter()
                .filter(|s| {
                    !new.binary_search_by(|x| x.key.cmp(&s.key))
                        .is_ok_and(|i| new[i] == **s)
                })
                .fold(0, |mask, s| mask | s.volume.layer_mask)
        };
        let changed = |old: &[Source], new: &[Source]| affected(old, new) | affected(new, old);
        let masks = (
            changed(&self.globals, &entries[..globals]),
            changed(&self.locals, &entries[globals..]),
        );
        self.locals = entries.split_off(globals);
        self.globals = entries;
        self.owners.clear();
        for (i, s) in self.globals.iter().enumerate() {
            self.owners.insert(s.entity, (false, i));
        }
        let mut bounds = Vec::new();
        for (i, s) in self.locals.iter().enumerate() {
            self.owners.insert(s.entity, (true, i));
            let (min, max) = s.shape.bounds(s.volume.blend_distance).unwrap().unwrap();
            bounds.push(Bounds {
                id: i,
                min: Vec3::from_array(min),
                max: Vec3::from_array(max),
                range: 0.,
            });
        }
        self.tree.rebuild(&mut bounds, SpatialAxes::Xyz);
        masks
    }

    pub fn includes(
        &self,
        e: Entity,
        point: VolumeSamplePoint,
        stats: &mut crate::volume::VolumeStats,
    ) -> bool {
        let Some(&(local, i)) = self.owners.get(&e) else {
            return false;
        };
        let s = if local {
            &self.locals[i]
        } else {
            &self.globals[i]
        };
        if s.volume.layer_mask & point.layer_mask == 0 || (local && point.position.is_none()) {
            return false;
        }
        stats.candidates += 1;
        stats.distance_tests += usize::from(local);
        s.volume
            .effective_weight(&s.shape, point.position, point.layer_mask)
            > 0.
    }

    pub fn candidates(&self, point: VolumeSamplePoint, local: bool) -> Candidates<'_> {
        let mut indices = Vec::new();
        if local {
            if let Some(position) = point.position {
                self.tree
                    .query(position, 1., SpatialAxes::Xyz, &mut indices);
                indices.sort_unstable();
            }
        } else {
            indices.extend(0..self.globals.len());
        }
        let list = if local { &self.locals } else { &self.globals };
        let mut result = Candidates::default();
        for i in indices {
            let s = &list[i];
            if s.volume.layer_mask & point.layer_mask == 0 {
                continue;
            }
            let distance = if local {
                s.shape.distance(point.position.unwrap())
            } else {
                0.
            };
            let weight = s.volume.weight_at_distance(distance);
            result.sources.push((s, distance, weight));
            result.variants.push(
                s.binding
                    .weather
                    .iter()
                    .map(|(k, v)| (k.as_str(), *v))
                    .collect(),
            );
        }
        result
    }
}

#[derive(Default)]
pub(crate) struct Candidates<'a> {
    sources: Vec<(&'a Source, f32, f32)>,
    variants: Vec<Vec<(&'a str, crate::fileloader::uid::AssetUid)>>,
}

impl Candidates<'_> {
    pub fn describe(&self) -> impl Iterator<Item = VolumeCandidate> + '_ {
        self.sources.iter().map(|(s, d, w)| VolumeCandidate {
            entity: s.entity,
            key: s.key.clone(),
            distance: *d,
            weight: *w,
        })
    }

    pub fn weighted(&self) -> Vec<WeightedSource<'_>> {
        self.sources
            .iter()
            .zip(&self.variants)
            .map(|((s, _, weight), variants)| WeightedSource {
                key: &s.label,
                weight: *weight,
                default: s.binding.default_profile,
                variants,
            })
            .collect()
    }
}
