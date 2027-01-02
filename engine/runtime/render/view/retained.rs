//! The reusable unit is one retired frame slot, never a draw count. Only
//! fully rigid single-view segments enter this fast path. A small change
//! history patches the retired slot; any topology or material edit replaces it.
use super::*;
use crate::render::driven::ranges::Ranges;

#[derive(Default)]
pub(crate) struct Retained {
    key: Option<Key>,
    pub(super) object_variants: HashMap<usize, smallvec::SmallVec<[(Option<u32>, u32); 2]>>,
    pub(super) scene: Option<ViewSceneContext>,
    pub(super) lists: RendererListSystem,
    alive: Vec<u16>,
    pipes: Vec<Vec<PipelineKey>>,
    capture: Capture,
    selected: Option<gfx::Buffer>,
    storage_stamp: Option<Arc<()>>,
    recheck: Option<Option<u16>>,
}
pub(super) struct Key {
    poses: crate::render::view::queue::PoseHistory,
    source: Option<Arc<Ranges>>,
    admitted: Vec<u32>,
    layers: crate::scene::streaming::lod_cut::RenderViewLayers,
    options: clusters::ClusterOptions,
    previous: bool,
    selection_bytes: u64,
}

impl Key {
    pub(super) fn pose_owner(&self) -> (&Arc<()>, bool) {
        (&self.poses.token, self.previous)
    }

    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.poses.token, &other.poses.token)
            && match (&self.source, &other.source) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.admitted == other.admitted
            && self.layers == other.layers
            && self.options == other.options
            && self.previous == other.previous
            && self.selection_bytes == other.selection_bytes
    }
}

impl FrameRendererLists {
    pub(crate) fn retain_input(
        &mut self,
        previous: Option<Retained>,
        poses: crate::render::view::queue::PoseHistory,
        selection_bytes: u64,
    ) {
        self.template = Some(poses);
        self.selection_bytes = selection_bytes;
        self.retained = previous;
    }

    /// A range index is unique within its immutable source table. Visiting one
    /// member per admitted range avoids rebuilding an instance-sized mask.
    pub(super) fn take_scene(
        &mut self,
        pass: &PbrPass,
        frustum: CullFrustum,
        previous: bool,
    ) -> Option<ViewSceneContext> {
        let poses = self.template.take()?;
        let mut admitted = Vec::new();
        let stats = pass.ranges.as_ref().map(|r| {
            r.visit(&[frustum], pass.camera.eye.into(), |members, _| {
                if let Some(&first) = members.first() {
                    admitted.push(first);
                }
            })
        });
        let key = Key {
            poses,
            source: pass.ranges.clone(),
            admitted,
            layers: pass.view_layers,
            options: self.clusters,
            previous,
            selection_bytes: self.selection_bytes,
        };
        let changed = self
            .retained
            .as_ref()
            .and_then(|r| r.key.as_ref())
            .filter(|k| k.matches(&key))
            .and_then(|old| key.poses.changes(&old.poses, previous));
        if let Some(indices) = changed {
            self.pose_indices = indices;
        } else {
            self.retained = None;
        }
        self.next_key = Some(key);
        let scene = self.retained.as_mut()?.scene.take()?;
        self.capture.report.ranges.extend(stats);
        Some(scene)
    }

