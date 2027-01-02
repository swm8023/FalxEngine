use super::protocol::*;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub const MODULE_CPU: u16 = 0;
pub const MODULE_GPU: u16 = 1;
pub const MODULE_RENDERING: u16 = 2;

pub const CAT_CPU: u64 = 1 << MODULE_CPU;
pub const CAT_GPU: u64 = 1 << MODULE_GPU;
pub const CAT_RENDERING: u64 = 1 << MODULE_RENDERING;
pub const CAT_ALL: u64 = u64::MAX;

const DEFAULT_MAX_QUEUED_CHUNKS: usize = 256;
const DEFAULT_MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
const THREAD_FLUSH_THRESHOLD: usize = 256;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn profiler_perf_now_ms() -> f64;
}

#[cfg(not(target_arch = "wasm32"))]
static CLOCK_ORIGIN: OnceLock<std::time::Instant> = OnceLock::new();

pub fn now_ns() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        let ms = profiler_perf_now_ms();
        if ms.is_finite() && ms > 0.0 {
            (ms * 1_000_000.0) as u64
        } else {
            0
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let origin = CLOCK_ORIGIN.get_or_init(std::time::Instant::now);
        origin.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }
}

fn current_os_thread_id() -> u64 {
    static NEXT_TID: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static LOCAL_TID: u64 = NEXT_TID.fetch_add(1, Ordering::Relaxed);
    }
    LOCAL_TID.with(|id| *id)
}

#[derive(Clone, Debug)]
pub struct BuiltinTracks {
    pub gpu_primary_queue: u32,
    pub counter_draw_calls: u32,
    pub counter_triangles: u32,
    pub counter_dispatches: u32,
    pub counter_render_passes: u32,
    pub marker_default: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct GpuScopeInput<'a> {
    pub session_id: u64,
    pub queue_id: u64,
    pub frame_id: u64,
    pub submission_id: u64,
    pub work_kind: GpuWorkKind,
    pub flags: u8,
    pub name: &'a str,
    pub group: &'a str,
    pub start_ns: u64,
    pub end_ns: u64,
    pub member_passes: &'a [String],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RenderingFrameCounts {
    pub draw_calls: u32,
    /// Included in draw_calls. Indirect triangle totals require separate GPU statistics.
    pub indirect_draw_calls: u32,
    pub triangles: u64,
    pub dispatches: u32,
    pub render_passes: u32,
}

struct RegistryState {
    platform: PlatformKind,
    target_name: String,
    adapter_name: String,
    capabilities: u32,
    gpu_clock_calibrated: bool,

    // Interned strings (id starts at 1)
    string_to_id: HashMap<String, u32>,
    strings: Vec<StringDef>,

    // Modules (id 0..63)
    module_to_id: HashMap<String, u16>,
    modules: Vec<ModuleDef>,

    // Tracks (id starts at 1)
    tracks: Vec<TrackDef>,
    thread_tracks: HashMap<u64, u32>,
    gpu_queue_tracks: HashMap<u64, u32>,
    named_tracks: HashMap<(u16, TrackKind, String, String), u32>,
    builtin: BuiltinTracks,

    // Active capture session
    session_id: u64,
    next_seq: u64,
    total_frames: u64,
    pending_delta: MetadataDelta,

    // Bounded chunk output queue
    queued_chunks: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    max_queued_chunks: usize,
    max_queued_bytes: usize,

    // Backpressure / drop tracking
    pending_dropped_batches: u64,
    pending_dropped_events: u64,
    pending_gap_start_ns: u64,
    pending_gap_end_ns: u64,
    total_dropped_batches: u64,
    total_dropped_events: u64,

    // Independent lightweight HUD state
    hud: HudFrameStats,
    hud_gpu_supported: bool,
    hud_gpu_calibrated: bool,
    hud_gpu_pending_frames: u32,
}

