use crate::foundation::{Error, Result, ensure};
use crate::foundation::binary::{Reader, Writer};

pub const CHUNK_MAGIC: [u8; 8] = *b"FLXPF001";
pub const FOOTER_MAGIC: [u8; 8] = *b"FLXPFIDX";
pub const PROTOCOL_VERSION: u16 = 1;
pub const CHUNK_HEADER_BYTES: usize = 56;
pub const FILE_FOOTER_BYTES: usize = 24;
pub const INDEX_ENTRY_BYTES: usize = 56;
pub const HUD_BINARY_BYTES: usize = 80;
pub const NO_FRAME: u64 = u64::MAX;

/// Sentinel embedded ONLY when `feature = "profiler"` is compiled in.
pub const PROFILER_RUNTIME_SENTINEL: &str = "FALX_PROFILER_RUNTIME_V1";

pub const CHUNK_KIND_SESSION_HEADER: u16 = 1;
pub const CHUNK_KIND_METADATA_DELTA: u16 = 2;
pub const CHUNK_KIND_EVENT_BATCH: u16 = 3;
pub const CHUNK_KIND_SESSION_END: u16 = 4;
pub const CHUNK_KIND_FILE_INDEX: u16 = 5;
pub const CHUNK_KIND_EXTENSION_BASE: u16 = 0x8000;

pub const CHUNK_FLAG_HAS_DROPPED_GAP: u32 = 1 << 0;
pub const CHUNK_FLAG_GPU_UNAPPROX_CALIBRATED: u32 = 1 << 1;
pub const CHUNK_FLAG_DICT_SNAPSHOT: u32 = 1 << 2;
pub const CHUNK_FLAG_PARTIAL_OR_TRUNCATED: u32 = 1 << 3;

pub const CAP_GPU_TIMESTAMPS: u32 = 1 << 0;
pub const CAP_GPU_CLOCK_CALIBRATED: u32 = 1 << 1;
pub const CAP_MULTI_THREAD_CPU: u32 = 1 << 2;
pub const CAP_REMOTE_CAPABLE: u32 = 1 << 3;

pub const SCOPE_FLAG_INCOMPLETE: u32 = 1 << 0;
pub const SCOPE_FLAG_CROSS_FRAME: u32 = 1 << 1;

pub const GPU_SCOPE_FLAG_MERGED_GROUP: u8 = 1 << 0;
pub const GPU_SCOPE_FLAG_DERIVED_SPAN: u8 = 1 << 1;
pub const GPU_SCOPE_FLAG_APPROX_CLOCK: u8 = 1 << 2;
pub const GPU_SCOPE_FLAG_TIMING_MISSING: u8 = 1 << 3;

pub const COUNTER_SEMANTIC_ADD: u8 = 1 << 0;
pub const COUNTER_SEMANTIC_RESET_PER_FRAME: u8 = 1 << 1;

pub const COUNTER_SAMPLE_MISSING: u16 = 1 << 0;
pub const COUNTER_SAMPLE_ADD_DELTA: u16 = 1 << 1;

pub const FRAME_FLAG_HAS_GPU: u32 = 1 << 0;
pub const FRAME_FLAG_GPU_APPROX_ALIGNED: u32 = 1 << 1;
pub const FRAME_FLAG_GPU_MISSING: u32 = 1 << 2;

pub const HUD_FLAG_VALID: u32 = 1 << 0;
pub const HUD_FLAG_GPU_SUPPORTED: u32 = 1 << 1;
pub const HUD_FLAG_GPU_READY: u32 = 1 << 2;
pub const HUD_FLAG_GPU_PENDING: u32 = 1 << 3;
pub const HUD_FLAG_GPU_CALIBRATED: u32 = 1 << 4;
pub const HUD_FLAG_DETAILED_ACTIVE: u32 = 1 << 5;

const MAX_STRING_BYTES: usize = 64 * 1024;
const MAX_ARRAY_LEN: usize = 1_000_000;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum PlatformKind {
    #[default]
    Unknown = 0,
    WebEditor = 1,
    WebPlayer = 2,
    WindowsDx12 = 3,
    WindowsVulkan = 4,
    AndroidVulkan = 5,
}

impl PlatformKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::WebEditor),
            2 => Ok(Self::WebPlayer),
            3 => Ok(Self::WindowsDx12),
            4 => Ok(Self::WindowsVulkan),
            5 => Ok(Self::AndroidVulkan),
            _ => Err(Error(format!("unknown profiler platform {v}"))),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum TrackKind {
    #[default]
    CpuThread = 0,
    GpuQueue = 1,
    Counter = 2,
    MarkerLane = 3,
}

