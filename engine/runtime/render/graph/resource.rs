use crate::rhi::{gfx, gpu};
use std::ops::{BitOr, BitOrAssign};

/// Virtual texture geometry & format descriptor; usage flags are deduced automatically.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgTextureDesc {
    pub size: [u32; 3],
    pub dimension: gfx::Dimension,
    pub format: gfx::Format,
    pub mip_levels: u32,
    pub samples: u32,
    pub extra_usage: gpu::TextureUsage,
}

impl RgTextureDesc {
    pub const fn d2(width: u32, height: u32, format: gfx::Format) -> Self {
        Self {
            size: [width, height, 1],
            dimension: gfx::Dimension::D2,
            format,
            mip_levels: 1,
            samples: 1,
            extra_usage: gpu::TextureUsage::empty(),
        }
    }

    pub const fn cube(size: u32, format: gfx::Format) -> Self {
        Self {
            size: [size, size, 6],
            dimension: gfx::Dimension::Cube,
            format,
            mip_levels: 1,
            samples: 1,
            extra_usage: gpu::TextureUsage::empty(),
        }
    }

    pub const fn with_mips(mut self, mip_levels: u32) -> Self {
        self.mip_levels = mip_levels;
        self
    }

    pub const fn with_samples(mut self, samples: u32) -> Self {
        self.samples = samples;
        self
    }

    pub const fn with_layers(mut self, layers: u32) -> Self {
        self.size[2] = layers;
        self
    }

    pub const fn with_extra_usage(mut self, usage: gpu::TextureUsage) -> Self {
        self.extra_usage = usage;
        self
    }

    pub fn to_gpu_desc(self, usage: gpu::TextureUsage) -> gpu::TextureDesc {
        gpu::TextureDesc {
            size: self.size,
            dimension: self.dimension,
            format: self.format,
            usage,
            mip_levels: self.mip_levels.max(1),
            samples: self.samples.max(1),
        }
    }

    pub fn is_depth_format(self) -> bool {
        matches!(self.format, gfx::Format::Depth24 | gfx::Format::Depth32Float)
    }

    pub fn estimated_bytes(self) -> u64 {
        let bpp: u64 = match self.format {
            gfx::Format::Rgba8
            | gfx::Format::Rgba8Srgb
            | gfx::Format::Bgra8
            | gfx::Format::Bgra8Srgb
            | gfx::Format::Depth24
            | gfx::Format::Depth32Float
            | gfx::Format::Rgb10a2Unorm
            | gfx::Format::Rg11b10Ufloat => 4,
            gfx::Format::Rgba16Float => 8,
            gfx::Format::Bc1RgbaUnorm | gfx::Format::Bc1RgbaUnormSrgb | gfx::Format::Bc4RUnorm => 1,
            _ => 2,
        };
        let mut total = 0_u64;
        let mut w = u64::from(self.size[0].max(1));
        let mut h = u64::from(self.size[1].max(1));
        let layers = u64::from(self.size[2].max(1));
        let samples = u64::from(self.samples.max(1));
        for _ in 0..self.mip_levels.max(1) {
            total += w * h * layers * samples * bpp;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        total
    }
}

/// Virtual buffer descriptor; usage flags are deduced automatically.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgBufferDesc {
    pub size: u64,
    pub extra_usage: gpu::BufferUsage,
}

impl RgBufferDesc {
    pub const fn new(size: u64) -> Self {
        Self {
            size,
            extra_usage: gpu::BufferUsage::empty(),
        }
    }

    pub const fn with_extra_usage(mut self, usage: gpu::BufferUsage) -> Self {
        self.extra_usage = usage;
        self
    }
}

/// Physical buffer slice returned by RenderGraph execution & sub-allocated Buffer Pool.
#[derive(Clone)]
pub struct RgBufferSlice {
    pub buffer: gfx::Buffer,
    pub offset: u64,
    pub size: u64,
}