impl RegistryState {
    fn new() -> Self {
        let mut s = Self {
            platform: default_platform_kind(),
            target_name: "FalxEngine".into(),
            adapter_name: String::new(),
            capabilities: default_capabilities(),
            gpu_clock_calibrated: false,
            string_to_id: HashMap::new(),
            strings: Vec::new(),
            module_to_id: HashMap::new(),
            modules: Vec::new(),
            tracks: Vec::new(),
            thread_tracks: HashMap::new(),
            gpu_queue_tracks: HashMap::new(),
            named_tracks: HashMap::new(),
            builtin: BuiltinTracks {
                gpu_primary_queue: 0,
                counter_draw_calls: 0,
                counter_triangles: 0,
                counter_dispatches: 0,
                counter_render_passes: 0,
                marker_default: 0,
            },
            session_id: 0,
            next_seq: 0,
            total_frames: 0,
            pending_delta: MetadataDelta::default(),
            queued_chunks: VecDeque::new(),
            queued_bytes: 0,
            max_queued_chunks: DEFAULT_MAX_QUEUED_CHUNKS,
            max_queued_bytes: DEFAULT_MAX_QUEUED_BYTES,
            pending_dropped_batches: 0,
            pending_dropped_events: 0,
            pending_gap_start_ns: u64::MAX,
            pending_gap_end_ns: 0,
            total_dropped_batches: 0,
            total_dropped_events: 0,
            hud: HudFrameStats::default(),
            hud_gpu_supported: false,
            hud_gpu_calibrated: false,
            hud_gpu_pending_frames: 0,
        };

        let cpu_id = s.register_module_inner("CPU", 0x3b82f6ff, false);
        let gpu_id = s.register_module_inner("GPU", 0x10b981ff, false);
        let render_id = s.register_module_inner("Rendering", 0xf59e0bff, false);
        debug_assert_eq!(cpu_id, MODULE_CPU);
        debug_assert_eq!(gpu_id, MODULE_GPU);
        debug_assert_eq!(render_id, MODULE_RENDERING);

        let gpu_primary_queue =
            s.ensure_gpu_queue_track_inner(0, "Graphics Queue", 0x10b981ff, false);
        let counter_draw_calls = s.ensure_named_track_inner(
            MODULE_RENDERING,
            TrackKind::Counter,
            "Rendering",
            "Draw Calls",
            "",
            0xf59e0bff,
            COUNTER_SEMANTIC_RESET_PER_FRAME,
            false,
        );
        let counter_triangles = s.ensure_named_track_inner(
            MODULE_RENDERING,
            TrackKind::Counter,
            "Rendering",
            "Triangles",
            "tris",
            0xec4899ff,
            COUNTER_SEMANTIC_RESET_PER_FRAME,
            false,
        );
        let counter_dispatches = s.ensure_named_track_inner(
            MODULE_RENDERING,
            TrackKind::Counter,
            "Rendering",
            "Dispatch",
            "",
            0x8b5cf6ff,
            COUNTER_SEMANTIC_RESET_PER_FRAME,
            false,
        );
        let counter_render_passes = s.ensure_named_track_inner(
            MODULE_RENDERING,
            TrackKind::Counter,
            "Rendering",
            "Render Passes",
            "",
            0x06b6d4ff,
            COUNTER_SEMANTIC_RESET_PER_FRAME,
            false,
        );
        let marker_default = s.ensure_named_track_inner(
            MODULE_CPU,
            TrackKind::MarkerLane,
            "Markers",
            "Engine Markers",
            "",
            0xef4444ff,
            0,
            false,
        );
        s.builtin = BuiltinTracks {
            gpu_primary_queue,
            counter_draw_calls,
            counter_triangles,
            counter_dispatches,
            counter_render_passes,
            marker_default,
        };
        s
    }

    fn intern_string_inner(&mut self, text: &str, record_delta: bool) -> u32 {
        if text.is_empty() {
            return 0;
        }
        if let Some(&id) = self.string_to_id.get(text) {
            return id;
        }
        let id = (self.strings.len() as u32) + 1;
        let def = StringDef {
            id,
            text: text.to_owned(),
        };
        self.string_to_id.insert(def.text.clone(), id);
        self.strings.push(def.clone());
        if record_delta && self.session_id != 0 {
            self.pending_delta.strings.push(def);
        }
        id
    }

    fn register_module_inner(&mut self, name: &str, color_rgba: u32, record_delta: bool) -> u16 {
        if let Some(&id) = self.module_to_id.get(name) {
            return id;
        }
        let id = self.modules.len().min(63) as u16;
        let name_str = self.intern_string_inner(name, record_delta);
        let def = ModuleDef {
            id,
            flags: 0,
            color_rgba,
            name_str,
        };
        self.module_to_id.insert(name.to_owned(), id);
        self.modules.push(def.clone());
        if record_delta && self.session_id != 0 {
            self.pending_delta.modules.push(def);
        }
        id
    }

    fn ensure_thread_track_inner(
        &mut self,
        os_tid: u64,
        name: Option<&str>,
        record_delta: bool,
    ) -> u32 {
        if let Some(&track_id) = self.thread_tracks.get(&os_tid) {
            if let Some(new_name) = name {
                let name_str = self.intern_string_inner(new_name, record_delta);
                if let Some(track) = self.tracks.get_mut((track_id - 1) as usize)
                    && track.name_str != name_str
                {
                    track.name_str = name_str;
                    if record_delta && self.session_id != 0 {
                        self.pending_delta.tracks.push(track.clone());
                    }
                }
            }
            return track_id;
        }
        let resolved_name = name
            .map(str::to_owned)
            .or_else(|| std::thread::current().name().map(str::to_owned))
            .unwrap_or_else(|| format!("Thread-{os_tid}"));
        let id = (self.tracks.len() as u32) + 1;
        let name_str = self.intern_string_inner(&resolved_name, record_delta);
        let group_str = self.intern_string_inner("CPU", record_delta);
        let def = TrackDef {
            id,
            module_id: MODULE_CPU,
            kind: TrackKind::CpuThread,
            counter_flags: 0,
            color_rgba: 0x3b82f6ff,
            name_str,
            unit_str: 0,
            group_str,
            native_id: os_tid,
        };
        self.tracks.push(def.clone());
        self.thread_tracks.insert(os_tid, id);
        if record_delta && self.session_id != 0 {
            self.pending_delta.tracks.push(def);
        }
        id
    }

