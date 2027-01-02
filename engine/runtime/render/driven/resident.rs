//! Frame-slot-owned cull inputs, templates and transient output pages.
//! DrawResources only recycles a slot once its queue ticket is complete.
use crate::{
    foundation::{Result, ensure},
    rhi::{gfx, gpu},
};

#[derive(Default)]
pub(crate) struct Pages {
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
    pub fn begin(&mut self) {
        self.next = 0;
    }
    pub fn finish(&mut self) {
        self.entries.truncate(self.next);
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
