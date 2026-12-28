//! Unified `falx.lod` multi-level HLOD group topology builder & validator (`GroupDesc`).
//!
//! Supports arbitrary 1->N multi-level HLOD chains (`fine -> HLOD0 -> HLOD1 -> ...`),
//! rejecting duplicate representatives, orphan parent groups, zero-member groups, and cycles.

use crate::{
    fileloader::{
        ecs_asset::Record,
        uid::AssetUid,
        world_format::{GroupDesc, LodMetric, SectionAsset, SectionBoxDesc, SectionId},
    },
    foundation::{Result, ensure},
    scene::components::{DataLayersSpec, LodSpec, Pose},
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

struct RepresentativeInfo {
    parent_group_id: Option<u32>,
    section_id: SectionId,
    metric: LodMetric,
    hysteresis_ratio: f32,
    split_threshold: Option<f32>,
    bounds_override: Option<([f32; 3], f32)>,
    pose_pos: [f32; 3],
    data_layers: Vec<u16>,
}

#[derive(Default)]
struct MemberStats {
    count: u16,
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    has_bounds: bool,
    max_lod_range: f32,
    data_layers: BTreeSet<u16>,
}

impl MemberStats {
    fn include_point(&mut self, pos: [f32; 3], radius: f32) {
        if !self.has_bounds {
            self.aabb_min = [pos[0] - radius, pos[1] - radius, pos[2] - radius];
            self.aabb_max = [pos[0] + radius, pos[1] + radius, pos[2] + radius];
            self.has_bounds = true;
        } else {
            for (i, &coord) in pos.iter().enumerate() {
                self.aabb_min[i] = self.aabb_min[i].min(coord - radius);
                self.aabb_max[i] = self.aabb_max[i].max(coord + radius);
            }
        }
    }

    fn enclosing_sphere(&self) -> Option<([f32; 3], f32)> {
        if !self.has_bounds {
            return None;
        }
        let center = [
            0.5 * (self.aabb_min[0] + self.aabb_max[0]),
            0.5 * (self.aabb_min[1] + self.aabb_max[1]),
            0.5 * (self.aabb_min[2] + self.aabb_max[2]),
        ];
        let half = [
            0.5 * (self.aabb_max[0] - self.aabb_min[0]),
            0.5 * (self.aabb_max[1] - self.aabb_min[1]),
            0.5 * (self.aabb_max[2] - self.aabb_min[2]),
        ];
        let radius = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2])
            .sqrt()
            .max(1.0);
        Some((center, radius))
    }
}

