//! Per-frame-slot uniform and binding reuse for PBR draws.
use crate::foundation::Result;
use crate::render::features::{Pipeline, bind_by_name, upload_uniform};
use crate::render::scene_draw::{ObjectBindGroupCache, ObjectUniformSlab};
use crate::rhi::{gfx, gpu};

// Draw-order slots belong to a single, completed submission. A slot can be
// reused by a different object: its actual contents are always compared.
#[derive(Default)]
pub(crate) struct DrawResources {
    uniforms: Vec<Uniform>,
    next_uniform: usize,
    pub(crate) object_slab: ObjectUniformSlab,
    pub(crate) object_groups: ObjectBindGroupCache,
    groups: Vec<BindingSlot>,
    objects: Vec<Vec<BindingSlot>>,
    next_object: usize,
    next_group: usize,
}

struct Uniform {
    buffer: gfx::Buffer,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct BindingSlot {
    last: Option<Box<Group>>,
    alternate: Option<Box<Group>>,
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
    pub(crate) fn begin_frame(&mut self, min_uniform_buffer_offset_alignment: u32) {
        self.object_slab
            .begin_frame(min_uniform_buffer_offset_alignment);
    }

    pub(crate) fn finish(&mut self) {
        self.uniforms.truncate(self.next_uniform);
        self.next_uniform = 0;
        self.groups.truncate(self.next_group);
        self.next_group = 0;
        self.objects.truncate(self.next_object);
        self.next_object = 0;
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

    pub(crate) fn bindings(
        &mut self,
        device: &dyn gpu::Device,
        pipeline: &Pipeline,
        buffers: &[(&'static str, &gfx::Buffer)],
        textures: &[(&'static str, &gfx::TextureView)],
        samplers: &[(&'static str, &gfx::Sampler)],
    ) -> Result<gfx::Bindings> {
        let i = self.next_group;
        self.next_group += 1;
        if i == self.groups.len() {
            self.groups.push(BindingSlot::default());
        }
        self.groups[i].get(device, pipeline, buffers, textures, samplers)
    }

    // Reserve an independent row per camera and scene object, including
    // culled objects. Otherwise every frustum change shifts all following
    // bindings and creates thousands of descriptors during camera motion.
    pub(crate) fn begin_view(&mut self, count: usize) -> usize {
        let start = self.next_object;
        self.next_object += count;
        if self.objects.len() < self.next_object {
            self.objects.resize_with(self.next_object, Vec::new);
        }
        start
    }

    pub(crate) fn object(&mut self, index: usize, count: usize) -> &mut [BindingSlot] {
        let row = &mut self.objects[index];
        row.resize_with(count * 2, BindingSlot::default);
        row
    }
}

impl BindingSlot {
    pub(crate) fn get(
        &mut self,
        device: &dyn gpu::Device,
        pipeline: &Pipeline,
        buffers: &[(&'static str, &gfx::Buffer)],
        textures: &[(&'static str, &gfx::TextureView)],
        samplers: &[(&'static str, &gfx::Sampler)],
    ) -> Result<gfx::Bindings> {
        // SSR alternates between two history images even with a still
        // camera. Validate actual handles because reloads can reuse UIDs.
        let (layout0, _) = pipeline.group0()?;
        let matches = |group: &Group| {
            group.layout.same_resource(layout0)
                && same(&group.buffers, buffers, gfx::Buffer::same_resource)
                && same(&group.views, textures, gfx::TextureView::same_resource)
                && same(&group.samplers, samplers, gfx::Sampler::same_resource)
        };
        if let Some(group) = self.last.as_deref().filter(|group| matches(group)) {
            return Ok(group.bindings.clone());
        }
        if self.alternate.as_deref().is_some_and(matches) {
            std::mem::swap(&mut self.last, &mut self.alternate);
            return Ok(self.last.as_ref().unwrap().bindings.clone());
        }
        let bindings = bind_by_name(device, pipeline, buffers, textures, samplers)?;
        let current = Group {
            layout: layout0.clone(),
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
        self.alternate = self.last.replace(Box::new(current));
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
    fn camera_culling_keeps_later_bindings_in_place() {
        let mut s = DrawResources::default();
        assert_eq!(s.begin_view(4), 0);
        assert_eq!(s.begin_view(4), 4);
        s.object(6, 3);
        s.finish();
        s.begin_view(4);
        s.object(1, 1);
        let second = s.begin_view(4);
        assert_eq!(s.objects[second + 2].len(), 6);
        s.finish();
        s.begin_view(4);
        s.finish();
        assert_eq!(s.objects.len(), 4);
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