    fn ensure_gpu_queue_track_inner(
        &mut self,
        queue_id: u64,
        name: &str,
        color_rgba: u32,
        record_delta: bool,
    ) -> u32 {
        if let Some(&track_id) = self.gpu_queue_tracks.get(&queue_id) {
            return track_id;
        }
        let id = (self.tracks.len() as u32) + 1;
        let name_str = self.intern_string_inner(name, record_delta);
        let group_str = self.intern_string_inner("GPU", record_delta);
        let def = TrackDef {
            id,
            module_id: MODULE_GPU,
            kind: TrackKind::GpuQueue,
            counter_flags: 0,
            color_rgba,
            name_str,
            unit_str: 0,
            group_str,
            native_id: queue_id,
        };
        self.tracks.push(def.clone());
        self.gpu_queue_tracks.insert(queue_id, id);
        if record_delta && self.session_id != 0 {
            self.pending_delta.tracks.push(def);
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_named_track_inner(
        &mut self,
        module_id: u16,
        kind: TrackKind,
        group: &str,
        name: &str,
        unit: &str,
        color_rgba: u32,
        counter_flags: u8,
        record_delta: bool,
    ) -> u32 {
        let key = (module_id, kind, group.to_owned(), name.to_owned());
        if let Some(&id) = self.named_tracks.get(&key) {
            return id;
        }
        let id = (self.tracks.len() as u32) + 1;
        let name_str = self.intern_string_inner(name, record_delta);
        let unit_str = self.intern_string_inner(unit, record_delta);
        let group_str = self.intern_string_inner(group, record_delta);
        let def = TrackDef {
            id,
            module_id,
            kind,
            counter_flags,
            color_rgba,
            name_str,
            unit_str,
            group_str,
            native_id: u64::from(id),
        };
        self.tracks.push(def.clone());
        self.named_tracks.insert(key, id);
        if record_delta && self.session_id != 0 {
            self.pending_delta.tracks.push(def);
        }
        id
    }

    fn full_metadata(&self) -> MetadataDelta {
        MetadataDelta {
            strings: self.strings.clone(),
            modules: self.modules.clone(),
            tracks: self.tracks.clone(),
        }
    }

    fn enqueue_chunk_checked(&mut self, chunk: Vec<u8>, events_in_chunk: u64, min_t: u64, max_t: u64) {
        let len = chunk.len();
        if self.queued_chunks.len() >= self.max_queued_chunks
            || (self.queued_bytes + len > self.max_queued_bytes && !self.queued_chunks.is_empty())
        {
            self.pending_dropped_batches = self.pending_dropped_batches.saturating_add(1);
            self.pending_dropped_events = self.pending_dropped_events.saturating_add(events_in_chunk.max(1));
            self.total_dropped_batches = self.total_dropped_batches.saturating_add(1);
            self.total_dropped_events = self.total_dropped_events.saturating_add(events_in_chunk.max(1));
            if min_t != u64::MAX {
                self.pending_gap_start_ns = self.pending_gap_start_ns.min(min_t);
            }
            if max_t > 0 {
                self.pending_gap_end_ns = self.pending_gap_end_ns.max(max_t);
            }
            return;
        }
        self.queued_bytes += len;
        self.queued_chunks.push_back(chunk);
    }

    fn flush_pending_metadata_if_any(&mut self) {
        if self.session_id == 0 || self.pending_delta.is_empty() {
            return;
        }
        let delta = std::mem::take(&mut self.pending_delta);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let bytes = encode_chunk(
            self.session_id,
            seq,
            0,
            u64::MAX,
            0,
            &ProfilerChunkPayload::MetadataDelta(delta),
        );
        // Metadata chunks are prioritized: if full, evict oldest non-header data chunk to keep dictionary intact.
        while (self.queued_chunks.len() >= self.max_queued_chunks
            || self.queued_bytes + bytes.len() > self.max_queued_bytes)
            && self.queued_chunks.len() > 1
        {
            if let Some(evicted) = self.queued_chunks.pop_front() {
                self.queued_bytes = self.queued_bytes.saturating_sub(evicted.len());
                self.pending_dropped_batches = self.pending_dropped_batches.saturating_add(1);
                self.total_dropped_batches = self.total_dropped_batches.saturating_add(1);
            }
        }
        self.queued_bytes += bytes.len();
        self.queued_chunks.push_back(bytes);
    }

    fn emit_event_batch(&mut self, mut batch: EventBatchPayload) {
        if self.session_id == 0 {
            return;
        }
        let event_count = (batch.cpu_scopes.len()
            + batch.gpu_scopes.len()
            + batch.counters.len()
            + batch.markers.len()
            + batch.frames.len()) as u64;
        if event_count == 0 && self.pending_dropped_batches == 0 {
            return;
        }

        // Always flush new strings/tracks before events that reference them!
        self.flush_pending_metadata_if_any();

        let mut flags = 0_u32;
        if self.pending_dropped_batches > 0 {
            batch.dropped_batches = self.pending_dropped_batches;
            batch.dropped_events = self.pending_dropped_events;
            batch.gap_start_ns = if self.pending_gap_start_ns == u64::MAX {
                0
            } else {
                self.pending_gap_start_ns
            };
            batch.gap_end_ns = self.pending_gap_end_ns;
            flags |= CHUNK_FLAG_HAS_DROPPED_GAP;
        }
        if !self.gpu_clock_calibrated {
            flags |= CHUNK_FLAG_GPU_UNAPPROX_CALIBRATED;
        }

        let (min_t, max_t) = batch.time_bounds();
        let seq = self.next_seq;
        let encoded = encode_chunk(
            self.session_id,
            seq,
            flags,
            min_t,
            max_t,
            &ProfilerChunkPayload::EventBatch(batch),
        );
        let will_drop = self.queued_chunks.len() >= self.max_queued_chunks
            || (self.queued_bytes + encoded.len() > self.max_queued_bytes
                && !self.queued_chunks.is_empty());
        if will_drop {
            self.enqueue_chunk_checked(encoded, event_count, min_t, max_t);
            // Advance seq on drop so receiver detects concrete sequence gap!
            self.next_seq = self.next_seq.saturating_add(1);
        } else {
            self.pending_dropped_batches = 0;
            self.pending_dropped_events = 0;
            self.pending_gap_start_ns = u64::MAX;
            self.pending_gap_end_ns = 0;
            self.next_seq = self.next_seq.saturating_add(1);
            self.queued_bytes += encoded.len();
            self.queued_chunks.push_back(encoded);
        }
    }
}

fn default_platform_kind() -> PlatformKind {
    #[cfg(target_arch = "wasm32")]
    {
        PlatformKind::WebPlayer
    }
    #[cfg(target_os = "android")]
    {
        PlatformKind::AndroidVulkan
    }
    #[cfg(all(windows, feature = "pc-vulkan"))]
    {
        PlatformKind::WindowsVulkan
    }
    #[cfg(all(windows, not(feature = "pc-vulkan")))]
    {
        PlatformKind::WindowsDx12
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", windows)))]
    {
        PlatformKind::Unknown
    }
}

fn default_capabilities() -> u32 {
    #[cfg(target_arch = "wasm32")]
    {
        CAP_REMOTE_CAPABLE
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        CAP_MULTI_THREAD_CPU | CAP_REMOTE_CAPABLE
    }
}

static CAPTURING: AtomicBool = AtomicBool::new(false);
static ACTIVE_SESSION_ID: AtomicU64 = AtomicU64::new(0);
static CATEGORY_MASK: AtomicU64 = AtomicU64::new(CAT_ALL);
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static GLOBAL_STATE: OnceLock<Mutex<RegistryState>> = OnceLock::new();

fn state() -> &'static Mutex<RegistryState> {
    GLOBAL_STATE.get_or_init(|| Mutex::new(RegistryState::new()))
}

struct ThreadLocalBuffer {
    os_tid: u64,
    track_id: u32,
    session_id: u64,
    depth: u16,
    current_frame_id: u64,
    batch: EventBatchPayload,
    local_str_cache: HashMap<String, u32>,
}

impl ThreadLocalBuffer {
    fn new() -> Self {
        let os_tid = current_os_thread_id();
        Self {
            os_tid,
            track_id: 0,
            session_id: 0,
            depth: 0,
            current_frame_id: NO_FRAME,
            batch: EventBatchPayload::default(),
            local_str_cache: HashMap::new(),
        }
    }

    fn ensure_track(&mut self) -> u32 {
        if self.track_id == 0 {
            let mut g = state().lock().unwrap();
            self.track_id = g.ensure_thread_track_inner(self.os_tid, None, true);
        }
        self.track_id
    }

    fn intern(&mut self, text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        if let Some(&id) = self.local_str_cache.get(text) {
            return id;
        }
        let id = {
            let mut g = state().lock().unwrap();
            g.intern_string_inner(text, true)
        };
        if self.local_str_cache.len() < 4096 {
            self.local_str_cache.insert(text.to_owned(), id);
        }
        id
    }

    fn reset_if_session_changed(&mut self, active_session: u64) {
        if self.session_id != active_session {
            self.batch = EventBatchPayload::default();
            self.session_id = active_session;
        }
    }

    fn flush(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        let active = ACTIVE_SESSION_ID.load(Ordering::Acquire);
        if active == 0 || self.session_id != active {
            self.batch = EventBatchPayload::default();
            return;
        }
        let batch = std::mem::take(&mut self.batch);
        let mut g = state().lock().unwrap();
        if g.session_id == active {
            g.emit_event_batch(batch);
        }
    }

    fn maybe_flush(&mut self) {
        let count = self.batch.cpu_scopes.len()
            + self.batch.counters.len()
            + self.batch.markers.len()
            + self.batch.frames.len();
        if count >= THREAD_FLUSH_THRESHOLD {
            self.flush();
        }
    }
}

thread_local! {
    static TLS: RefCell<ThreadLocalBuffer> = RefCell::new(ThreadLocalBuffer::new());
}

/// RAII CPU Scope guard. Automatically closes and records on drop (including early `?` returns).
pub struct ScopeGuard {
    active: bool,
    session_id: u64,
    track_id: u32,
    module_id: u16,
    depth: u16,
    name_str: u32,
    frame_id: u64,
    start_ns: u64,
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let end_ns = now_ns().max(self.start_ns);
        let _ = TLS.try_with(|cell| {
            let mut tls = cell.borrow_mut();
            tls.depth = tls.depth.saturating_sub(1);
            let active = ACTIVE_SESSION_ID.load(Ordering::Acquire);
            if active == 0 || active != self.session_id {
                return;
            }
            tls.reset_if_session_changed(active);
            let mut flags = 0_u32;
            if self.frame_id == NO_FRAME {
                flags |= SCOPE_FLAG_CROSS_FRAME;
            }
            tls.batch.cpu_scopes.push(CpuScopeRecord {
                track_id: self.track_id,
                module_id: self.module_id,
                depth: self.depth,
                name_str: self.name_str,
                flags,
                frame_id: self.frame_id,
                start_ns: self.start_ns,
                end_ns,
            });
            tls.maybe_flush();
        });
    }
}

#[inline]
pub fn is_capturing() -> bool {
    CAPTURING.load(Ordering::Relaxed)
}

#[inline]
pub fn active_session_id() -> u64 {
    ACTIVE_SESSION_ID.load(Ordering::Acquire)
}

#[inline]
pub fn category_enabled(module_id: u16) -> bool {
    if module_id >= 64 {
        return false;
    }
    (CATEGORY_MASK.load(Ordering::Relaxed) & (1_u64 << module_id)) != 0
}

pub fn set_category_mask(mask: u64) {
    CATEGORY_MASK.store(mask, Ordering::Release);
}

pub fn category_mask() -> u64 {
    CATEGORY_MASK.load(Ordering::Acquire)
}

pub fn configure_target(platform: PlatformKind, target_name: &str, adapter_name: &str) {
    let mut g = state().lock().unwrap();
    g.platform = platform;
    g.target_name = target_name.to_owned();
    if !adapter_name.is_empty() {
        g.adapter_name = adapter_name.to_owned();
    }
}

pub fn set_gpu_capabilities(supported: bool, calibrated: bool, adapter_name: Option<&str>) {
    let mut g = state().lock().unwrap();
    if supported {
        g.capabilities |= CAP_GPU_TIMESTAMPS;
    } else {
        g.capabilities &= !CAP_GPU_TIMESTAMPS;
    }
    if calibrated {
        g.capabilities |= CAP_GPU_CLOCK_CALIBRATED;
    } else {
        g.capabilities &= !CAP_GPU_CLOCK_CALIBRATED;
    }
    g.gpu_clock_calibrated = calibrated;
    g.hud_gpu_supported = supported;
    g.hud_gpu_calibrated = calibrated;
    if let Some(name) = adapter_name {
        g.adapter_name = name.to_owned();
    }
}

pub fn set_queue_limits(max_chunks: usize, max_bytes: usize) {
    let mut g = state().lock().unwrap();
    g.max_queued_chunks = max_chunks.max(2);
    g.max_queued_bytes = max_bytes.max(1024);
}

pub fn register_module(name: &str, color_rgba: u32) -> u16 {
    let mut g = state().lock().unwrap();
    g.register_module_inner(name, color_rgba, true)
}

pub fn register_counter_track(
    module_id: u16,
    group: &str,
    name: &str,
    unit: &str,
    color_rgba: u32,
    counter_flags: u8,
) -> u32 {
    let mut g = state().lock().unwrap();
    g.ensure_named_track_inner(
        module_id,
        TrackKind::Counter,
        group,
        name,
        unit,
        color_rgba,
        counter_flags,
        true,
    )
}

pub fn register_marker_track(module_id: u16, group: &str, name: &str, color_rgba: u32) -> u32 {
    let mut g = state().lock().unwrap();
    g.ensure_named_track_inner(
        module_id,
        TrackKind::MarkerLane,
        group,
        name,
        "",
        color_rgba,
        0,
        true,
    )
}

pub fn register_gpu_queue(queue_id: u64, name: &str, color_rgba: u32) -> u32 {
    let mut g = state().lock().unwrap();
    g.ensure_gpu_queue_track_inner(queue_id, name, color_rgba, true)
}

pub fn set_current_thread_name(name: &str) -> u32 {
    let os_tid = current_os_thread_id();
    let track_id = {
        let mut g = state().lock().unwrap();
        g.ensure_thread_track_inner(os_tid, Some(name), true)
    };
    let _ = TLS.try_with(|cell| {
        cell.borrow_mut().track_id = track_id;
    });
    track_id
}

pub fn set_current_frame(frame_id: u64) {
    let _ = TLS.try_with(|cell| {
        cell.borrow_mut().current_frame_id = frame_id;
    });
}

pub fn current_frame() -> u64 {
    TLS.try_with(|cell| cell.borrow().current_frame_id)
        .unwrap_or(NO_FRAME)
}

pub fn builtin_tracks() -> BuiltinTracks {
    state().lock().unwrap().builtin.clone()
}

pub fn start_session(category_mask: u64) -> u64 {
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::AcqRel);
    start_session_with_id(session_id, category_mask)
}