/// Build the same replacement hierarchy for an entire source file or a set of Cells.
pub fn build_and_validate_groups(
    persistent_entities: &[Record],
    section_descs: &[SectionBoxDesc],
    sections: &BTreeMap<AssetUid, SectionAsset>,
    layer_name_to_id: &BTreeMap<String, u16>,
) -> Result<Vec<GroupDesc>> {
    let mut reps: BTreeMap<u32, RepresentativeInfo> = BTreeMap::new();
    let mut members: BTreeMap<u32, MemberStats> = BTreeMap::new();
    let mut referenced_groups: BTreeSet<u32> = BTreeSet::new();

    let mut scan_section =
        |section_id: SectionId, records: &[Record], sec_layers: &[u16]| -> Result<()> {
            for rec in records {
                let Some(lod) = rec.read::<LodSpec>()? else {
                    continue;
                };
                lod.validate()?;
                let pose_pos = rec.read::<Pose>()?.map_or([0.0; 3], |p| p.translation);

                let mut entity_layers: BTreeSet<u16> = sec_layers.iter().copied().collect();
                if let Some(dl) = rec.read::<DataLayersSpec>()? {
                    for name in &dl.layers {
                        if let Some(&id) = layer_name_to_id.get(name) {
                            entity_layers.insert(id);
                        }
                    }
                }

                if let Some(rgid) = lod.represents_group {
                    ensure(
                        !reps.contains_key(&rgid),
                        &format!("duplicate falx.lod represents_group {rgid}"),
                    )?;
                    reps.insert(
                        rgid,
                        RepresentativeInfo {
                            parent_group_id: lod.parent_group,
                            section_id,
                            metric: lod.metric,
                            hysteresis_ratio: lod.hysteresis_ratio,
                            split_threshold: lod.split_threshold,
                            bounds_override: lod.bounds_override,
                            pose_pos,
                            data_layers: entity_layers.iter().copied().collect(),
                        },
                    );
                }

                if let Some(pgid) = lod.parent_group {
                    referenced_groups.insert(pgid);
                    let stats = members.entry(pgid).or_default();
                    stats.count = stats.count.saturating_add(1);
                    stats.max_lod_range = stats.max_lod_range.max(lod.lod_range);
                    stats.data_layers.extend(entity_layers.iter().copied());
                    if let Some((c, r)) = lod.bounds_override {
                        stats.include_point(c, r);
                    } else {
                        stats.include_point(pose_pos, 1.0);
                    }
                }
            }
            Ok(())
        };

    scan_section(SectionId::PERSISTENT, persistent_entities, &[])?;
    for desc in section_descs {
        if let Some(sec) = sections.get(&desc.section_uid) {
            scan_section(sec.section_id, &sec.entities, &desc.data_layers)?;
        }
    }

    // 1. Every referenced parent_group must have a representative.
    for gid in &referenced_groups {
        ensure(
            reps.contains_key(gid),
            &format!("orphan falx.lod parent_group {gid} has no representative"),
        )?;
    }

    // 2. Every representative must have at least one member child.
    for &gid in reps.keys() {
        let count = members.get(&gid).map_or(0, |m| m.count);
        ensure(
            count > 0,
            &format!("falx.lod represents_group {gid} has zero member children"),
        )?;
    }

    // 3. Reject cycles in parent_group chains (e.g. G1 -> G2 -> G1).
    for &start in reps.keys() {
        let mut visited = HashSet::new();
        let mut cursor = Some(start);
        while let Some(gid) = cursor {
            ensure(
                visited.insert(gid),
                &format!("cyclic falx.lod HLOD group chain detected at group_id {gid}"),
            )?;
            cursor = reps.get(&gid).and_then(|r| r.parent_group_id);
        }
    }

    // 4. Sort groups top-down (parent groups before child groups, deterministic by group_id).
    let mut visited = HashSet::new();
    let mut ordered_ids = Vec::with_capacity(reps.len());
    fn visit(
        gid: u32,
        reps: &BTreeMap<u32, RepresentativeInfo>,
        visited: &mut HashSet<u32>,
        out: &mut Vec<u32>,
    ) {
        if !visited.insert(gid) {
            return;
        }
        if let Some(pgid) = reps.get(&gid).and_then(|r| r.parent_group_id) {
            visit(pgid, reps, visited, out);
        }
        out.push(gid);
    }
    for &gid in reps.keys() {
        visit(gid, &reps, &mut visited, &mut ordered_ids);
    }

    let mut groups = Vec::with_capacity(ordered_ids.len());
    for gid in ordered_ids {
        let rep = &reps[&gid];
        let mem = &members[&gid];
        let (center, radius) = rep
            .bounds_override
            .or_else(|| mem.enclosing_sphere())
            .unwrap_or((rep.pose_pos, 1.0));
        let enter_threshold = rep.split_threshold.unwrap_or_else(|| match rep.metric {
            LodMetric::Distance => mem.max_lod_range.max(1.0),
            LodMetric::ScreenSize => 0.1,
        });
        let exit_threshold = match rep.metric {
            LodMetric::Distance => enter_threshold * (1.0 + rep.hysteresis_ratio),
            LodMetric::ScreenSize => (enter_threshold * (1.0 - rep.hysteresis_ratio)).max(0.0),
        };
        let mut layers: BTreeSet<u16> = rep.data_layers.iter().copied().collect();
        if layers.is_empty() {
            layers.extend(mem.data_layers.iter().copied());
        }
        groups.push(GroupDesc {
            group_id: gid,
            center,
            radius,
            metric: rep.metric,
            enter_threshold,
            exit_threshold,
            total_children: mem.count,
            proxy_section: if rep.section_id.is_persistent() {
                None
            } else {
                Some(rep.section_id)
            },
            data_layers: layers.into_iter().collect(),
            parent_group_id: rep.parent_group_id,
        });
    }

    Ok(groups)
}

/// Pure cut decision. Selection can request a proxy before the binding
/// pass has updated readiness. Only the latter commits the split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupIntent {
    pub split: bool,
    pub need_proxy: bool,
}

impl super::lod_cut::GroupResidencyState {
    pub fn intent(&self, value: f32) -> GroupIntent {
        let pinned = self.manual_pin_count > 0;
        let enter = match self.metric {
            LodMetric::Distance => value <= self.enter_threshold,
            LodMetric::ScreenSize => value >= self.enter_threshold,
        };
        let exit = match self.metric {
            LodMetric::Distance => value > self.exit_threshold,
            LodMetric::ScreenSize => value < self.exit_threshold,
        };
        let need_proxy = self.is_split && !pinned && (!self.data_layer_active || exit);
        let split = if self.is_split {
            !need_proxy || !self.self_ready
        } else {
            (pinned || self.data_layer_active && enter)
                && self.total_children > 0
                && self.ready_children >= self.total_children
        };
        GroupIntent { split, need_proxy }
    }
}
