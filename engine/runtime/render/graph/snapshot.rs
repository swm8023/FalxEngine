use super::RenderGraph;
use super::allocator::RgTransientAllocator;
use super::handle::RgTextureAspect;
use super::pass::{QueueType, ResourceRef};
use super::resource::{AccessMode, BufferBacking, TextureBacking};
use crate::foundation::binary::{Reader, Writer};
use crate::foundation::{Error, Result, ensure};
use crate::rhi::gpu;
use std::collections::HashMap;

pub const SNAPSHOT_MAGIC: [u8; 8] = *b"FLXRG001";
pub const SNAPSHOT_VERSION: u16 = 1;
pub const SNAPSHOT_HEADER_BYTES: usize = 56;
pub const NONE_U16: u16 = u16::MAX;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum RgCaptureMode {
    #[default]
    Off = 0,
    CaptureNextFrame = 1,
    Live = 2,
}

impl RgCaptureMode {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Off),
            1 => Ok(Self::CaptureNextFrame),
            2 => Ok(Self::Live),
            _ => Err(Error(format!("invalid RenderGraph capture mode {v}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugScope {
    pub name: String,
    pub parent: Option<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugRpGroup {
    pub first_pass: u16,
    pub pass_count: u16,
    pub subpass_start: u16,
    pub subpass_count: u16,
    pub color_count: u8,
    pub has_depth: bool,
    pub lowered_from_subpass: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugSubpass {
    pub rp_group_id: u16,
    pub subpass_index: u16,
    pub first_pass: u16,
    pub pass_count: u16,
    pub input_attachment_count: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugPass {
    pub id: u16,
    pub name: String,
    pub scope_id: u16,
    pub exec_order: Option<u16>,
    pub kind: u8,
    pub queue: u8,
    pub is_culled: bool,
    pub flags: u32,
    pub rp_group_id: Option<u16>,
    pub subpass_index: u16,
    pub gpu_time_ms: Option<f32>,
    pub access_start: u16,
    pub access_count: u16,
    pub barrier_start: u16,
    pub barrier_count: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugResource {
    pub id: u16,
    pub name: String,
    pub format: String,
    pub mip_levels: u16,
    pub kind: u8,    // 0 = Texture, 1 = Buffer
    pub backing: u8, // 0 = Transient, 1 = External, 2 = Extracted
    pub is_culled: bool,
    pub memoryless_eligible: bool,
    pub is_memoryless: bool,
    pub samples: u8,
    pub width: u32,
    pub height: u32,
    pub depth_or_layers: u32,
    pub size_bytes: u64,
    pub deduced_usage: u32,
    pub first_use: Option<u16>,
    pub last_use: Option<u16>,
    pub pool_slot_id: Option<u16>,
    pub ping_pong_source: Option<u16>,
    pub pool_offset: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugAccess {
    pub pass_id: u16,
    pub resource_id: u16,
    pub state_flags: u32,
    pub mode: u8,
    pub is_attachment: bool,
    pub load_op: u8,  // 0=None, 1=Load, 2=Clear, 3=DontCare
    pub store_op: u8, // 0=None, 1=Store, 2=Discard
    pub load_opt_dont_care: bool,
    pub store_opt_discard: bool,
    pub aspect: u8,
    pub base_mip: u16,
    pub mip_count: u16,
    pub base_layer: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugBarrier {
    pub pass_id: Option<u16>, // None = Epilogue
    pub resource_id: u16,
    pub kind: u8, // 0=Transition, 1=Uav, 2=Aliasing
    pub aspect: u8,
    pub alias_prev_resource: Option<u16>,
    pub old_state: u32,
    pub new_state: u32,
    pub base_mip: u16,
    pub mip_count: u16,
    pub base_layer: u16,
    pub layer_count: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugEdge {
    pub from_pass: u16,
    pub to_pass: u16,
    pub resource_id: u16,
    pub dep_kind: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugPoolSlot {
    pub slot_id: u16,
    pub is_buffer: bool,
    pub is_memoryless: bool,
    pub desc_summary: String,
    pub capacity_bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RgDebugSnapshot {
    pub version: u16,
    pub native_subpasses: bool,
    pub transient_attachments: bool,
    pub framebuffer_fetch: bool,
    pub immediate_mode: bool,
    pub frame_index: u64,
    pub logical_memory_bytes: u64,
    pub physical_memory_bytes: u64,
    pub scopes: Vec<RgDebugScope>,
    pub rp_groups: Vec<RgDebugRpGroup>,
    pub subpasses: Vec<RgDebugSubpass>,
    pub passes: Vec<RgDebugPass>,
    pub resources: Vec<RgDebugResource>,
    pub accesses: Vec<RgDebugAccess>,
    pub barriers: Vec<RgDebugBarrier>,
    pub edges: Vec<RgDebugEdge>,
    pub pool_slots: Vec<RgDebugPoolSlot>,
}

struct StringInterner {
    strings: Vec<String>,
    lookup: HashMap<String, u16>,
}

impl StringInterner {
    fn new() -> Self {
        Self {
            strings: Vec::new(),
            lookup: HashMap::new(),
        }
    }

    fn intern(&mut self, value: &str) -> u16 {
        if let Some(&id) = self.lookup.get(value) {
            return id;
        }
        let id = self.strings.len() as u16;
        self.strings.push(value.to_owned());
        self.lookup.insert(value.to_owned(), id);
        id
    }
}

fn aspect_code(a: RgTextureAspect) -> u8 {
    match a {
        RgTextureAspect::All => 0,
        RgTextureAspect::Depth => 1,
        RgTextureAspect::Stencil => 2,
    }
}

fn mode_code(m: AccessMode) -> u8 {
    match m {
        AccessMode::Read => 0,
        AccessMode::Write => 1,
        AccessMode::ReadWrite => 2,
    }
}

fn queue_code(q: QueueType) -> u8 {
    match q {
        QueueType::Graphics => 0,
        QueueType::Compute => 1,
        QueueType::Copy => 2,
    }
}

fn load_op_code<T>(op: Option<gpu::LoadOp<T>>) -> u8 {
    match op {
        None => 0,
        Some(gpu::LoadOp::Load) => 1,
        Some(gpu::LoadOp::Clear(_)) => 2,
        Some(gpu::LoadOp::DontCare) => 3,
    }
}

fn store_op_code(op: Option<gpu::StoreOp>) -> u8 {
    match op {
        None => 0,
        Some(gpu::StoreOp::Store) => 1,
        Some(gpu::StoreOp::Discard) => 2,
    }
}

impl RgDebugSnapshot {
    pub(crate) fn capture_from_graph<Env>(
        graph: &RenderGraph<'_, Env>,
        caps: &gpu::Capabilities,
        logical_memory_bytes: u64,
        physical_memory_bytes: u64,
    ) -> Self {
        let tex_count = graph.cache.textures.len() as u16;
        let map_res = |r: ResourceRef| -> u16 {
            match r {
                ResourceRef::Texture(t) => t,
                ResourceRef::Buffer(b) => tex_count + b,
            }
        };

        let scopes = graph
            .cache
            .scopes
            .iter()
            .map(|s| RgDebugScope {
                name: s.name.clone(),
                parent: s.parent,
            })
            .collect();

        let rp_groups = graph
            .cache
            .rp_groups
            .iter()
            .map(|g| RgDebugRpGroup {
                first_pass: g.first_pass as u16,
                pass_count: g.pass_count as u16,
                subpass_start: g.subpasses.start as u16,
                subpass_count: (g.subpasses.end - g.subpasses.start) as u16,
                color_count: (g.color_targets.end - g.color_targets.start) as u8,
                has_depth: g.depth_target.is_some(),
                lowered_from_subpass: g.lowered_from_subpass,
            })
            .collect();

        let subpasses = graph
            .cache
            .subpasses
            .iter()
            .map(|sp| RgDebugSubpass {
                rp_group_id: sp.rp_group_id as u16,
                subpass_index: sp.subpass_index,
                first_pass: sp.first_pass as u16,
                pass_count: sp.pass_count as u16,
                input_attachment_count: sp.input_attachment_count,
            })
            .collect();

        // Compact accesses per pass in pass id order so pass.access_start/count are contiguous.
        let mut accesses = Vec::new();
        let mut barriers = Vec::new();
        let mut passes = Vec::with_capacity(graph.passes.len());

        // Pre-group barriers by pass_id so each pass has a contiguous barrier range.
        let mut barriers_by_pass: Vec<Vec<usize>> = vec![Vec::new(); graph.passes.len()];
        for (bi, b) in graph.cache.barriers.iter().enumerate() {
            if let Some(bucket) = barriers_by_pass.get_mut(b.pass_id as usize) {
                bucket.push(bi);
            }
        }

        for p in &graph.passes {
            let access_start = accesses.len() as u16;
            for acc in &graph.cache.accesses[p.accesses.start as usize..p.accesses.end as usize] {
                let load_op = if acc.attachment_color_load.is_some() {
                    load_op_code(acc.attachment_color_load)
                } else {
                    load_op_code(acc.attachment_depth_load)
                };
                accesses.push(RgDebugAccess {
                    pass_id: p.id,
                    resource_id: map_res(acc.resource),
                    state_flags: acc.required_state.bits(),
                    mode: mode_code(acc.mode),
                    is_attachment: acc.is_attachment,
                    load_op,
                    store_op: store_op_code(acc.attachment_store),
                    load_opt_dont_care: acc.load_opt_dont_care,
                    store_opt_discard: acc.store_opt_discard,
                    aspect: aspect_code(acc.subresource.aspect),
                    base_mip: acc.subresource.base_mip,
                    mip_count: acc.subresource.mip_count,
                    base_layer: acc.subresource.base_layer,
                });
            }
            let access_count = (accesses.len() as u16) - access_start;

            let barrier_start = barriers.len() as u16;
            for &bi in &barriers_by_pass[p.id as usize] {
                let b = &graph.cache.barriers[bi];
                barriers.push(RgDebugBarrier {
                    pass_id: Some(b.pass_id),
                    resource_id: map_res(b.resource),
                    kind: b.kind as u8,
                    aspect: aspect_code(b.subresource.aspect),
                    alias_prev_resource: b.alias_prev_resource.map(map_res),
                    old_state: b.old_state.bits(),
                    new_state: b.new_state.bits(),
                    base_mip: b.subresource.base_mip,
                    mip_count: b.subresource.mip_count,
                    base_layer: b.subresource.base_layer,
                    layer_count: b.subresource.layer_count,
                });
            }
            let barrier_count = (barriers.len() as u16) - barrier_start;

            passes.push(RgDebugPass {
                id: p.id,
                name: p.name.clone(),
                scope_id: p.scope_id,
                exec_order: (!p.is_culled).then_some(p.exec_order as u16),
                kind: p.kind.kind_code(),
                queue: queue_code(p.queue),
                is_culled: p.is_culled,
                flags: p.flags.bits(),
                rp_group_id: p.rp_group_id.map(|g| g as u16),
                subpass_index: p.subpass_index,
                gpu_time_ms: p.gpu_time_ms,
                access_start,
                access_count,
                barrier_start,
                barrier_count,
            });
        }

        // Append epilogue barriers with pass_id = None.
        for b in &graph.cache.epilogue_barriers {
            barriers.push(RgDebugBarrier {
                pass_id: None,
                resource_id: map_res(b.resource),
                kind: b.kind as u8,
                aspect: aspect_code(b.subresource.aspect),
                alias_prev_resource: b.alias_prev_resource.map(map_res),
                old_state: b.old_state.bits(),
                new_state: b.new_state.bits(),
                base_mip: b.subresource.base_mip,
                mip_count: b.subresource.mip_count,
                base_layer: b.subresource.base_layer,
                layer_count: b.subresource.layer_count,
            });
        }

        let mut resources = Vec::with_capacity(graph.cache.textures.len() + graph.cache.buffers.len());
        for (i, t) in graph.cache.textures.iter().enumerate() {
            let desc = t.desc();
            let backing = match t.backing {
                TextureBacking::Transient { .. } => 0,
                TextureBacking::External { .. } => 1,
                TextureBacking::Extracted { .. } => 2,
            };
            let has_lifetime = t.first_use_pass != u32::MAX;
            resources.push(RgDebugResource {
                id: i as u16,
                name: t.name.clone(),
                format: format!("{:?}", desc.format),
                mip_levels: desc.mip_levels as u16,
                kind: 0,
                backing,
                is_culled: t.is_culled,
                memoryless_eligible: t.memoryless_eligible,
                is_memoryless: t.is_memoryless,
                samples: desc.samples as u8,
                width: desc.size[0],
                height: desc.size[1],
                depth_or_layers: desc.size[2],
                size_bytes: desc.estimated_bytes(),
                deduced_usage: t.deduced_usage().bits(),
                first_use: has_lifetime.then_some(t.first_use_pass as u16),
                last_use: has_lifetime.then_some(t.last_use_pass as u16),
                pool_slot_id: t.pool_slot_id.map(|s| s as u16),
                ping_pong_source: t.ping_pong_source,
                pool_offset: 0,
            });
        }
        for (i, b) in graph.cache.buffers.iter().enumerate() {
            let backing = match b.backing {
                BufferBacking::Transient { .. } => 0,
                BufferBacking::External { .. } => 1,
                BufferBacking::Extracted { .. } => 2,
            };
            let has_lifetime = b.first_use_pass != u32::MAX;
            resources.push(RgDebugResource {
                id: tex_count + i as u16,
                name: b.name.clone(),
                format: "Buffer".into(),
                mip_levels: 1,
                kind: 1,
                backing,
                is_culled: b.is_culled,
                memoryless_eligible: false,
                is_memoryless: false,
                samples: 1,
                width: b.size().min(u32::MAX as u64) as u32,
                height: 1,
                depth_or_layers: 1,
                size_bytes: b.size(),
                deduced_usage: b.deduced_usage().bits(),
                first_use: has_lifetime.then_some(b.first_use_pass as u16),
                last_use: has_lifetime.then_some(b.last_use_pass as u16),
                pool_slot_id: b.pool_slot_id.map(|s| s as u16),
                ping_pong_source: None,
                pool_offset: b.pool_offset.min(u32::MAX as u64) as u32,
            });
        }

        let edges = graph
            .cache
            .edges
            .iter()
            .map(|e| RgDebugEdge {
                from_pass: e.from_pass,
                to_pass: e.to_pass,
                resource_id: map_res(e.resource),
                dep_kind: e.kind as u8,
            })
            .collect();

        let pool_slots = graph
            .cache
            .allocator
            .debug_slot_records()
            .iter()
            .map(|s| RgDebugPoolSlot {
                slot_id: s.slot_id as u16,
                is_buffer: s.is_buffer,
                is_memoryless: s.is_memoryless,
                desc_summary: s.desc_summary.clone(),
                capacity_bytes: s.capacity_bytes,
            })
            .collect();

        Self {
            version: SNAPSHOT_VERSION,
            native_subpasses: caps.native_subpasses,
            transient_attachments: caps.transient_attachments,
            framebuffer_fetch: caps.framebuffer_fetch,
            immediate_mode: graph.cache.immediate_mode,
            frame_index: graph.cache.frame_index,
            logical_memory_bytes,
            physical_memory_bytes,
            scopes,
            rp_groups,
            subpasses,
            passes,
            resources,
            accesses,
            barriers,
            edges,
            pool_slots,
        }
    }

    /// Encodes this snapshot into the compact little-endian `FLXRG001` binary format.
    pub fn encode_binary(&self) -> Vec<u8> {
        let mut intern = StringInterner::new();
        let scope_names: Vec<u16> = self.scopes.iter().map(|s| intern.intern(&s.name)).collect();
        let pass_names: Vec<u16> = self.passes.iter().map(|p| intern.intern(&p.name)).collect();
        let res_names: Vec<(u16, u16)> = self
            .resources
            .iter()
            .map(|r| (intern.intern(&r.name), intern.intern(&r.format)))
            .collect();
        let slot_descs: Vec<u16> = self
            .pool_slots
            .iter()
            .map(|s| intern.intern(&s.desc_summary))
            .collect();

        let mut flags = 0_u16;
        if self.native_subpasses {
            flags |= 1 << 0;
        }
        if self.transient_attachments {
            flags |= 1 << 1;
        }
        if self.framebuffer_fetch {
            flags |= 1 << 2;
        }
        if self.immediate_mode {
            flags |= 1 << 3;
        }

        let mut w = Writer::default();
        // Header (exact 56 bytes, 8-byte aligned)
        w.bytes(&SNAPSHOT_MAGIC);
        w.u16(self.version);
        w.u16(flags);
        w.u64(self.frame_index);
        w.u64(self.logical_memory_bytes);
        w.u64(self.physical_memory_bytes);
        w.u16(intern.strings.len() as u16);
        w.u16(self.scopes.len() as u16);
        w.u16(self.passes.len() as u16);
        w.u16(self.rp_groups.len() as u16);
        w.u16(self.subpasses.len() as u16);
        w.u16(self.resources.len() as u16);
        w.u16(self.accesses.len() as u16);
        w.u16(self.barriers.len() as u16);
        w.u16(self.edges.len() as u16);
        w.u16(self.pool_slots.len() as u16);
        debug_assert_eq!(w.0.len(), SNAPSHOT_HEADER_BYTES);

        // Section 1: String Table
        for s in &intern.strings {
            let bytes = s.as_bytes();
            w.u16(bytes.len() as u16);
            w.bytes(bytes);
        }

        // Section 2: Scopes (4 B each)
        for (scope, &name_id) in self.scopes.iter().zip(&scope_names) {
            w.u16(name_id);
            w.u16(scope.parent.unwrap_or(NONE_U16));
        }

        // Section 3: RpGroups (12 B each)
        for g in &self.rp_groups {
            w.u16(g.first_pass);
            w.u16(g.pass_count);
            w.u16(g.subpass_start);
            w.u16(g.subpass_count);
            w.u8(g.color_count);
            w.u8(u8::from(g.has_depth));
            w.u8(u8::from(g.lowered_from_subpass));
            w.u8(0);
        }

        // Section 4: Subpasses (10 B each)
        for sp in &self.subpasses {
            w.u16(sp.rp_group_id);
            w.u16(sp.subpass_index);
            w.u16(sp.first_pass);
            w.u16(sp.pass_count);
            w.u16(sp.input_attachment_count);
        }

        // Section 5: Passes (32 B each)
        for (p, &name_id) in self.passes.iter().zip(&pass_names) {
            w.u16(p.id);
            w.u16(name_id);
            w.u16(p.scope_id);
            w.u16(p.exec_order.unwrap_or(NONE_U16));
            w.u8(p.kind);
            w.u8(p.queue);
            w.u8(u8::from(p.is_culled));
            w.u8(0);
            w.u32(p.flags);
            w.u16(p.rp_group_id.unwrap_or(NONE_U16));
            w.u16(p.subpass_index);
            w.u32(p.gpu_time_ms.unwrap_or(f32::NAN).to_bits());
            w.u16(p.access_start);
            w.u16(p.access_count);
            w.u16(p.barrier_start);
            w.u16(p.barrier_count);
        }

        // Section 6: Resources (48 B each)
        for (r, &(name_id, format_id)) in self.resources.iter().zip(&res_names) {
            let mut rflags = 0_u8;
            if r.is_culled {
                rflags |= 1 << 0;
            }
            if r.memoryless_eligible {
                rflags |= 1 << 1;
            }
            if r.is_memoryless {
                rflags |= 1 << 2;
            }
            w.u16(r.id);
            w.u16(name_id);
            w.u16(format_id);
            w.u16(r.mip_levels);
            w.u8(r.kind);
            w.u8(r.backing);
            w.u8(rflags);
            w.u8(r.samples);
            w.u32(r.width);
            w.u32(r.height);
            w.u32(r.depth_or_layers);
            w.u64(r.size_bytes);
            w.u32(r.deduced_usage);
            w.u16(r.first_use.unwrap_or(NONE_U16));
            w.u16(r.last_use.unwrap_or(NONE_U16));
            w.u16(r.pool_slot_id.unwrap_or(NONE_U16));
            w.u16(r.ping_pong_source.unwrap_or(NONE_U16));
            w.u32(r.pool_offset);
        }

        // Section 7: Accesses (20 B each)
        for a in &self.accesses {
            let mut opt_flags = 0_u8;
            if a.load_opt_dont_care {
                opt_flags |= 1 << 0;
            }
            if a.store_opt_discard {
                opt_flags |= 1 << 1;
            }
            w.u16(a.pass_id);
            w.u16(a.resource_id);
            w.u32(a.state_flags);
            w.u8(a.mode);
            w.u8(u8::from(a.is_attachment));
            w.u8(a.load_op);
            w.u8(a.store_op);
            w.u8(opt_flags);
            w.u8(a.aspect);
            w.u16(a.base_mip);
            w.u16(a.mip_count);
            w.u16(a.base_layer);
        }

        // Section 8: Barriers (24 B each)
        for b in &self.barriers {
            w.u16(b.pass_id.unwrap_or(NONE_U16));
            w.u16(b.resource_id);
            w.u8(b.kind);
            w.u8(b.aspect);
            w.u16(b.alias_prev_resource.unwrap_or(NONE_U16));
            w.u32(b.old_state);
            w.u32(b.new_state);
            w.u16(b.base_mip);
            w.u16(b.mip_count);
            w.u16(b.base_layer);
            w.u16(b.layer_count);
        }

        // Section 9: Edges (8 B each)
        for e in &self.edges {
            w.u16(e.from_pass);
            w.u16(e.to_pass);
            w.u16(e.resource_id);
            w.u8(e.dep_kind);
            w.u8(0);
        }

        // Section 10: PoolSlots (16 B each)
        for (s, &desc_id) in self.pool_slots.iter().zip(&slot_descs) {
            w.u16(s.slot_id);
            w.u8(u8::from(s.is_buffer));
            w.u8(u8::from(s.is_memoryless));
            w.u16(desc_id);
            w.u16(0);
            w.u64(s.capacity_bytes);
        }

        w.0
    }

    pub fn decode_binary(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() >= SNAPSHOT_HEADER_BYTES,
            "FLXRG001 snapshot truncated before header",
        )?;
        let mut r = Reader::new(bytes);
        let magic: [u8; 8] = r.fixed()?;
        ensure(magic == SNAPSHOT_MAGIC, "invalid FLXRG001 snapshot magic")?;
        let version = r.u16()?;
        ensure(
            version == SNAPSHOT_VERSION,
            &format!("unsupported FLXRG001 snapshot version {version}"),
        )?;
        let flags = r.u16()?;
        let frame_index = r.u64()?;
        let logical_memory_bytes = r.u64()?;
        let physical_memory_bytes = r.u64()?;
        let string_count = usize::from(r.u16()?);
        let scope_count = usize::from(r.u16()?);
        let pass_count = usize::from(r.u16()?);
        let rp_group_count = usize::from(r.u16()?);
        let subpass_count = usize::from(r.u16()?);
        let resource_count = usize::from(r.u16()?);
        let access_count = usize::from(r.u16()?);
        let barrier_count = usize::from(r.u16()?);
        let edge_count = usize::from(r.u16()?);
        let pool_slot_count = usize::from(r.u16()?);

        let mut strings = Vec::with_capacity(string_count);
        for _ in 0..string_count {
            let len = usize::from(r.u16()?);
            let s = String::from_utf8(r.bytes(len)?.to_vec())
                .map_err(|_| Error("invalid UTF-8 in FLXRG001 string table".into()))?;
            strings.push(s);
        }
        let str_at = |id: u16| -> Result<String> {
            strings
                .get(usize::from(id))
                .cloned()
                .ok_or_else(|| Error(format!("FLXRG001 string id {id} out of range")))
        };
        let opt_u16 = |v: u16| (v != NONE_U16).then_some(v);

        let mut scopes = Vec::with_capacity(scope_count);
        for _ in 0..scope_count {
            let name = str_at(r.u16()?)?;
            let parent = opt_u16(r.u16()?);
            scopes.push(RgDebugScope { name, parent });
        }

        let mut rp_groups = Vec::with_capacity(rp_group_count);
        for _ in 0..rp_group_count {
            let first_pass = r.u16()?;
            let pass_count = r.u16()?;
            let subpass_start = r.u16()?;
            let subpass_count = r.u16()?;
            let color_count = r.u8()?;
            let has_depth = r.bool()?;
            let lowered_from_subpass = r.bool()?;
            let _pad = r.u8()?;
            rp_groups.push(RgDebugRpGroup {
                first_pass,
                pass_count,
                subpass_start,
                subpass_count,
                color_count,
                has_depth,
                lowered_from_subpass,
            });
        }

        let mut subpasses = Vec::with_capacity(subpass_count);
        for _ in 0..subpass_count {
            subpasses.push(RgDebugSubpass {
                rp_group_id: r.u16()?,
                subpass_index: r.u16()?,
                first_pass: r.u16()?,
                pass_count: r.u16()?,
                input_attachment_count: r.u16()?,
            });
        }

        let mut passes = Vec::with_capacity(pass_count);
        for _ in 0..pass_count {
            let id = r.u16()?;
            let name = str_at(r.u16()?)?;
            let scope_id = r.u16()?;
            let exec_order = opt_u16(r.u16()?);
            let kind = r.u8()?;
            let queue = r.u8()?;
            let is_culled = r.bool()?;
            let _pad = r.u8()?;
            let pflags = r.u32()?;
            let rp_group_id = opt_u16(r.u16()?);
            let subpass_index = r.u16()?;
            let gpu_time_raw = f32::from_bits(r.u32()?);
            let gpu_time_ms = gpu_time_raw.is_finite().then_some(gpu_time_raw);
            let access_start = r.u16()?;
            let access_count = r.u16()?;
            let barrier_start = r.u16()?;
            let barrier_count = r.u16()?;
            passes.push(RgDebugPass {
                id,
                name,
                scope_id,
                exec_order,
                kind,
                queue,
                is_culled,
                flags: pflags,
                rp_group_id,
                subpass_index,
                gpu_time_ms,
                access_start,
                access_count,
                barrier_start,
                barrier_count,
            });
        }

        let mut resources = Vec::with_capacity(resource_count);
        for _ in 0..resource_count {
            let id = r.u16()?;
            let name = str_at(r.u16()?)?;
            let format = str_at(r.u16()?)?;
            let mip_levels = r.u16()?;
            let kind = r.u8()?;
            let backing = r.u8()?;
            let rflags = r.u8()?;
            let samples = r.u8()?;
            let width = r.u32()?;
            let height = r.u32()?;
            let depth_or_layers = r.u32()?;
            let size_bytes = r.u64()?;
            let deduced_usage = r.u32()?;
            let first_use = opt_u16(r.u16()?);
            let last_use = opt_u16(r.u16()?);
            let pool_slot_id = opt_u16(r.u16()?);
            let ping_pong_source = opt_u16(r.u16()?);
            let pool_offset = r.u32()?;
            resources.push(RgDebugResource {
                id,
                name,
                format,
                mip_levels,
                kind,
                backing,
                is_culled: (rflags & (1 << 0)) != 0,
                memoryless_eligible: (rflags & (1 << 1)) != 0,
                is_memoryless: (rflags & (1 << 2)) != 0,
                samples,
                width,
                height,
                depth_or_layers,
                size_bytes,
                deduced_usage,
                first_use,
                last_use,
                pool_slot_id,
                ping_pong_source,
                pool_offset,
            });
        }

        let mut accesses = Vec::with_capacity(access_count);
        for _ in 0..access_count {
            let pass_id = r.u16()?;
            let resource_id = r.u16()?;
            let state_flags = r.u32()?;
            let mode = r.u8()?;
            let is_attachment = r.bool()?;
            let load_op = r.u8()?;
            let store_op = r.u8()?;
            let opt_flags = r.u8()?;
            let aspect = r.u8()?;
            let base_mip = r.u16()?;
            let mip_count = r.u16()?;
            let base_layer = r.u16()?;
            accesses.push(RgDebugAccess {
                pass_id,
                resource_id,
                state_flags,
                mode,
                is_attachment,
                load_op,
                store_op,
                load_opt_dont_care: (opt_flags & (1 << 0)) != 0,
                store_opt_discard: (opt_flags & (1 << 1)) != 0,
                aspect,
                base_mip,
                mip_count,
                base_layer,
            });
        }

        let mut barriers = Vec::with_capacity(barrier_count);
        for _ in 0..barrier_count {
            barriers.push(RgDebugBarrier {
                pass_id: opt_u16(r.u16()?),
                resource_id: r.u16()?,
                kind: r.u8()?,
                aspect: r.u8()?,
                alias_prev_resource: opt_u16(r.u16()?),
                old_state: r.u32()?,
                new_state: r.u32()?,
                base_mip: r.u16()?,
                mip_count: r.u16()?,
                base_layer: r.u16()?,
                layer_count: r.u16()?,
            });
        }

        let mut edges = Vec::with_capacity(edge_count);
        for _ in 0..edge_count {
            let from_pass = r.u16()?;
            let to_pass = r.u16()?;
            let resource_id = r.u16()?;
            let dep_kind = r.u8()?;
            let _pad = r.u8()?;
            edges.push(RgDebugEdge {
                from_pass,
                to_pass,
                resource_id,
                dep_kind,
            });
        }

        let mut pool_slots = Vec::with_capacity(pool_slot_count);
        for _ in 0..pool_slot_count {
            let slot_id = r.u16()?;
            let is_buffer = r.bool()?;
            let is_memoryless = r.bool()?;
            let desc_summary = str_at(r.u16()?)?;
            let _pad = r.u16()?;
            let capacity_bytes = r.u64()?;
            pool_slots.push(RgDebugPoolSlot {
                slot_id,
                is_buffer,
                is_memoryless,
                desc_summary,
                capacity_bytes,
            });
        }

        r.done()?;
        Ok(Self {
            version,
            native_subpasses: (flags & (1 << 0)) != 0,
            transient_attachments: (flags & (1 << 1)) != 0,
            framebuffer_fetch: (flags & (1 << 2)) != 0,
            immediate_mode: (flags & (1 << 3)) != 0,
            frame_index,
            logical_memory_bytes,
            physical_memory_bytes,
            scopes,
            rp_groups,
            subpasses,
            passes,
            resources,
            accesses,
            barriers,
            edges,
            pool_slots,
        })
    }
}