    pub(super) fn reuse_or_record(
        &mut self,
        device: &dyn gpu::Device,
        visibility: &mut gpu::CommandEncoder,
        resources: &mut DrawResources,
        alive: &[u16],
        storages: &mut HashMap<u64, PersistentObjectStorage>,
    ) -> Result<bool> {
        let Some(view) = self.views.first().and_then(Option::as_ref) else {
            resources.cull_pages.record(false);
            return Ok(false);
        };
        let recheck = self
            .hiz
            .views
            .get(&0)
            .and_then(|v| v.later.as_ref().map(|_| v.supplement));
        if let Some(mut old) = self.retained.take()
            && old.recheck == recheck
            && old.scene.is_none()
            && old.alive == alive
            && alive
                .iter()
                .all(|&id| self.system.filter(id) == old.lists.filter(id))
            && let Some(stamp) = old.storage_stamp.as_ref()
            && storages
                .get(&view.view_key)
                .is_some_and(|s| Arc::ptr_eq(stamp, s.stamp()))
        {
            // The actual LOD comes from this frame's GPU selection, before
            // replaying the slot-local count resets and culling dispatches.
            if let (Some(actual), Some(local)) = (&self.selected, &old.selected) {
                visibility.copy_buffer(actual, 0, local, 0, self.selection_bytes);
            }
            self.system.transfer_compiled(&mut old.lists, alive);
            self.list_group0_pipes = std::mem::take(&mut old.pipes);
            let mut capture = std::mem::take(&mut old.capture);
            let report = &mut capture.report;
            report.ranges = std::mem::take(&mut self.capture.report.ranges);
            report.uploaded_bytes = self.capture.report.uploaded_bytes;
            report.template_hits = self.capture.report.template_hits;
            report.order_hits = 0;
            report.patched_poses = self.pose_indices.len();
            report.pose_upload_calls = 0;
            report.pose_upload_bytes = 0;
            report.replayed = self.pose_indices.is_empty();
            if !self.pose_indices.is_empty() {
                let storage = storages.get_mut(&view.view_key).unwrap();
                for &i in &self.pose_indices {
                    let Some(record) = view.object_records[i].as_ref() else {
                        continue;
                    };
                    let Some(slots) = old.object_variants.get(&i) else {
                        continue;
                    };
                    let object = view.filter_objects[i].as_ref().unwrap().object_key;
                    for &(variant, flags) in slots {
                        let key = (object, variant);
                        ensure(storage.slot_of(key).is_some(), "retired pose slot")?;
                        storage.upsert(key, &make_object_data(record, flags));
                    }
                    if let Some((center, extent)) = record.rigid_bounds {
                        resources
                            .cull_pages
                            .patch_pose(i, center, extent, record.model);
                    }
                }
                report.pose_upload_bytes =
                    storage.flush_template(device, self.next_key.as_ref().map(Key::pose_owner))?;
                report.pose_upload_calls = storage.last_flush_upload_calls();
            }
            // Fresh Hi-Z uniforms use the frame slot's regular uniform pool.
            let mut pages = std::mem::take(&mut resources.cull_pages);
            let result = pages.replay(
                device,
                visibility,
                &view.cull.primary().unwrap().frustum,
                &mut report.uploaded_bytes,
                resources,
                self.hiz.views.get_mut(&0),
            );
            resources.cull_pages = pages;
            (report.cull_record_edits, report.cull_record_uploads) = result?;
            self.capture = capture;
            self.retained = Some(old);
            return Ok(true);
        }
        resources.cull_pages.record(self.next_key.is_some());
        if self.next_key.is_some() {
            let mut next = Retained {
                alive: alive.to_vec(),
                recheck,
                ..Default::default()
            };
            if let Some(actual) = &self.selected {
                let local = device.labeled_buffer(
                    "LOD.Slot",
                    self.selection_bytes,
                    gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
                )?;
                visibility.copy_buffer(actual, 0, &local, 0, self.selection_bytes);
                self.selected = Some(local.clone());
                next.selected = Some(local);
            }
            self.retained = Some(next);
        }
        Ok(false)
    }

    pub(crate) fn retain_completed(
        &mut self,
        storages: &HashMap<u64, PersistentObjectStorage>,
    ) -> Option<Retained> {
        let key = self.next_key.take()?;
        let mut slot = self.retained.take()?;
        if slot.alive.is_empty()
            || self.capture.buffers.is_empty()
            || self
                .capture
                .report
                .passes
                .iter()
                .any(|p| p.direct_items != 0)
            || !self.incomplete_shadows.is_empty()
        {
            return None;
        }
        let mut scene = self.views[0].take()?;
        scene.opaque_snapshot_handle = None;
        scene.planar_color_handles.clear();
        slot.storage_stamp = Some(storages.get(&scene.view_key)?.stamp().clone());
        slot.scene = Some(scene);
        slot.key = Some(key);
        slot.pipes = std::mem::take(&mut self.list_group0_pipes);
        slot.lists = std::mem::take(&mut self.system);
        slot.capture = self.capture.clone();
        Some(slot)
    }
}