pub fn start_session_with_id(session_id: u64, category_mask: u64) -> u64 {
    let session_id = session_id.max(1);
    CATEGORY_MASK.store(category_mask, Ordering::Release);
    let mut g = state().lock().unwrap();
    g.queued_chunks.clear();
    g.queued_bytes = 0;
    g.pending_delta = MetadataDelta::default();
    g.pending_dropped_batches = 0;
    g.pending_dropped_events = 0;
    g.pending_gap_start_ns = u64::MAX;
    g.pending_gap_end_ns = 0;
    g.total_dropped_batches = 0;
    g.total_dropped_events = 0;
    g.total_frames = 0;
    g.session_id = session_id;
    g.next_seq = 1;

    let header_payload = SessionHeaderPayload {
        platform: g.platform,
        gpu_clock_calibrated: g.gpu_clock_calibrated,
        capabilities: g.capabilities,
        clock_origin_ns: now_ns(),
        clock_freq_hz: 1_000_000_000,
        target_name: g.target_name.clone(),
        adapter_name: g.adapter_name.clone(),
        sentinel: PROFILER_RUNTIME_SENTINEL.to_owned(),
        metadata: g.full_metadata(),
    };
    let flags = CHUNK_FLAG_DICT_SNAPSHOT
        | if !g.gpu_clock_calibrated {
            CHUNK_FLAG_GPU_UNAPPROX_CALIBRATED
        } else {
            0
        };
    let header_bytes = encode_chunk(
        session_id,
        0,
        flags,
        u64::MAX,
        0,
        &ProfilerChunkPayload::SessionHeader(header_payload),
    );
    g.queued_bytes = header_bytes.len();
    g.queued_chunks.push_back(header_bytes);
    ACTIVE_SESSION_ID.store(session_id, Ordering::Release);
    CAPTURING.store(true, Ordering::Release);
    session_id
}

