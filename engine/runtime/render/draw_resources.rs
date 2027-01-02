//! Per-frame-slot size-bucketed uniform buffer pool and Vertex Slot 1 `DrawInstanceBuffer`.

use crate::foundation::Result;
use crate::render::features::upload_uniform;
use crate::render::scene_draw::DrawInstanceBuffer;
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

/// Number of consecutive unused frames before a pooled uniform buffer is released.
/// Keeps handles stable across transient effect toggles without leaking GPU buffers.
const UNIFORM_BUCKET_IDLE_RETIRE_FRAMES: u64 = 60;

/// Per-frame-slot uniform/instance storage reused once its GPU submission completes.
/// Pass/View/Post/Sky uniforms use size-bucketed stable pooling via `uniform(...)` so toggling
/// an optional effect never shifts buffer handles for unrelated passes or churns
/// `FrameBindGroupCache`. Storage-ABI draws pack 8 B/draw instances into `draw_instances`.
#[derive(Default)]
pub(crate) struct DrawResources {
    uniform_buckets: HashMap<usize, UniformBucket>,
    frame_tick: u64,
    pub(crate) draw_instances: DrawInstanceBuffer,
    pub(crate) cull_pages: crate::render::driven::resident::Pages,
}

#[derive(Default)]
struct UniformBucket {
    entries: Vec<Uniform>,
    next: usize,
}

struct Uniform {
    buffer: gfx::Buffer,
    bytes: Vec<u8>,
    last_used_frame: u64,
}

impl DrawResources {
    pub(crate) fn begin_frame(&mut self) {
        self.draw_instances.begin_frame();
        self.cull_pages.begin();
        for bucket in self.uniform_buckets.values_mut() {
            bucket.next = 0;
        }
    }

    pub(crate) fn finish(&mut self) {
        self.cull_pages.finish();
        self.frame_tick = self.frame_tick.saturating_add(1);
        let now = self.frame_tick;
        self.uniform_buckets.retain(|_, bucket| {
            bucket.next = 0;
            bucket
                .entries
                .retain(|entry| now.saturating_sub(entry.last_used_frame) < UNIFORM_BUCKET_IDLE_RETIRE_FRAMES);
            !bucket.entries.is_empty()
        });
    }

    pub(crate) fn uniform(
        &mut self,
        device: &dyn gpu::Device,
        bytes: &[u8],
    ) -> Result<gfx::Buffer> {
        // All shader uniforms here are serialized from 32-bit words.
        debug_assert!(bytes.len().is_multiple_of(4));
        let now = self.frame_tick;
        let bucket = self.uniform_buckets.entry(bytes.len()).or_default();
        let i = bucket.next;
        bucket.next += 1;
        if let Some(old) = bucket.entries.get_mut(i) {
            old.last_used_frame = now;
            if old.bytes != bytes {
                device.upload_buffer(&old.buffer, 0, bytes)?;
                old.bytes.copy_from_slice(bytes);
            }
            return Ok(old.buffer.clone());
        }
        let buffer = upload_uniform(device, bytes)?;
        bucket.entries.push(Uniform {
            buffer: buffer.clone(),
            bytes: bytes.to_vec(),
            last_used_frame: now,
        });
        Ok(buffer)
    }

    pub(crate) fn uniform_pod<T: crate::render::graph::GpuUniform>(
        &mut self,
        device: &dyn gpu::Device,
        value: &T,
    ) -> Result<gfx::Buffer> {
        self.uniform(device, value.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::graph::tests::FakeDevice;

    #[test]
    fn toggling_optional_uniform_preserves_downstream_handles_and_retires_idle_buckets() {
        let device = FakeDevice::default_wgpu_like();
        let mut slot = DrawResources::default();

        // Frame 0: Pass A (64 B), optional Pass B (48 B), Pass C (96 B).
        slot.begin_frame();
        let a0 = slot.uniform(&device, &[1u8; 64]).unwrap();
        let b0 = slot.uniform(&device, &[2u8; 48]).unwrap();
        let c0 = slot.uniform(&device, &[3u8; 96]).unwrap();
        slot.finish();

        // Frame 1: Pass B disabled — Pass A and Pass C MUST keep their exact buffer handles.
        slot.begin_frame();
        let a1 = slot.uniform(&device, &[4u8; 64]).unwrap();
        let c1 = slot.uniform(&device, &[5u8; 96]).unwrap();
        slot.finish();
        assert!(a0.same_resource(&a1));
        assert!(c0.same_resource(&c1));

        // Frame 2: Pass B re-enabled within idle window — reuses its original buffer with zero allocs.
        slot.begin_frame();
        let a2 = slot.uniform(&device, &[6u8; 64]).unwrap();
        let b2 = slot.uniform(&device, &[7u8; 48]).unwrap();
        let c2 = slot.uniform(&device, &[8u8; 96]).unwrap();
        slot.finish();
        assert!(a0.same_resource(&a2));
        assert!(b0.same_resource(&b2));
        assert!(c0.same_resource(&c2));

        // Retire idle bucket cleanly after UNIFORM_BUCKET_IDLE_RETIRE_FRAMES unused frames.
        for _ in 0..UNIFORM_BUCKET_IDLE_RETIRE_FRAMES {
            slot.begin_frame();
            let _ = slot.uniform(&device, &[9u8; 64]).unwrap();
            slot.finish();
        }
        assert!(slot.uniform_buckets.contains_key(&64));
        assert!(!slot.uniform_buckets.contains_key(&48));
        assert!(!slot.uniform_buckets.contains_key(&96));
    }

    #[test]
    fn frame_slot_manages_draw_instance_buffer_and_reuses_it_across_frames() {
        use crate::render::scene_draw::{DRAW_INSTANCE_BYTES, DrawInstance};

        let device = FakeDevice::default_wgpu_like();
        let mut slot = DrawResources::default();

        slot.begin_frame();
        assert_eq!(
            slot.draw_instances
                .push(DrawInstance {
                    object_index: 0,
                    material_index: 1
                })
                .unwrap(),
            0
        );
        assert_eq!(
            slot.draw_instances
                .push(DrawInstance {
                    object_index: 2,
                    material_index: 3
                })
                .unwrap(),
            1
        );
        let (buf, bytes) = slot.draw_instances.flush(&device).unwrap().unwrap();
        assert_eq!(bytes, (2 * DRAW_INSTANCE_BYTES) as u64);
        slot.finish();

        slot.begin_frame();
        assert_eq!(slot.draw_instances.used_instances(), 0);
        slot.draw_instances
            .push(DrawInstance {
                object_index: 5,
                material_index: 6,
            })
            .unwrap();
        let (buf2, bytes2) = slot.draw_instances.flush(&device).unwrap().unwrap();
        assert!(buf.same_resource(&buf2));
        assert_eq!(bytes2, DRAW_INSTANCE_BYTES as u64);
    }
}
