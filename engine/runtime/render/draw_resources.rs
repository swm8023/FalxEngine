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
}
