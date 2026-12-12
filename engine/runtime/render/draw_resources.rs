//! Per-frame-slot uniform and binding reuse for PBR draws.
use super::*;

// Draw-order slots belong to a single, completed submission. A slot can be
// reused by a different object: its actual contents are always compared.
#[derive(Default)]
pub(super) struct DrawResources {
    uniforms: Vec<Uniform>,
    next_uniform: usize,
    groups: Vec<Group>,
    next_group: usize,
}

struct Uniform {
    buffer: gfx::Buffer,
    bytes: Vec<u8>,
}

struct Group {
    layout: gpu::BindGroupLayout,
    buffers: Vec<(&'static str, gfx::Buffer)>,
    views: Vec<(&'static str, gfx::TextureView)>,
    samplers: Vec<(&'static str, gfx::Sampler)>,
    bindings: gfx::Bindings,
}

fn same<T>(old: &[(&str, T)], new: &[(&str, &T)], equal: fn(&T, &T) -> bool) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|((key, a), (name, b))| key == name && equal(a, b))
}

impl DrawResources {
    pub(super) fn finish(&mut self) {
        self.uniforms.truncate(self.next_uniform);
        self.next_uniform = 0;
        self.groups.truncate(self.next_group);
        self.next_group = 0;
    }

    pub(super) fn uniform(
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

    pub(super) fn bindings(
        &mut self,
        device: &dyn gpu::Device,
        pipeline: &Pipeline,
        buffers: &[(&'static str, &gfx::Buffer)],
        textures: &[(&'static str, &gfx::TextureView)],
        samplers: &[(&'static str, &gfx::Sampler)],
    ) -> Result<gfx::Bindings> {
        // A material reload can replace a texture without changing its asset UID.
        // Compare actual handles (including the layout) and names, never UIDs.
        let i = self.next_group;
        self.next_group += 1;
        if let Some(group) = self.groups.get(i)
            && group.layout.same_resource(&pipeline.layout)
            && same(&group.buffers, buffers, gfx::Buffer::same_resource)
            && same(&group.views, textures, gfx::TextureView::same_resource)
            && same(&group.samplers, samplers, gfx::Sampler::same_resource)
        {
            return Ok(group.bindings.clone());
        }
        let bindings = bind_by_name(device, pipeline, buffers, textures, samplers)?;
        let current = Group {
            layout: pipeline.layout.clone(),
            buffers: buffers.iter().map(|&(name, v)| (name, v.clone())).collect(),
            views: textures
                .iter()
                .map(|&(name, v)| (name, v.clone()))
                .collect(),
            samplers: samplers
                .iter()
                .map(|&(name, v)| (name, v.clone()))
                .collect(),
            bindings: bindings.clone(),
        };
        if i == self.groups.len() {
            self.groups.push(current);
        } else {
            self.groups[i] = current;
        }
        Ok(bindings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_identical_resource_bindings_are_reused() {
        let id = gfx::DeviceId::allocate();
        let view = gfx::TextureView::new(id, 1u32);
        let retained = vec![("albedo", view.clone())];
        let matches = |inputs: &[(&str, &gfx::TextureView)]| {
            same(&retained, inputs, gfx::TextureView::same_resource)
        };
        assert!(matches(&[("albedo", &view)]));
        assert!(!matches(&[("normal", &view)]));
        assert!(!matches(&[]));
        assert!(!matches(&[("albedo", &gfx::TextureView::new(id, 1u32))]));
    }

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
}