impl TrackKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::CpuThread),
            1 => Ok(Self::GpuQueue),
            2 => Ok(Self::Counter),
            3 => Ok(Self::MarkerLane),
            _ => Err(Error(format!("unknown profiler track kind {v}"))),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum GpuWorkKind {
    #[default]
    Graphics = 0,
    Compute = 1,
    Copy = 2,
}

impl GpuWorkKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Graphics),
            1 => Ok(Self::Compute),
            2 => Ok(Self::Copy),
            _ => Err(Error(format!("unknown profiler gpu work kind {v}"))),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum SessionEndReason {
    #[default]
    Stopped = 0,
    Disconnected = 1,
    DeviceLost = 2,
    Unmounted = 3,
}

impl SessionEndReason {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Stopped),
            1 => Ok(Self::Disconnected),
            2 => Ok(Self::DeviceLost),
            3 => Ok(Self::Unmounted),
            _ => Err(Error(format!("unknown profiler session end reason {v}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkHeader {
    pub version: u16,
    pub chunk_kind: u16,
    pub flags: u32,
    pub session_id: u64,
    pub seq: u64,
    pub min_time_ns: u64,
    pub max_time_ns: u64,
    pub payload_len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringDef {
    pub id: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDef {
    pub id: u16,
    pub flags: u16,
    pub color_rgba: u32,
    pub name_str: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackDef {
    pub id: u32,
    pub module_id: u16,
    pub kind: TrackKind,
    pub counter_flags: u8,
    pub color_rgba: u32,
    pub name_str: u32,
    pub unit_str: u32,
    pub group_str: u32,
    pub native_id: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetadataDelta {
    pub strings: Vec<StringDef>,
    pub modules: Vec<ModuleDef>,
    pub tracks: Vec<TrackDef>,
}

impl MetadataDelta {
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty() && self.modules.is_empty() && self.tracks.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHeaderPayload {
    pub platform: PlatformKind,
    pub gpu_clock_calibrated: bool,
    pub capabilities: u32,
    pub clock_origin_ns: u64,
    pub clock_freq_hz: u64,
    pub target_name: String,
    pub adapter_name: String,
    pub sentinel: String,
    pub metadata: MetadataDelta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuScopeRecord {
    pub track_id: u32,
    pub module_id: u16,
    pub depth: u16,
    pub name_str: u32,
    pub flags: u32,
    pub frame_id: u64,
    pub start_ns: u64,
    pub end_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuScopeRecord {
    pub track_id: u32,
    pub module_id: u16,
    pub work_kind: GpuWorkKind,
    pub flags: u8,
    pub name_str: u32,
    pub group_str: u32,
    pub frame_id: u64,
    pub submission_id: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub member_pass_strs: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CounterSampleRecord {
    pub track_id: u32,
    pub module_id: u16,
    pub sample_flags: u16,
    pub frame_id: u64,
    pub time_ns: u64,
    pub value: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerRecord {
    pub track_id: u32,
    pub module_id: u16,
    pub name_str: u32,
    pub frame_id: u64,
    pub time_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameRecord {
    pub frame_id: u64,
    pub start_ns: u64,
    pub end_ns: u64,
    pub cpu_ns: u64,
    pub gpu_start_ns: u64,
    pub gpu_end_ns: u64,
    pub submission_id: u64,
    pub flags: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventBatchPayload {
    pub dropped_batches: u64,
    pub dropped_events: u64,
    pub gap_start_ns: u64,
    pub gap_end_ns: u64,
    pub cpu_scopes: Vec<CpuScopeRecord>,
    pub gpu_scopes: Vec<GpuScopeRecord>,
    pub counters: Vec<CounterSampleRecord>,
    pub markers: Vec<MarkerRecord>,
    pub frames: Vec<FrameRecord>,
}

impl EventBatchPayload {
    pub fn is_empty(&self) -> bool {
        self.cpu_scopes.is_empty()
            && self.gpu_scopes.is_empty()
            && self.counters.is_empty()
            && self.markers.is_empty()
            && self.frames.is_empty()
            && self.dropped_batches == 0
            && self.dropped_events == 0
    }

    pub fn time_bounds(&self) -> (u64, u64) {
        let mut min_t = u64::MAX;
        let mut max_t = 0_u64;
        let mut observe = |a: u64, b: u64| {
            min_t = min_t.min(a);
            max_t = max_t.max(b);
        };
        for s in &self.cpu_scopes {
            observe(s.start_ns, s.end_ns);
        }
        for s in &self.gpu_scopes {
            if (s.flags & GPU_SCOPE_FLAG_TIMING_MISSING) == 0 {
                observe(s.start_ns, s.end_ns);
            }
        }
        for c in &self.counters {
            observe(c.time_ns, c.time_ns);
        }
        for m in &self.markers {
            observe(m.time_ns, m.time_ns);
        }
        for f in &self.frames {
            observe(f.start_ns, f.end_ns);
        }
        if self.dropped_batches > 0 && self.gap_end_ns >= self.gap_start_ns && self.gap_end_ns > 0 {
            observe(self.gap_start_ns, self.gap_end_ns);
        }
        (min_t, max_t)
    }

    pub fn frame_bounds(&self) -> (u64, u64) {
        let mut min_f = u64::MAX;
        let mut max_f = 0_u64;
        let mut observe = |fid: u64| {
            if fid != NO_FRAME {
                min_f = min_f.min(fid);
                max_f = max_f.max(fid);
            }
        };
        for s in &self.cpu_scopes {
            observe(s.frame_id);
        }
        for s in &self.gpu_scopes {
            observe(s.frame_id);
        }
        for c in &self.counters {
            observe(c.frame_id);
        }
        for m in &self.markers {
            observe(m.frame_id);
        }
        for f in &self.frames {
            observe(f.frame_id);
        }
        (min_f, max_f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEndPayload {
    pub reason: SessionEndReason,
    pub total_frames: u64,
    pub total_dropped_batches: u64,
    pub total_dropped_events: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIndexEntry {
    pub offset: u64,
    pub length: u32,
    pub chunk_kind: u16,
    pub flags: u16,
    pub seq: u64,
    pub min_time_ns: u64,
    pub max_time_ns: u64,
    pub frame_min: u64,
    pub frame_max: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileIndexPayload {
    pub dict_chunk_offset: u64,
    pub dict_chunk_len: u32,
    pub entries: Vec<FileIndexEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProfilerChunkPayload {
    SessionHeader(SessionHeaderPayload),
    MetadataDelta(MetadataDelta),
    EventBatch(EventBatchPayload),
    SessionEnd(SessionEndPayload),
    FileIndex(FileIndexPayload),
    Extension { kind: u16, bytes: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedChunk {
    pub header: ChunkHeader,
    pub payload: ProfilerChunkPayload,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedFile {
    pub chunks: Vec<DecodedChunk>,
    pub index: Option<FileIndexPayload>,
    pub truncated: bool,
    pub truncated_at_offset: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HudFrameStats {
    pub flags: u32,
    pub frame_id: u64,
    pub frame_ms: f32,
    pub cpu_ms: f32,
    pub game_ms: f32,
    pub render_ms: f32,
    pub rhi_ms: f32,
    pub gpu_ms: Option<f32>,
    pub draw_calls: u32,
    pub dispatches: u32,
    pub render_passes: u32,
    pub gpu_covered_passes: u32,
    pub gpu_total_passes: u32,
    pub triangles: u64,
    pub gpu_frame_id: u64,
}

impl HudFrameStats {
    pub fn encode_binary(&self) -> [u8; HUD_BINARY_BYTES] {
        let mut w = Writer(Vec::with_capacity(HUD_BINARY_BYTES));
        w.u32(u32::from(PROTOCOL_VERSION));
        w.u32(self.flags);
        w.u64(self.frame_id);
        w.f32(self.frame_ms);
        w.f32(self.cpu_ms);
        w.f32(self.game_ms);
        w.f32(self.render_ms);
        w.f32(self.rhi_ms);
        w.u32(self.gpu_ms.unwrap_or(f32::NAN).to_bits());
        w.u32(self.draw_calls);
        w.u32(self.dispatches);
        w.u32(self.render_passes);
        w.u32(self.gpu_covered_passes);
        w.u32(self.gpu_total_passes);
        w.u32(0);
        w.u64(self.triangles);
        w.u64(self.gpu_frame_id);
        debug_assert_eq!(w.0.len(), HUD_BINARY_BYTES);
        w.0.try_into().expect("HUD binary length matches")
    }

    pub fn decode_binary(bytes: &[u8]) -> Result<Self> {
        ensure(bytes.len() == HUD_BINARY_BYTES, "invalid HUD stats length")?;
        let mut r = Reader::new(bytes);
        let version = r.u32()?;
        ensure(version == u32::from(PROTOCOL_VERSION), "unsupported HUD stats version")?;
        let flags = r.u32()?;
        let frame_id = r.u64()?;
        let frame_ms = f32::from_bits(r.u32()?);
        let cpu_ms = f32::from_bits(r.u32()?);
        let game_ms = f32::from_bits(r.u32()?);
        let render_ms = f32::from_bits(r.u32()?);
        let rhi_ms = f32::from_bits(r.u32()?);
        let gpu_raw = f32::from_bits(r.u32()?);
        let gpu_ms = gpu_raw.is_finite().then_some(gpu_raw);
        let draw_calls = r.u32()?;
        let dispatches = r.u32()?;
        let render_passes = r.u32()?;
        let gpu_covered_passes = r.u32()?;
        let gpu_total_passes = r.u32()?;
        let _reserved = r.u32()?;
        let triangles = r.u64()?;
        let gpu_frame_id = r.u64()?;
        r.done()?;
        Ok(Self {
            flags,
            frame_id,
            frame_ms,
            cpu_ms,
            game_ms,
            render_ms,
            rhi_ms,
            gpu_ms,
            draw_calls,
            dispatches,
            render_passes,
            gpu_covered_passes,
            gpu_total_passes,
            triangles,
            gpu_frame_id,
        })
    }
}

fn write_metadata_delta(w: &mut Writer, delta: &MetadataDelta) {
    w.u32(delta.strings.len() as u32);
    for s in &delta.strings {
        w.u32(s.id);
        w.string(&s.text);
    }
    w.u32(delta.modules.len() as u32);
    for m in &delta.modules {
        w.u16(m.id);
        w.u16(m.flags);
        w.u32(m.color_rgba);
        w.u32(m.name_str);
    }
    w.u32(delta.tracks.len() as u32);
    for t in &delta.tracks {
        w.u32(t.id);
        w.u16(t.module_id);
        w.u8(t.kind as u8);
        w.u8(t.counter_flags);
        w.u32(t.color_rgba);
        w.u32(t.name_str);
        w.u32(t.unit_str);
        w.u32(t.group_str);
        w.u64(t.native_id);
    }
}

fn read_metadata_delta(r: &mut Reader<'_>) -> Result<MetadataDelta> {
    let string_count = r.u32()? as usize;
    ensure(string_count <= MAX_ARRAY_LEN, "profiler string count overflow")?;
    let mut strings = Vec::with_capacity(string_count.min(1024));
    for _ in 0..string_count {
        let id = r.u32()?;
        let text = r.string(MAX_STRING_BYTES)?;
        strings.push(StringDef { id, text });
    }
    let module_count = r.u32()? as usize;
    ensure(module_count <= MAX_ARRAY_LEN, "profiler module count overflow")?;
    let mut modules = Vec::with_capacity(module_count.min(64));
    for _ in 0..module_count {
        modules.push(ModuleDef {
            id: r.u16()?,
            flags: r.u16()?,
            color_rgba: r.u32()?,
            name_str: r.u32()?,
        });
    }
    let track_count = r.u32()? as usize;
    ensure(track_count <= MAX_ARRAY_LEN, "profiler track count overflow")?;
    let mut tracks = Vec::with_capacity(track_count.min(256));
    for _ in 0..track_count {
        tracks.push(TrackDef {
            id: r.u32()?,
            module_id: r.u16()?,
            kind: TrackKind::from_u8(r.u8()?)?,
            counter_flags: r.u8()?,
            color_rgba: r.u32()?,
            name_str: r.u32()?,
            unit_str: r.u32()?,
            group_str: r.u32()?,
            native_id: r.u64()?,
        });
    }
    Ok(MetadataDelta {
        strings,
        modules,
        tracks,
    })
}

pub fn encode_chunk_header(header: &ChunkHeader) -> [u8; CHUNK_HEADER_BYTES] {
    let mut w = Writer(Vec::with_capacity(CHUNK_HEADER_BYTES));
    w.bytes(&CHUNK_MAGIC);
    w.u16(header.version);
    w.u16(header.chunk_kind);
    w.u32(header.flags);
    w.u64(header.session_id);
    w.u64(header.seq);
    w.u64(header.min_time_ns);
    w.u64(header.max_time_ns);
    w.u32(header.payload_len);
    w.u32(0);
    debug_assert_eq!(w.0.len(), CHUNK_HEADER_BYTES);
    w.0.try_into().expect("chunk header length matches")
}

pub fn decode_chunk_header(bytes: &[u8]) -> Result<ChunkHeader> {
    ensure(bytes.len() >= CHUNK_HEADER_BYTES, "truncated profiler chunk header")?;
    let mut r = Reader::new(&bytes[..CHUNK_HEADER_BYTES]);
    let magic = r.fixed::<8>()?;
    ensure(magic == CHUNK_MAGIC, "invalid profiler chunk magic")?;
    let version = r.u16()?;
    ensure(
        version == PROTOCOL_VERSION,
        "unsupported profiler protocol version",
    )?;
    let chunk_kind = r.u16()?;
    let flags = r.u32()?;
    let session_id = r.u64()?;
    let seq = r.u64()?;
    let min_time_ns = r.u64()?;
    let max_time_ns = r.u64()?;
    let payload_len = r.u32()?;
    let _reserved = r.u32()?;
    r.done()?;
    Ok(ChunkHeader {
        version,
        chunk_kind,
        flags,
        session_id,
        seq,
        min_time_ns,
        max_time_ns,
        payload_len,
    })
}

pub fn encode_chunk(
    session_id: u64,
    seq: u64,
    flags: u32,
    min_time_ns: u64,
    max_time_ns: u64,
    payload: &ProfilerChunkPayload,
) -> Vec<u8> {
    let mut body = Writer::default();
    let chunk_kind = match payload {
        ProfilerChunkPayload::SessionHeader(h) => {
            body.u8(h.platform as u8);
            body.bool(h.gpu_clock_calibrated);
            body.u16(0);
            body.u32(h.capabilities);
            body.u64(h.clock_origin_ns);
            body.u64(h.clock_freq_hz);
            body.string(&h.target_name);
            body.string(&h.adapter_name);
            body.string(&h.sentinel);
            write_metadata_delta(&mut body, &h.metadata);
            CHUNK_KIND_SESSION_HEADER
        }
        ProfilerChunkPayload::MetadataDelta(delta) => {
            write_metadata_delta(&mut body, delta);
            CHUNK_KIND_METADATA_DELTA
        }
        ProfilerChunkPayload::EventBatch(b) => {
            body.u64(b.dropped_batches);
            body.u64(b.dropped_events);
            body.u64(b.gap_start_ns);
            body.u64(b.gap_end_ns);
            body.u32(b.cpu_scopes.len() as u32);
            for s in &b.cpu_scopes {
                body.u32(s.track_id);
                body.u16(s.module_id);
                body.u16(s.depth);
                body.u32(s.name_str);
                body.u32(s.flags);
                body.u64(s.frame_id);
                body.u64(s.start_ns);
                body.u64(s.end_ns);
            }
            body.u32(b.gpu_scopes.len() as u32);
            for s in &b.gpu_scopes {
                body.u32(s.track_id);
                body.u16(s.module_id);
                body.u8(s.work_kind as u8);
                body.u8(s.flags);
                body.u32(s.name_str);
                body.u32(s.group_str);
                body.u64(s.frame_id);
                body.u64(s.submission_id);
                body.u64(s.start_ns);
                body.u64(s.end_ns);
                body.u16(s.member_pass_strs.len() as u16);
                for &m in &s.member_pass_strs {
                    body.u32(m);
                }
            }
            body.u32(b.counters.len() as u32);
            for c in &b.counters {
                body.u32(c.track_id);
                body.u16(c.module_id);
                body.u16(c.sample_flags);
                body.u64(c.frame_id);
                body.u64(c.time_ns);
                body.u64(c.value.to_bits());
            }
            body.u32(b.markers.len() as u32);
            for m in &b.markers {
                body.u32(m.track_id);
                body.u16(m.module_id);
                body.u16(0);
                body.u32(m.name_str);
                body.u64(m.frame_id);
                body.u64(m.time_ns);
            }
            body.u32(b.frames.len() as u32);
            for f in &b.frames {
                body.u64(f.frame_id);
                body.u64(f.start_ns);
                body.u64(f.end_ns);
                body.u64(f.cpu_ns);
                body.u64(f.gpu_start_ns);
                body.u64(f.gpu_end_ns);
                body.u64(f.submission_id);
                body.u32(f.flags);
                body.u32(0);
            }
            CHUNK_KIND_EVENT_BATCH
        }
        ProfilerChunkPayload::SessionEnd(e) => {
            body.u8(e.reason as u8);
            body.bytes(&[0; 3]);
            body.u64(e.total_frames);
            body.u64(e.total_dropped_batches);
            body.u64(e.total_dropped_events);
            CHUNK_KIND_SESSION_END
        }
        ProfilerChunkPayload::FileIndex(idx) => {
            body.u64(idx.dict_chunk_offset);
            body.u32(idx.dict_chunk_len);
            body.u32(idx.entries.len() as u32);
            for e in &idx.entries {
                body.u64(e.offset);
                body.u32(e.length);
                body.u16(e.chunk_kind);
                body.u16(e.flags);
                body.u64(e.seq);
                body.u64(e.min_time_ns);
                body.u64(e.max_time_ns);
                body.u64(e.frame_min);
                body.u64(e.frame_max);
            }
            CHUNK_KIND_FILE_INDEX
        }
        ProfilerChunkPayload::Extension { kind, bytes } => {
            body.bytes(bytes);
            *kind
        }
    };

    let header = ChunkHeader {
        version: PROTOCOL_VERSION,
        chunk_kind,
        flags,
        session_id,
        seq,
        min_time_ns,
        max_time_ns,
        payload_len: body.0.len() as u32,
    };
    let mut out = Vec::with_capacity(CHUNK_HEADER_BYTES + body.0.len());
    out.extend_from_slice(&encode_chunk_header(&header));
    out.extend_from_slice(&body.0);
    out
}

pub fn decode_chunk(bytes: &[u8]) -> Result<(DecodedChunk, usize)> {
    let header = decode_chunk_header(bytes)?;
    let total = CHUNK_HEADER_BYTES
        .checked_add(header.payload_len as usize)
        .ok_or_else(|| Error("profiler chunk length overflow".into()))?;
    ensure(bytes.len() >= total, "truncated profiler chunk payload")?;
    let payload_bytes = &bytes[CHUNK_HEADER_BYTES..total];
    let payload = decode_payload(header.chunk_kind, payload_bytes)?;
    Ok((DecodedChunk { header, payload }, total))
}

fn decode_payload(kind: u16, bytes: &[u8]) -> Result<ProfilerChunkPayload> {
    if kind >= CHUNK_KIND_EXTENSION_BASE {
        return Ok(ProfilerChunkPayload::Extension {
            kind,
            bytes: bytes.to_vec(),
        });
    }
    let mut r = Reader::new(bytes);
    let out = match kind {
        CHUNK_KIND_SESSION_HEADER => {
            let platform = PlatformKind::from_u8(r.u8()?)?;
            let gpu_clock_calibrated = r.bool()?;
            let _reserved = r.u16()?;
            let capabilities = r.u32()?;
            let clock_origin_ns = r.u64()?;
            let clock_freq_hz = r.u64()?;
            let target_name = r.string(MAX_STRING_BYTES)?;
            let adapter_name = r.string(MAX_STRING_BYTES)?;
            let sentinel = r.string(MAX_STRING_BYTES)?;
            let metadata = read_metadata_delta(&mut r)?;
            ProfilerChunkPayload::SessionHeader(SessionHeaderPayload {
                platform,
                gpu_clock_calibrated,
                capabilities,
                clock_origin_ns,
                clock_freq_hz,
                target_name,
                adapter_name,
                sentinel,
                metadata,
            })
        }
        CHUNK_KIND_METADATA_DELTA => ProfilerChunkPayload::MetadataDelta(read_metadata_delta(&mut r)?),
        CHUNK_KIND_EVENT_BATCH => {
            let dropped_batches = r.u64()?;
            let dropped_events = r.u64()?;
            let gap_start_ns = r.u64()?;
            let gap_end_ns = r.u64()?;

            let cpu_count = r.u32()? as usize;
            ensure(cpu_count <= MAX_ARRAY_LEN, "cpu scope count overflow")?;
            let mut cpu_scopes = Vec::with_capacity(cpu_count.min(4096));
            for _ in 0..cpu_count {
                cpu_scopes.push(CpuScopeRecord {
                    track_id: r.u32()?,
                    module_id: r.u16()?,
                    depth: r.u16()?,
                    name_str: r.u32()?,
                    flags: r.u32()?,
                    frame_id: r.u64()?,
                    start_ns: r.u64()?,
                    end_ns: r.u64()?,
                });
            }

            let gpu_count = r.u32()? as usize;
            ensure(gpu_count <= MAX_ARRAY_LEN, "gpu scope count overflow")?;
            let mut gpu_scopes = Vec::with_capacity(gpu_count.min(1024));
            for _ in 0..gpu_count {
                let track_id = r.u32()?;
                let module_id = r.u16()?;
                let work_kind = GpuWorkKind::from_u8(r.u8()?)?;
                let flags = r.u8()?;
                let name_str = r.u32()?;
                let group_str = r.u32()?;
                let frame_id = r.u64()?;
                let submission_id = r.u64()?;
                let start_ns = r.u64()?;
                let end_ns = r.u64()?;
                let member_count = r.u16()? as usize;
                let mut member_pass_strs = Vec::with_capacity(member_count.min(64));
                for _ in 0..member_count {
                    member_pass_strs.push(r.u32()?);
                }
                gpu_scopes.push(GpuScopeRecord {
                    track_id,
                    module_id,
                    work_kind,
                    flags,
                    name_str,
                    group_str,
                    frame_id,
                    submission_id,
                    start_ns,
                    end_ns,
                    member_pass_strs,
                });
            }

            let counter_count = r.u32()? as usize;
            ensure(counter_count <= MAX_ARRAY_LEN, "counter sample count overflow")?;
            let mut counters = Vec::with_capacity(counter_count.min(2048));
            for _ in 0..counter_count {
                let track_id = r.u32()?;
                let module_id = r.u16()?;
                let sample_flags = r.u16()?;
                let frame_id = r.u64()?;
                let time_ns = r.u64()?;
                let value = f64::from_bits(r.u64()?);
                counters.push(CounterSampleRecord {
                    track_id,
                    module_id,
                    sample_flags,
                    frame_id,
                    time_ns,
                    value,
                });
            }

            let marker_count = r.u32()? as usize;
            ensure(marker_count <= MAX_ARRAY_LEN, "marker count overflow")?;
            let mut markers = Vec::with_capacity(marker_count.min(512));
            for _ in 0..marker_count {
                let track_id = r.u32()?;
                let module_id = r.u16()?;
                let _reserved = r.u16()?;
                let name_str = r.u32()?;
                let frame_id = r.u64()?;
                let time_ns = r.u64()?;
                markers.push(MarkerRecord {
                    track_id,
                    module_id,
                    name_str,
                    frame_id,
                    time_ns,
                });
            }

            let frame_count = r.u32()? as usize;
            ensure(frame_count <= MAX_ARRAY_LEN, "frame count overflow")?;
            let mut frames = Vec::with_capacity(frame_count.min(512));
            for _ in 0..frame_count {
                let frame_id = r.u64()?;
                let start_ns = r.u64()?;
                let end_ns = r.u64()?;
                let cpu_ns = r.u64()?;
                let gpu_start_ns = r.u64()?;
                let gpu_end_ns = r.u64()?;
                let submission_id = r.u64()?;
                let flags = r.u32()?;
                let _reserved = r.u32()?;
                frames.push(FrameRecord {
                    frame_id,
                    start_ns,
                    end_ns,
                    cpu_ns,
                    gpu_start_ns,
                    gpu_end_ns,
                    submission_id,
                    flags,
                });
            }

            ProfilerChunkPayload::EventBatch(EventBatchPayload {
                dropped_batches,
                dropped_events,
                gap_start_ns,
                gap_end_ns,
                cpu_scopes,
                gpu_scopes,
                counters,
                markers,
                frames,
            })
        }
        CHUNK_KIND_SESSION_END => {
            let reason = SessionEndReason::from_u8(r.u8()?)?;
            let _reserved = r.fixed::<3>()?;
            let total_frames = r.u64()?;
            let total_dropped_batches = r.u64()?;
            let total_dropped_events = r.u64()?;
            ProfilerChunkPayload::SessionEnd(SessionEndPayload {
                reason,
                total_frames,
                total_dropped_batches,
                total_dropped_events,
            })
        }
        CHUNK_KIND_FILE_INDEX => {
            let dict_chunk_offset = r.u64()?;
            let dict_chunk_len = r.u32()?;
            let count = r.u32()? as usize;
            ensure(count <= MAX_ARRAY_LEN, "file index count overflow")?;
            let mut entries = Vec::with_capacity(count.min(2048));
            for _ in 0..count {
                entries.push(FileIndexEntry {
                    offset: r.u64()?,
                    length: r.u32()?,
                    chunk_kind: r.u16()?,
                    flags: r.u16()?,
                    seq: r.u64()?,
                    min_time_ns: r.u64()?,
                    max_time_ns: r.u64()?,
                    frame_min: r.u64()?,
                    frame_max: r.u64()?,
                });
            }
            ProfilerChunkPayload::FileIndex(FileIndexPayload {
                dict_chunk_offset,
                dict_chunk_len,
                entries,
            })
        }
        _ => return Err(Error(format!("unknown required profiler chunk kind {kind}"))),
    };
    r.done()?;
    Ok(out)
}

/// Encodes a complete standalone `.fprof` file from raw chunk slices by appending a
/// `FileIndex` chunk and the 24-byte `FLXPFIDX` footer for O(1) range seeking.
pub fn encode_indexed_file(session_id: u64, raw_chunks: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut entries = Vec::with_capacity(raw_chunks.len());
    let mut dict_chunk_offset = 0_u64;
    let mut dict_chunk_len = 0_u32;
    let mut last_seq = 0_u64;
    let mut min_t = u64::MAX;
    let mut max_t = 0_u64;

    for chunk_bytes in raw_chunks {
        let (decoded, consumed) = decode_chunk(chunk_bytes)?;
        ensure(consumed == chunk_bytes.len(), "extra trailing bytes in chunk")?;
        let offset = out.len() as u64;
        let (frame_min, frame_max) = match &decoded.payload {
            ProfilerChunkPayload::EventBatch(b) => b.frame_bounds(),
            _ => (NO_FRAME, 0),
        };
        if decoded.header.chunk_kind == CHUNK_KIND_SESSION_HEADER && dict_chunk_len == 0 {
            dict_chunk_offset = offset;
            dict_chunk_len = chunk_bytes.len() as u32;
        }
        last_seq = decoded.header.seq;
        if decoded.header.min_time_ns != u64::MAX {
            min_t = min_t.min(decoded.header.min_time_ns);
        }
        max_t = max_t.max(decoded.header.max_time_ns);
        entries.push(FileIndexEntry {
            offset,
            length: chunk_bytes.len() as u32,
            chunk_kind: decoded.header.chunk_kind,
            flags: decoded.header.flags as u16,
            seq: decoded.header.seq,
            min_time_ns: decoded.header.min_time_ns,
            max_time_ns: decoded.header.max_time_ns,
            frame_min,
            frame_max,
        });
        out.extend_from_slice(chunk_bytes);
    }

    let index_offset = out.len() as u64;
    let index_chunk = encode_chunk(
        session_id,
        last_seq.saturating_add(1),
        0,
        min_t,
        max_t,
        &ProfilerChunkPayload::FileIndex(FileIndexPayload {
            dict_chunk_offset,
            dict_chunk_len,
            entries,
        }),
    );
    let index_total_len = index_chunk.len() as u64;
    out.extend_from_slice(&index_chunk);

    let mut footer = Writer(Vec::with_capacity(FILE_FOOTER_BYTES));
    footer.u64(index_offset);
    footer.u64(index_total_len);
    footer.bytes(&FOOTER_MAGIC);
    out.extend_from_slice(&footer.0);
    Ok(out)
}

/// Decodes a `.fprof` file. When truncated (missing footer or trailing partial chunk),
/// recovers all preceding intact chunks and sets `truncated = true`.
/// Rejects corrupt required headers/payloads with an error.
pub fn decode_file(bytes: &[u8]) -> Result<DecodedFile> {
    ensure(!bytes.is_empty(), "empty profiler file")?;
    let mut limit = bytes.len();
    let mut index = None;

    if bytes.len() >= FILE_FOOTER_BYTES
        && &bytes[bytes.len() - 8..] == &FOOTER_MAGIC
    {
        let mut r = Reader::new(&bytes[bytes.len() - FILE_FOOTER_BYTES..]);
        let index_offset = r.u64()? as usize;
        let index_len = r.u64()? as usize;
        let _magic = r.fixed::<8>()?;
        if index_offset
            .checked_add(index_len)
            .is_some_and(|end| end == bytes.len() - FILE_FOOTER_BYTES)
        {
            let (idx_chunk, consumed) = decode_chunk(&bytes[index_offset..index_offset + index_len])?;
            ensure(consumed == index_len, "corrupt profiler file index length")?;
            if let ProfilerChunkPayload::FileIndex(idx) = idx_chunk.payload {
                index = Some(idx);
                limit = index_offset;
            } else {
                return Err(Error("profiler file footer does not point to FileIndex".into()));
            }
        }
    }

    let mut chunks = Vec::new();
    let mut offset = 0_usize;
    let mut truncated = false;
    let mut truncated_at_offset = None;

    while offset < limit {
        let remaining = &bytes[offset..limit];
        if remaining.len() < CHUNK_HEADER_BYTES {
            if chunks.is_empty() {
                return Err(Error("truncated profiler chunk header".into()));
            }
            truncated = true;
            truncated_at_offset = Some(offset as u64);
            break;
        }
        let header = decode_chunk_header(remaining)?;
        let total = CHUNK_HEADER_BYTES
            .checked_add(header.payload_len as usize)
            .ok_or_else(|| Error("profiler chunk length overflow".into()))?;
        if remaining.len() < total {
            if chunks.is_empty() {
                return Err(Error("truncated profiler chunk payload".into()));
            }
            truncated = true;
            truncated_at_offset = Some(offset as u64);
            break;
        }
        let (chunk, consumed) = decode_chunk(&remaining[..total])?;
        chunks.push(chunk);
        offset += consumed;
    }

    Ok(DecodedFile {
        chunks,
        index,
        truncated,
        truncated_at_offset,
    })
}