pub fn stop_session(reason: SessionEndReason) {
    flush_current_thread();
    CAPTURING.store(false, Ordering::Release);
    let mut g = state().lock().unwrap();
    if g.session_id == 0 {
        return;
    }
    let session_id = g.session_id;
    g.flush_pending_metadata_if_any();
    let seq = g.next_seq;
    g.next_seq = g.next_seq.saturating_add(1);
    let end_payload = SessionEndPayload {
        reason,
        total_frames: g.total_frames,
        total_dropped_batches: g.total_dropped_batches,
        total_dropped_events: g.total_dropped_events,
    };
    let end_bytes = encode_chunk(
        session_id,
        seq,
        0,
        u64::MAX,
        0,
        &ProfilerChunkPayload::SessionEnd(end_payload),
    );
    g.queued_bytes += end_bytes.len();
    g.queued_chunks.push_back(end_bytes);
    g.session_id = 0;
    ACTIVE_SESSION_ID.store(0, Ordering::Release);
}

pub fn flush_current_thread() {
    let _ = TLS.try_with(|cell| {
        cell.borrow_mut().flush();
    });
}

pub fn drain_chunks() -> Vec<Vec<u8>> {
    flush_current_thread();
    let mut g = state().lock().unwrap();
    g.queued_bytes = 0;
    g.queued_chunks.drain(..).collect()
}

