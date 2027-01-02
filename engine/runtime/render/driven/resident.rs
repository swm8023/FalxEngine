//! Frame-slot-owned cull inputs, templates and transient output pages.
//! DrawResources only recycles a slot once its queue ticket is complete.
use crate::{
    foundation::{Result, ensure},
    rhi::{gfx, gpu},
};

/// Local table indices belong to the current RendererList. A cached permutation
/// is legal only after full equality in the new list, never by packed sort hash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct State {
    pub alpha: u8,
    pub priority: u8,
    pub group0: u32,
    pub pipeline: u32,
    pub stencil: Option<u8>,
    pub material: Option<u32>,
    pub object: u32,
    pub cluster_page: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OrderKey {
    pub state: State,
    pub geometry: (
        usize,
        [u64; 2],
        u64,
        Option<usize>,
        usize,
        u64,
        u32,
        u32,
        i32,
    ),
}

#[derive(Default)]
struct Order {
    keys: Vec<OrderKey>,
    swaps: Vec<(u32, u32)>,
}

impl Order {
    fn apply<T>(&mut self, items: &mut [T], key: impl Fn(&T) -> OrderKey) -> bool {
        let hit = self.keys.len() == items.len()
            && self
                .keys
                .iter()
                .zip(items.iter())
                .all(|(k, d)| *k == key(d));
        if !hit {
            self.keys.clear();
            self.keys.extend(items.iter().map(key));
            self.swaps.clear();
            let mut sorted: Vec<_> = (0..items.len()).collect();
            sorted.sort_by_key(|&i| self.keys[i]);
            // Move each old item to its destination using in-place cycles.
            let mut destinations = vec![0; items.len()];
            for (to, from) in sorted.into_iter().enumerate() {
                destinations[from] = to;
            }
            for i in 0..destinations.len() {
                while destinations[i] != i {
                    let j = destinations[i];
                    self.swaps.push((i as u32, j as u32));
                    destinations.swap(i, j);
                }
            }
        }
        for &(i, j) in &self.swaps {
            items.swap(i as usize, j as usize);
        }
        hit
    }
}

#[cfg(test)]
#[test]
fn driven_state_keeps_stencil_and_reuses_only_an_identical_order() {
    let mut order = Order::default();
    let key = |x: &u8| OrderKey {
        state: State {
            alpha: 0,
            priority: 0,
            group0: 0,
            pipeline: 1,
            stencil: Some(*x),
            material: Some(0),
            object: 0,
            cluster_page: Some(1),
        },
        geometry: (0, [0; 2], 0, None, 0, 0, 0, 36, 0),
    };
    for (mut input, expected) in [([3, 1, 2], false), ([3, 1, 2], true), ([2, 3, 1], false)] {
        assert_eq!(order.apply(&mut input, key), expected);
        assert_eq!(input, [1, 2, 3]);
    }
    assert!(key(&1).state != key(&2).state);
}