impl std::fmt::Debug for RgBufferSlice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RgBufferSlice")
            .field("offset", &self.offset)
            .field("size", &self.size)
            .finish()
    }
}

impl RgBufferSlice {
    pub fn as_binding(&self) -> gpu::Binding<'_> {
        gpu::Binding::BufferSlice {
            buffer: &self.buffer,
            offset: self.offset,
            size: Some(self.size),
        }
    }
}

/// Bitflag resource synchronization state supporting read-state merging and layout validation.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct ResourceStateFlags(u32);

impl ResourceStateFlags {
    pub const UNDEFINED: Self = Self(0);

    // Read states (combinable when layouts are compatible)
    pub const VERTEX_BUFFER: Self = Self(1 << 0);
    pub const INDEX_BUFFER: Self = Self(1 << 1);
    pub const INDIRECT_ARGS: Self = Self(1 << 2);
    pub const UNIFORM_BUFFER: Self = Self(1 << 3);
    pub const SHADER_READ_VS: Self = Self(1 << 4);
    pub const SHADER_READ_PS: Self = Self(1 << 5);
    pub const SHADER_READ_CS: Self = Self(1 << 6);
    pub const INPUT_ATTACHMENT: Self = Self(1 << 7);
    pub const DEPTH_STENCIL_READ: Self = Self(1 << 8);
    pub const COPY_SRC: Self = Self(1 << 9);
    pub const PRESENT: Self = Self(1 << 10);

    // Write / read-write states (exclusive unless explicitly allowed)
    pub const COLOR_ATTACHMENT_WRITE: Self = Self(1 << 16);
    pub const COLOR_ATTACHMENT_FETCH_RW: Self = Self(1 << 17);
    pub const DEPTH_STENCIL_WRITE: Self = Self(1 << 18);
    pub const STORAGE_WRITE_CS: Self = Self(1 << 19);
    pub const STORAGE_WRITE_PS: Self = Self(1 << 20);
    pub const STORAGE_READ_WRITE_CS: Self = Self(1 << 21);
    pub const STORAGE_READ_WRITE_PS: Self = Self(1 << 22);
    pub const COPY_DST: Self = Self(1 << 23);

    const ALL_READ_MASK: u32 = (1 << 11) - 1;
    const ALL_WRITE_MASK: u32 = 0xFF << 16;
    const ALL_SHADER_READ_MASK: u32 =
        Self::SHADER_READ_VS.0 | Self::SHADER_READ_PS.0 | Self::SHADER_READ_CS.0;
    const ALL_UAV_MASK: u32 = Self::STORAGE_WRITE_CS.0
        | Self::STORAGE_WRITE_PS.0
        | Self::STORAGE_READ_WRITE_CS.0
        | Self::STORAGE_READ_WRITE_PS.0;

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    pub const fn has_write(self) -> bool {
        (self.0 & Self::ALL_WRITE_MASK) != 0
    }

    pub const fn is_read_only(self) -> bool {
        self.0 != 0 && !self.has_write()
    }

    pub const fn is_uav(self) -> bool {
        (self.0 & Self::ALL_UAV_MASK) != 0
    }

    pub const fn is_shader_read(self) -> bool {
        (self.0 & Self::ALL_SHADER_READ_MASK) != 0
    }

    pub const fn is_tile_attachment_only(self) -> bool {
        let allowed = Self::COLOR_ATTACHMENT_WRITE.0
            | Self::COLOR_ATTACHMENT_FETCH_RW.0
            | Self::DEPTH_STENCIL_WRITE.0
            | Self::DEPTH_STENCIL_READ.0
            | Self::INPUT_ATTACHMENT.0;
        self.0 != 0 && (self.0 & !allowed) == 0
    }

