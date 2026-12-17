//! Per-frame-slot uniform buffer reuse, `ObjectUniformSlab` dynamic offsets, and Group 2 cache.

use crate::foundation::Result;
use crate::render::features::upload_uniform;
use crate::render::scene_draw::{ObjectBindGroupCache, ObjectUniformSlab};
use crate::rhi::{gfx, gpu};

/// Per-frame-slot uniform storage reused once its GPU submission completes.
/// Pass/View/Post/Sky uniforms use `uniform(...)`; visible scene objects pack once per frame into
/// `object_slab` and reuse `@group(2)` BindGroups through `object_groups`.
#[derive(Default)]
pub(crate) struct DrawResources {
    uniforms: Vec<Uniform>,
    next_uniform: usize,
    pub(crate) object_slab: ObjectUniformSlab,
    pub(crate) object_groups: ObjectBindGroupCache,
}

struct Uniform {
    buffer: gfx::Buffer,
    bytes: Vec<u8>,
}

impl DrawResources {
    pub(crate) fn begin_frame(&mut self, min_uniform_buffer_offset_alignment: u32) {
        self.object_slab
            .begin_frame(min_uniform_buffer_offset_alignment);
    }

    pub(crate) fn finish(&mut self) {
        self.object_groups.finish();
        self.uniforms.truncate(self.next_uniform);
        self.next_uniform = 0;
    }

    pub(crate) fn uniform(
        &mut self,
        device: &dyn gpu::Device,
        bytes: &[u8],
    ) -> Result<gfx::Buffer> {
        // All shader uniforms here are serialized from 32-bit words.
        debug_assert!(bytes.len().is_multiple_of(4));
        let i = self.next_uniform;
        self.next_uniform += 1;
        if let Some(old) = self.uniforms.get_mut(i)
            && old.bytes.len() == bytes.len()
        {
            if old.bytes != bytes {
                device.upload_buffer(&old.buffer, 0, bytes)?;
                old.bytes.copy_from_slice(bytes);
            }
            return Ok(old.buffer.clone());
        }
        let buffer = upload_uniform(device, bytes)?;
        let current = Uniform {
            buffer: buffer.clone(),
            bytes: bytes.to_vec(),
        };
        if i == self.uniforms.len() {
            self.uniforms.push(current);
        } else {
            self.uniforms[i] = current;
        }
        Ok(buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::graph::tests::FakeDevice;
    use crate::render::scene_draw::ObjectUniformData;
    use crate::rhi::gpu::Device as _;

    #[test]
    fn finishing_a_slot_resets_cursors_and_releases_unused_entries() {
        let id = gfx::DeviceId::allocate();
        let mut slot = DrawResources::default();
        for value in [1u32, 2] {
            slot.uniforms.push(Uniform {
                buffer: gfx::Buffer::new(id, value),
                bytes: value.to_ne_bytes().to_vec(),
            });
        }
        slot.next_uniform = 1;
        slot.finish();
        assert_eq!(slot.uniforms.len(), 1);
        assert_eq!(slot.next_uniform, 0);
        slot.finish();
        assert!(slot.uniforms.is_empty());
    }

    #[test]
    fn frame_slot_resets_object_slab_and_reuses_buffer_across_frames() {
        let device = FakeDevice::default_wgpu_like();
        let align = device.capabilities().min_uniform_buffer_offset_alignment;
        let mut slot = DrawResources::default();

        slot.begin_frame(align);
        assert_eq!(slot.object_slab.push(&ObjectUniformData::default()).unwrap(), 0);
        assert_eq!(
            slot.object_slab.push(&ObjectUniformData::default()).unwrap(),
            slot.object_slab.stride()
        );
        let b1 = slot.object_slab.flush(&device).unwrap().unwrap();
        slot.finish();

        slot.begin_frame(align);
        assert_eq!(slot.object_slab.used_slots(), 0);
        assert_eq!(slot.object_slab.push(&ObjectUniformData::default()).unwrap(), 0);
        let b2 = slot.object_slab.flush(&device).unwrap().unwrap();
        assert!(b1.same_resource(&b2));
    }

    #[test]
    fn planar_binding_keeps_its_view_identity_until_the_slot_retires_it() {
        use crate::fileloader::shader::{Binding, BindingKind, Stage};
        use std::sync::Arc;

        let device = FakeDevice::default_wgpu_like();
        let align = device.capabilities().min_uniform_buffer_offset_alignment;
        let mut slot = DrawResources::default();
        let layout = device
            .bind_group_layout(&[
                gpu::BindingLayoutEntry::new(
                    0,
                    gpu::ShaderStages::VERTEX,
                    gpu::BindingKind::Uniform,
                )
                .with_dynamic_offset(),
                gpu::BindingLayoutEntry::new(
                    2,
                    gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Texture2D,
                ),
            ])
            .unwrap();
        let binding = |binding, name: &str, kind, stage| Binding {
            group: 2,
            binding,
            name: name.into(),
            kind,
            stages: vec![stage],
            minimum_size: None,
            fields: vec![],
        };
        let reflection = [
            binding(0, "object", BindingKind::Uniform, Stage::Vertex),
            binding(2, "planar_color", BindingKind::Texture2D, Stage::Fragment),
        ];
        let draw = |slot: &mut DrawResources, view: &gfx::TextureView| {
            slot.begin_frame(align);
            slot.object_slab
                .push(&ObjectUniformData::default())
                .unwrap();
            let slab = slot.object_slab.flush(&device).unwrap().unwrap();
            let group = slot
                .object_groups
                .get_or_create_for_bindings(
                    &device,
                    &layout,
                    &reflection,
                    &slab,
                    slot.object_slab.stride(),
                    &gfx::TextureView::new(device.id(), ()),
                    view,
                )
                .unwrap();
            slot.finish();
            group
        };

        // Observe the view lifetime independently of allocator address reuse.
        let owner = Arc::new(());
        let lifetime = Arc::downgrade(&owner);
        let old = gfx::TextureView::new(device.id(), owner);
        let first = draw(&mut slot, &old);
        assert!(first.same_resource(&draw(&mut slot, &old.clone())));
        drop(old);
        assert!(
            lifetime.upgrade().is_some(),
            "the cached address must still belong to the old view"
        );

        let new = gfx::TextureView::new(device.id(), Arc::new(()));
        let second = draw(&mut slot, &new);
        assert!(!first.same_resource(&second));
        assert!(
            lifetime.upgrade().is_none(),
            "the unused capture must be released"
        );
        assert_eq!(slot.object_groups.len(), 1);
        assert!(second.same_resource(&draw(&mut slot, &new)));
    }
}