// Owned by one retired frame slot. A replay always resets arguments and
// re-runs visibility. No previous visible list or count is a visibility oracle.
enum Kernel {
    Reset(gfx::Buffer, gfx::Buffer, u64),
    Dispatch(&'static str, gpu::ComputePipeline, gfx::Bindings, [u32; 3]),
}
impl Kernel {
    fn encode(&self, encoder: &mut gpu::CommandEncoder) {
        match self {
            Self::Reset(src, dst, n) => encoder.copy_buffer(src, 0, dst, 0, *n),
            Self::Dispatch(label, pipeline, group, grid) => {
                {
                    let mut pass = encoder.compute_pass(label);
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, group);
                    pass.dispatch(*grid);
                }
                #[cfg(feature = "profiler")]
                encoder.set_last_pass_profile((*label).into(), vec![(*label).into()]);
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Pages {
    kernels: Vec<Kernel>,
    recording: bool,
    orders: Vec<Order>,
    next_order: usize,
    entries: Vec<Page>,
    next: usize,
}
struct Page {
    size: usize,
    bytes: Vec<u8>,
    usage: gpu::BufferUsage,
    buffer: gfx::Buffer,
    name: &'static str,
}

impl Pages {
    fn run(&mut self, encoder: &mut gpu::CommandEncoder, kernel: Kernel) {
        kernel.encode(encoder);
        if self.recording {
            self.kernels.push(kernel);
        }
    }
    pub fn reset(
        &mut self,
        encoder: &mut gpu::CommandEncoder,
        src: &gfx::Buffer,
        dst: &gfx::Buffer,
        bytes: u64,
    ) {
        self.run(encoder, Kernel::Reset(src.clone(), dst.clone(), bytes));
    }
    pub fn dispatch(
        &mut self,
        encoder: &mut gpu::CommandEncoder,
        label: &'static str,
        pipeline: &gpu::ComputePipeline,
        group: gfx::Bindings,
        grid: [u32; 3],
    ) {
        self.run(
            encoder,
            Kernel::Dispatch(label, pipeline.clone(), group, grid),
        );
    }
    pub fn record(&mut self, enabled: bool) {
        self.kernels.clear();
        self.recording = enabled;
    }
    pub fn replay(
        &mut self,
        device: &dyn gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        frustum: &crate::render::scene_draw::CullFrustum,
        uploaded: &mut u64,
    ) -> Result<()> {
        ensure(!self.kernels.is_empty(), "missing GPU cull kernels")?;
        let header = frustum
            .planes
            .iter()
            .flat_map(|v| v.to_array())
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        for page in &mut self.entries {
            if matches!(page.name, "InstanceCull.Candidates" | "Cluster.Records")
                && page.bytes[..96] != header
            {
                device.upload_buffer(&page.buffer, 0, &header)?;
                page.bytes[..96].copy_from_slice(&header);
                *uploaded += 96;
            }
        }
        self.next = self.entries.len();
        self.next_order = self.orders.len();
        for kernel in &self.kernels {
            kernel.encode(encoder);
        }
        Ok(())
    }
    pub fn reserved_bytes(&self) -> u64 {
        self.entries.iter().map(|p| p.size as u64).sum()
    }

    pub fn begin(&mut self) {
        self.next = 0;
        self.next_order = 0;
    }
    pub fn finish(&mut self) {
        self.entries.truncate(self.next);
        self.orders.truncate(self.next_order);
    }
    pub fn reorder<T>(&mut self, items: &mut [T], key: impl Fn(&T) -> OrderKey) -> bool {
        let i = self.next_order;
        self.next_order += 1;
        if i == self.orders.len() {
            self.orders.push(Order::default());
        }
        self.orders[i].apply(items, key)
    }
    pub fn get(
        &mut self,
        device: &dyn gpu::Device,
        name: &'static str,
        size: usize,
        usage: gpu::BufferUsage,
        source: Option<&[u8]>,
        uploaded: &mut u64,
    ) -> Result<gfx::Buffer> {
        ensure(
            size > 0 && size.is_multiple_of(4) && source.is_none_or(|v| v.len() == size),
            "invalid resident buffer size",
        )?;
        let index = self.next;
        self.next += 1;
        let existing = self.entries.get(index).is_some_and(|e| {
            e.name == name
                && e.usage == usage
                && e.size == size
                && (source.is_some() == !e.bytes.is_empty())
        });
        if !existing {
            let buffer = device.labeled_buffer(name, size as u64, usage)?;
            if let Some(data) = source {
                device.upload_buffer(&buffer, 0, data)?;
                *uploaded += size as u64;
            }
            let entry = Page {
                buffer,
                name,
                usage,
                size,
                bytes: source.unwrap_or_default().to_vec(),
            };
            if index < self.entries.len() {
                self.entries[index] = entry;
            } else {
                self.entries.push(entry);
            }
        } else if let Some(data) = source {
            let page = &mut self.entries[index];
            // Coalesce adjacent dirty blocks. A camera change only dirties
            // the frustum header on a stationary page.
            let mut start = None;
            for pos in (0..size).step_by(32) {
                let end = (pos + 32).min(size);
                let changed = data[pos..end] != page.bytes[pos..end];
                if changed {
                    start.get_or_insert(pos);
                }
                if (!changed || end == size)
                    && let Some(lo) = start.take()
                {
                    let hi = if changed { end } else { pos };
                    device.upload_buffer(&page.buffer, lo as u64, &data[lo..hi])?;
                    page.bytes[lo..hi].copy_from_slice(&data[lo..hi]);
                    *uploaded += (hi - lo) as u64;
                }
            }
        }
        Ok(self.entries[index].buffer.clone())
    }
}