    pub fn layout_group(self, is_depth: bool) -> Result<TextureLayoutGroup, &'static str> {
        if self.is_empty() {
            return Ok(TextureLayoutGroup::Undefined);
        }
        if self.contains(Self::PRESENT) {
            if self.0 == Self::PRESENT.0 {
                return Ok(TextureLayoutGroup::Present);
            }
            return Err("PRESENT state cannot be combined with other texture states");
        }
        if self.contains(Self::COPY_SRC) {
            if self.0 == Self::COPY_SRC.0 {
                return Ok(TextureLayoutGroup::TransferSrc);
            }
            return Err("COPY_SRC cannot be combined with other texture states in the same pass");
        }
        if self.contains(Self::COPY_DST) {
            if self.0 == Self::COPY_DST.0 {
                return Ok(TextureLayoutGroup::TransferDst);
            }
            return Err("COPY_DST cannot be combined with other texture states in the same pass");
        }
        if self.is_uav() {
            if (self.0 & !Self::ALL_UAV_MASK) == 0 {
                return Ok(TextureLayoutGroup::General);
            }
            return Err("UAV storage state cannot be mixed with incompatible texture states");
        }
        if self.contains(Self::COLOR_ATTACHMENT_FETCH_RW) {
            if (self.0
                & !(Self::COLOR_ATTACHMENT_FETCH_RW.0
                    | Self::COLOR_ATTACHMENT_WRITE.0
                    | Self::INPUT_ATTACHMENT.0))
                == 0
            {
                return Ok(TextureLayoutGroup::ColorAttachment);
            }
            return Err("COLOR_ATTACHMENT_FETCH_RW cannot be mixed with non-attachment states");
        }
        if self.contains(Self::COLOR_ATTACHMENT_WRITE) {
            if self.0 == Self::COLOR_ATTACHMENT_WRITE.0 {
                return Ok(TextureLayoutGroup::ColorAttachment);
            }
            return Err("COLOR_ATTACHMENT_WRITE conflicts with simultaneous read/write states");
        }
        if self.contains(Self::DEPTH_STENCIL_WRITE) {
            if self.0 == Self::DEPTH_STENCIL_WRITE.0 {
                return Ok(TextureLayoutGroup::DepthStencilWrite);
            }
            return Err("DEPTH_STENCIL_WRITE conflicts with simultaneous read/write states");
        }
        if self.contains(Self::DEPTH_STENCIL_READ) {
            let allowed =
                Self::DEPTH_STENCIL_READ.0 | Self::ALL_SHADER_READ_MASK | Self::INPUT_ATTACHMENT.0;
            if (self.0 & !allowed) == 0 {
                return Ok(TextureLayoutGroup::DepthStencilReadOnly);
            }
            return Err("DEPTH_STENCIL_READ can only combine with shader or input attachment reads");
        }
        if (self.0 & Self::ALL_READ_MASK) != 0 && !self.has_write() {
            return Ok(if is_depth {
                TextureLayoutGroup::DepthStencilReadOnly
            } else {
                TextureLayoutGroup::ShaderReadOnly
            });
        }
        Err("unsupported texture state combination")
    }

    pub fn to_texture_usage(self) -> gpu::TextureUsage {
        let mut usage = gpu::TextureUsage::empty();
        if self.intersects(
            Self::COLOR_ATTACHMENT_WRITE
                | Self::COLOR_ATTACHMENT_FETCH_RW
                | Self::DEPTH_STENCIL_WRITE
                | Self::DEPTH_STENCIL_READ
                | Self::INPUT_ATTACHMENT,
        ) {
            usage |= gpu::TextureUsage::RENDER_ATTACHMENT;
        }
        if self.is_shader_read() {
            usage |= gpu::TextureUsage::SAMPLED;
        }
        if self.is_uav() {
            usage |= gpu::TextureUsage::STORAGE;
        }
        if self.contains(Self::COPY_SRC) {
            usage |= gpu::TextureUsage::COPY_SRC;
        }
        if self.contains(Self::COPY_DST) {
            usage |= gpu::TextureUsage::COPY_DST;
        }
        usage
    }

    pub fn to_buffer_usage(self) -> gpu::BufferUsage {
        let mut usage = gpu::BufferUsage::empty();
        if self.contains(Self::VERTEX_BUFFER) {
            usage |= gpu::BufferUsage::VERTEX;
        }
        if self.contains(Self::INDEX_BUFFER) {
            usage |= gpu::BufferUsage::INDEX;
        }
        if self.contains(Self::INDIRECT_ARGS) {
            usage |= gpu::BufferUsage::INDIRECT;
        }
        if self.contains(Self::UNIFORM_BUFFER) {
            usage |= gpu::BufferUsage::UNIFORM;
        }
        if self.is_shader_read() || self.is_uav() {
            usage |= gpu::BufferUsage::STORAGE;
        }
        if self.contains(Self::COPY_SRC) {
            usage |= gpu::BufferUsage::COPY_SRC;
        }
        if self.contains(Self::COPY_DST) {
            usage |= gpu::BufferUsage::COPY_DST;
        }
        usage
    }
}