pub fn drain_chunks_concat() -> Vec<u8> {
    let chunks = drain_chunks();
    let total: usize = chunks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for c in chunks {
        out.extend_from_slice(&c);
    }
    out
}

pub fn enter_scope(module_id: u16, name: &str, frame_override: Option<u64>) -> ScopeGuard {
    if !is_capturing() || !category_enabled(module_id) {
        return ScopeGuard {
            active: false,
            session_id: 0,
            track_id: 0,
            module_id,
            depth: 0,
            name_str: 0,
            frame_id: NO_FRAME,
            start_ns: 0,
        };
    }
    let session_id = ACTIVE_SESSION_ID.load(Ordering::Acquire);
    if session_id == 0 {
        return ScopeGuard {
            active: false,
            session_id: 0,
            track_id: 0,
            module_id,
            depth: 0,
            name_str: 0,
            frame_id: NO_FRAME,
            start_ns: 0,
        };
    }
    let start_ns = now_ns();
    TLS.with(|cell| {
        let mut tls = cell.borrow_mut();
        tls.reset_if_session_changed(session_id);
        let track_id = tls.ensure_track();
        let depth = tls.depth;
        tls.depth = tls.depth.saturating_add(1);
        let name_str = tls.intern(name);
        let frame_id = frame_override.unwrap_or(tls.current_frame_id);
        ScopeGuard {
            active: true,
            session_id,
            track_id,
            module_id,
            depth,
            name_str,
            frame_id,
            start_ns,
        }
    })
}

