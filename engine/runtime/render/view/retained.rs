//! The reusable unit is one retired frame slot, never a draw count. Only
//! immutable, fully rigid single-view segments enter this fast path. Changing
//! material bindings invalidates the queue's PreparedMesh Arc first.
use super::*;
use crate::render::driven::ranges::Ranges;

#[derive(Default)]
pub(crate) struct Retained {
    key: Option<Key>,
    pub(super) scene: Option<ViewSceneContext>,
    pub(super) lists: RendererListSystem,
    alive: Vec<u16>,
    pipes: Vec<Vec<PipelineKey>>,
    capture: Capture,
    selected: Option<gfx::Buffer>,
    storage_stamp: Option<Arc<()>>,
}
pub(super) struct Key {
    meshes: Arc<[Option<PreparedMesh>]>,
    source: Option<Arc<Ranges>>,
    admitted: Vec<u32>,
    layers: crate::scene::streaming::lod_cut::RenderViewLayers,
    options: clusters::ClusterOptions,
    previous: bool,
    selection_bytes: u64,
}

impl Key {
    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.meshes, &other.meshes)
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
        meshes: Arc<[Option<PreparedMesh>]>,
        selection_bytes: u64,
    ) {
        self.template = Some(meshes);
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
        let meshes = self.template.take()?;
        let mut admitted = Vec::new();
        let stats = pass.ranges.as_ref().map(|r| {
            r.visit(&[frustum], pass.camera.eye.into(), |members, _| {
                if let Some(&first) = members.first() {
                    admitted.push(first);
                }
            })
        });
        let key = Key {
            meshes,
            source: pass.ranges.clone(),
            admitted,
            layers: pass.view_layers,
            options: self.clusters,
            previous,
            selection_bytes: self.selection_bytes,
        };
        if !self
            .retained
            .as_ref()
            .and_then(|r| r.key.as_ref())
            .is_some_and(|k| k.matches(&key))
        {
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
        storages: &HashMap<u64, PersistentObjectStorage>,
    ) -> Result<bool> {
        let Some(view) = self.views.first().and_then(Option::as_ref) else {
            resources.cull_pages.record(false);
            return Ok(false);
        };
        if let Some(mut old) = self.retained.take()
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
            report.replayed = true;
            resources.cull_pages.replay(
                device,
                visibility,
                &view.cull.primary().unwrap().frustum,
                &mut report.uploaded_bytes,
            )?;
            self.capture = capture;
            self.retained = Some(old);
            return Ok(true);
        }
        resources.cull_pages.record(self.next_key.is_some());
        if self.next_key.is_some() {
            let mut next = Retained {
                alive: alive.to_vec(),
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