impl BitOr for ResourceStateFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for ResourceStateFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum TextureLayoutGroup {
    Undefined,
    ColorAttachment,
    DepthStencilWrite,
    DepthStencilReadOnly,
    ShaderReadOnly,
    General,
    TransferSrc,
    TransferDst,
    Present,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum FetchKind {
    /// Fullscreen / single-layer read-write without same-pass overlapping primitive self-dependency.
    SingleLayer,
    /// Multi-primitive overlapping programmable blending requiring hardware rasterization-order fetch.
    OrderedOverlap,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AttachmentAccess<T> {
    WriteClear(T),
    WriteOverwrite,
    ReadModifyWrite,
    FetchReadWrite(FetchKind),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum AccessMode {
    Read,
    Write,
    ReadWrite,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ExtractTarget {
    Receipt(u16),
    History(u32),
}

#[derive(Clone)]
pub enum TextureBacking {
    Transient {
        desc: RgTextureDesc,
        deduced_usage: gpu::TextureUsage,
    },
    External {
        texture: Option<gfx::Texture>,
        view: gfx::TextureView,
        desc: RgTextureDesc,
        initial_state: ResourceStateFlags,
        final_state: ResourceStateFlags,
        history_slot: Option<u32>,
    },
    Extracted {
        desc: RgTextureDesc,
        deduced_usage: gpu::TextureUsage,
        final_state: ResourceStateFlags,
        target: ExtractTarget,
    },
}

#[derive(Clone)]
pub struct TextureNode {
    pub name: String,
    pub backing: TextureBacking,
    pub first_use_pass: u32,
    pub last_use_pass: u32,
    pub first_rp_group: u32,
    pub last_rp_group: u32,
    pub is_culled: bool,
    pub has_written: bool,
    pub memoryless_eligible: bool,
    pub is_memoryless: bool,
    pub pool_slot_id: Option<u32>,
    pub physical_texture: Option<gfx::Texture>,
    pub physical_view: Option<gfx::TextureView>,
    /// Set when `FetchReadWrite(SingleLayer)` is lowered to Ping-Pong in `Compile`.
    pub ping_pong_source: Option<u16>,
}

impl TextureNode {
    pub fn desc(&self) -> RgTextureDesc {
        match &self.backing {
            TextureBacking::Transient { desc, .. }
            | TextureBacking::External { desc, .. }
            | TextureBacking::Extracted { desc, .. } => *desc,
        }
    }

    pub fn is_external_or_extracted(&self) -> bool {
        matches!(
            self.backing,
            TextureBacking::External { .. } | TextureBacking::Extracted { .. }
        )
    }

    pub fn is_transient(&self) -> bool {
        matches!(self.backing, TextureBacking::Transient { .. })
    }

    pub fn initial_state(&self) -> ResourceStateFlags {
        match &self.backing {
            TextureBacking::External { initial_state, .. } => *initial_state,
            TextureBacking::Transient { .. } | TextureBacking::Extracted { .. } => {
                ResourceStateFlags::UNDEFINED
            }
        }
    }

    pub fn final_state(&self) -> Option<ResourceStateFlags> {
        match &self.backing {
            TextureBacking::External { final_state, .. }
            | TextureBacking::Extracted { final_state, .. } => Some(*final_state),
            TextureBacking::Transient { .. } => None,
        }
    }

    pub fn deduced_usage(&self) -> gpu::TextureUsage {
        match &self.backing {
            TextureBacking::Transient { deduced_usage, .. }
            | TextureBacking::Extracted { deduced_usage, .. } => *deduced_usage,
            TextureBacking::External { desc, .. } => desc.extra_usage,
        }
    }

    pub(crate) fn allocation_usage(&self) -> gpu::TextureUsage {
        let usage = self.deduced_usage();
        if usage.is_empty() {
            gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED
        } else {
            usage
        }
    }
}

#[derive(Clone)]
pub enum BufferBacking {
    Transient {
        desc: RgBufferDesc,
        deduced_usage: gpu::BufferUsage,
    },
    External {
        slice: RgBufferSlice,
        initial_state: ResourceStateFlags,
        final_state: ResourceStateFlags,
    },
    Extracted {
        desc: RgBufferDesc,
        deduced_usage: gpu::BufferUsage,
        final_state: ResourceStateFlags,
        export_index: u16,
    },
}

#[derive(Clone)]
pub struct BufferNode {
    pub name: String,
    pub backing: BufferBacking,
    pub first_use_pass: u32,
    pub last_use_pass: u32,
    pub is_culled: bool,
    pub has_written: bool,
    pub pool_slot_id: Option<u32>,
    pub pool_offset: u64,
    pub physical: Option<RgBufferSlice>,
}

impl BufferNode {
    pub fn size(&self) -> u64 {
        match &self.backing {
            BufferBacking::Transient { desc, .. } | BufferBacking::Extracted { desc, .. } => {
                desc.size
            }
            BufferBacking::External { slice, .. } => slice.size,
        }
    }

    pub fn is_transient(&self) -> bool {
        matches!(self.backing, BufferBacking::Transient { .. })
    }

    pub fn is_external_or_extracted(&self) -> bool {
        matches!(
            self.backing,
            BufferBacking::External { .. } | BufferBacking::Extracted { .. }
        )
    }

    pub fn initial_state(&self) -> ResourceStateFlags {
        match &self.backing {
            BufferBacking::External { initial_state, .. } => *initial_state,
            BufferBacking::Transient { .. } | BufferBacking::Extracted { .. } => {
                ResourceStateFlags::UNDEFINED
            }
        }
    }

    pub fn final_state(&self) -> Option<ResourceStateFlags> {
        match &self.backing {
            BufferBacking::External { final_state, .. }
            | BufferBacking::Extracted { final_state, .. } => Some(*final_state),
            BufferBacking::Transient { .. } => None,
        }
    }

    pub fn deduced_usage(&self) -> gpu::BufferUsage {
        match &self.backing {
            BufferBacking::Transient { deduced_usage, .. }
            | BufferBacking::Extracted { deduced_usage, .. } => *deduced_usage,
            BufferBacking::External { .. } => gpu::BufferUsage::empty(),
        }
    }
}

#[cfg(test)]
mod compact_format_tests {
    use super::*;

    #[test]
    fn compact_gbuffer_formats_estimate_four_bytes_per_pixel() {
        assert_eq!(
            RgTextureDesc::d2(64, 32, gfx::Format::Rgb10a2Unorm).estimated_bytes(),
            64 * 32 * 4
        );
        assert_eq!(
            RgTextureDesc::d2(64, 32, gfx::Format::Rg11b10Ufloat).estimated_bytes(),
            64 * 32 * 4
        );
    }
}