pub fn record_counter_on_track(
    track_id: u32,
    module_id: u16,
    value: f64,
    sample_flags: u16,
    frame_override: Option<u64>,
) {
    if !is_capturing() || !category_enabled(module_id) {
        return;
    }
    let session_id = ACTIVE_SESSION_ID.load(Ordering::Acquire);
    if session_id == 0 {
        return;
    }
    let time_ns = now_ns();
    let _ = TLS.try_with(|cell| {
        let mut tls = cell.borrow_mut();
        tls.reset_if_session_changed(session_id);
        let frame_id = frame_override.unwrap_or(tls.current_frame_id);
        tls.batch.counters.push(CounterSampleRecord {
            track_id,
            module_id,
            sample_flags,
            frame_id,
            time_ns,
            value,
        });
        tls.maybe_flush();
    });
}

pub fn record_counter_named(
    module_id: u16,
    group: &str,
    name: &str,
    unit: &str,
    value: f64,
    sample_flags: u16,
    frame_override: Option<u64>,
) {
    if !is_capturing() || !category_enabled(module_id) {
        return;
    }
    let track_id = register_counter_track(module_id, group, name, unit, 0x38bdf8ff, 0);
    record_counter_on_track(track_id, module_id, value, sample_flags, frame_override);
}

pub fn record_marker(module_id: u16, name: &str, frame_override: Option<u64>) {
    if !is_capturing() || !category_enabled(module_id) {
        return;
    }
    let session_id = ACTIVE_SESSION_ID.load(Ordering::Acquire);
    if session_id == 0 {
        return;
    }
    let time_ns = now_ns();
    let track_id = state().lock().unwrap().builtin.marker_default;
    let _ = TLS.try_with(|cell| {
        let mut tls = cell.borrow_mut();
        tls.reset_if_session_changed(session_id);
        let name_str = tls.intern(name);
        let frame_id = frame_override.unwrap_or(tls.current_frame_id);
        tls.batch.markers.push(MarkerRecord {
            track_id,
            module_id,
            name_str,
            frame_id,
            time_ns,
        });
        tls.maybe_flush();
    });
}

pub fn record_rendering_frame_counts(frame_id: u64, counts: RenderingFrameCounts) {
    if !is_capturing() || !category_enabled(MODULE_RENDERING) {
        return;
    }
    let builtin = builtin_tracks();
    record_counter_on_track(
        builtin.counter_draw_calls,
        MODULE_RENDERING,
        counts.draw_calls as f64,
        0,
        Some(frame_id),
    );
    record_counter_on_track(
        builtin.counter_triangles,
        MODULE_RENDERING,
        counts.triangles as f64,
        0,
        Some(frame_id),
    );
    record_counter_on_track(
        builtin.counter_dispatches,
        MODULE_RENDERING,
        counts.dispatches as f64,
        0,
        Some(frame_id),
    );
    record_counter_on_track(
        builtin.counter_render_passes,
        MODULE_RENDERING,
        counts.render_passes as f64,
        0,
        Some(frame_id),
    );
}

pub fn record_frame_summary(
    frame_id: u64,
    start_ns: u64,
    end_ns: u64,
    cpu_ns: u64,
    submission_id: u64,
) {
    if !is_capturing() {
        return;
    }
    let session_id = ACTIVE_SESSION_ID.load(Ordering::Acquire);
    if session_id == 0 {
        return;
    }
    {
        let mut g = state().lock().unwrap();
        if g.session_id == session_id {
            g.total_frames = g.total_frames.saturating_add(1);
        }
    }
    let _ = TLS.try_with(|cell| {
        let mut tls = cell.borrow_mut();
        tls.reset_if_session_changed(session_id);
        tls.batch.frames.push(FrameRecord {
            frame_id,
            start_ns,
            end_ns: end_ns.max(start_ns),
            cpu_ns,
            gpu_start_ns: 0,
            gpu_end_ns: 0,
            submission_id,
            flags: 0,
        });
        tls.flush();
    });
}

pub fn record_gpu_scopes(
    session_id: u64,
    frame_id: u64,
    submission_id: u64,
    scopes: &[GpuScopeInput<'_>],
    frame_gpu_span: Option<(u64, u64)>,
    gpu_approx_aligned: bool,
) {
    if session_id == 0 || !is_capturing() || !category_enabled(MODULE_GPU) {
        return;
    }
    let active = ACTIVE_SESSION_ID.load(Ordering::Acquire);
    if active != session_id {
        return;
    }
    let mut g = state().lock().unwrap();
    if g.session_id != session_id {
        return;
    }
    let mut batch = EventBatchPayload::default();
    for s in scopes {
        let track_id = g.ensure_gpu_queue_track_inner(
            s.queue_id,
            if s.queue_id == 0 {
                "Graphics Queue"
            } else {
                "GPU Queue"
            },
            0x10b981ff,
            true,
        );
        let name_str = g.intern_string_inner(s.name, true);
        let group_str = g.intern_string_inner(s.group, true);
        let member_pass_strs = s
            .member_passes
            .iter()
            .map(|m| g.intern_string_inner(m, true))
            .collect();
        batch.gpu_scopes.push(GpuScopeRecord {
            track_id,
            module_id: MODULE_GPU,
            work_kind: s.work_kind,
            flags: s.flags,
            name_str,
            group_str,
            frame_id: s.frame_id,
            submission_id: s.submission_id,
            start_ns: s.start_ns,
            end_ns: s.end_ns.max(s.start_ns),
            member_pass_strs,
        });
    }
    if let Some((gpu_start_ns, gpu_end_ns)) = frame_gpu_span {
        let mut flags = FRAME_FLAG_HAS_GPU;
        if gpu_approx_aligned {
            flags |= FRAME_FLAG_GPU_APPROX_ALIGNED;
        }
        batch.frames.push(FrameRecord {
            frame_id,
            start_ns: gpu_start_ns,
            end_ns: gpu_end_ns.max(gpu_start_ns),
            cpu_ns: 0,
            gpu_start_ns,
            gpu_end_ns: gpu_end_ns.max(gpu_start_ns),
            submission_id,
            flags,
        });
    }
    g.emit_event_batch(batch);
}

// --- Independent Lightweight Viewport HUD API ---

#[allow(clippy::too_many_arguments)]
pub fn hud_record_cpu_frame(
    frame_id: u64,
    frame_ms: f32,
    cpu_ms: f32,
    game_ms: f32,
    render_ms: f32,
    rhi_ms: f32,
    counts: RenderingFrameCounts,
    gpu_pending: bool,
) {
    let mut g = state().lock().unwrap();
    g.hud.frame_id = frame_id;
    g.hud.frame_ms = frame_ms;
    g.hud.cpu_ms = cpu_ms;
    g.hud.game_ms = game_ms;
    g.hud.render_ms = render_ms;
    g.hud.rhi_ms = rhi_ms;
    g.hud.draw_calls = counts.draw_calls;
    g.hud.triangles = counts.triangles;
    g.hud.dispatches = counts.dispatches;
    g.hud.render_passes = counts.render_passes;
    if gpu_pending {
        g.hud_gpu_pending_frames = g.hud_gpu_pending_frames.saturating_add(1);
    }
    g.hud.flags |= HUD_FLAG_VALID;
}

pub fn hud_record_gpu_frame(
    frame_id: u64,
    gpu_ms: Option<f32>,
    covered_passes: u32,
    total_passes: u32,
) {
    let mut g = state().lock().unwrap();
    g.hud_gpu_pending_frames = g.hud_gpu_pending_frames.saturating_sub(1);
    g.hud.gpu_covered_passes = covered_passes;
    g.hud.gpu_total_passes = total_passes;
    if let Some(ms) = gpu_ms
        && ms.is_finite()
    {
        g.hud.gpu_ms = Some(ms);
        g.hud.gpu_frame_id = frame_id;
    }
}

pub fn hud_reset() {
    let mut g = state().lock().unwrap();
    g.hud = HudFrameStats::default();
    g.hud_gpu_pending_frames = 0;
}

pub fn hud_snapshot() -> HudFrameStats {
    let g = state().lock().unwrap();
    let mut hud = g.hud;
    let mut flags = hud.flags & HUD_FLAG_VALID;
    if g.hud_gpu_supported {
        flags |= HUD_FLAG_GPU_SUPPORTED;
    }
    if hud.gpu_ms.is_some() {
        flags |= HUD_FLAG_GPU_READY;
    }
    if g.hud_gpu_supported && g.hud_gpu_pending_frames > 0 && hud.gpu_ms.is_none() {
        flags |= HUD_FLAG_GPU_PENDING;
    }
    if g.hud_gpu_calibrated {
        flags |= HUD_FLAG_GPU_CALIBRATED;
    }
    if is_capturing() {
        flags |= HUD_FLAG_DETAILED_ACTIVE;
    }
    hud.flags = flags;
    hud
}
