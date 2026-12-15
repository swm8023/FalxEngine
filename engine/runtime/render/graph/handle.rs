use crate::rhi::gpu;
use std::marker::PhantomData;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct TextureTag;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct BufferTag;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RendererListTag;

/// 32-bit typed logical resource handle valid within a single RenderGraph frame.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct RgHandle<T> {
    pub(crate) index: u16,
    pub(crate) generation: u16,
    _marker: PhantomData<fn() -> T>,
}

impl<T> RgHandle<T> {
    pub(crate) const fn new(index: u16, generation: u16) -> Self {
        Self {
            index,
            generation,
            _marker: PhantomData,
        }
    }

    pub const fn index(self) -> u16 {
        self.index
    }

    pub const fn generation(self) -> u16 {
        self.generation
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum RgTextureAspect {
    #[default]
    All,
    Depth,
    Stencil,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct SubresourceRange {
    pub base_mip: u16,
    pub mip_count: u16,
    pub base_layer: u16,
    pub layer_count: u16,
    pub aspect: RgTextureAspect,
}

impl Default for SubresourceRange {
    fn default() -> Self {
        Self::ALL
    }
}

impl SubresourceRange {
    pub const ALL: Self = Self {
        base_mip: 0,
        mip_count: u16::MAX,
        base_layer: 0,
        layer_count: u16::MAX,
        aspect: RgTextureAspect::All,
    };

    pub const fn mip(mip: u16) -> Self {
        Self {
            base_mip: mip,
            mip_count: 1,
            base_layer: 0,
            layer_count: u16::MAX,
            aspect: RgTextureAspect::All,
        }
    }

    pub const fn mip_layer(mip: u16, layer: u16) -> Self {
        Self {
            base_mip: mip,
            mip_count: 1,
            base_layer: layer,
            layer_count: 1,
            aspect: RgTextureAspect::All,
        }
    }

    pub const fn depth_only() -> Self {
        Self {
            base_mip: 0,
            mip_count: u16::MAX,
            base_layer: 0,
            layer_count: u16::MAX,
            aspect: RgTextureAspect::Depth,
        }
    }

    pub const fn stencil_only() -> Self {
        Self {
            base_mip: 0,
            mip_count: u16::MAX,
            base_layer: 0,
            layer_count: u16::MAX,
            aspect: RgTextureAspect::Stencil,
        }
    }

    pub const fn is_whole(self) -> bool {
        self.base_mip == 0
            && self.mip_count == u16::MAX
            && self.base_layer == 0
            && self.layer_count == u16::MAX
            && matches!(self.aspect, RgTextureAspect::All)
    }

    pub fn resolved_mips(self, total_mips: u32) -> (u16, u16) {
        let total = total_mips.max(1) as u16;
        let base = self.base_mip.min(total.saturating_sub(1));
        let count = if self.mip_count == u16::MAX {
            total - base
        } else {
            self.mip_count.min(total - base).max(1)
        };
        (base, count)
    }

    pub fn resolved_layers(self, total_layers: u32) -> (u16, u16) {
        let total = total_layers.max(1) as u16;
        let base = self.base_layer.min(total.saturating_sub(1));
        let count = if self.layer_count == u16::MAX {
            total - base
        } else {
            self.layer_count.min(total - base).max(1)
        };
        (base, count)
    }

    pub fn overlaps(self, other: Self, total_mips: u32, total_layers: u32) -> bool {
        let aspect_overlap = matches!(
            (self.aspect, other.aspect),
            (RgTextureAspect::All, _)
                | (_, RgTextureAspect::All)
                | (RgTextureAspect::Depth, RgTextureAspect::Depth)
                | (RgTextureAspect::Stencil, RgTextureAspect::Stencil)
        );
        if !aspect_overlap {
            return false;
        }
        let (m0, mc0) = self.resolved_mips(total_mips);
        let (m1, mc1) = other.resolved_mips(total_mips);
        let mip_overlap = m0 < m1 + mc1 && m1 < m0 + mc0;
        if !mip_overlap {
            return false;
        }
        let (l0, lc0) = self.resolved_layers(total_layers);
        let (l1, lc1) = other.resolved_layers(total_layers);
        l0 < l1 + lc1 && l1 < l0 + lc0
    }

    pub fn to_view_desc(self) -> gpu::ViewDesc {
        gpu::ViewDesc {
            base_mip: u32::from(self.base_mip),
            mip_count: (self.mip_count != u16::MAX).then_some(u32::from(self.mip_count)),
            base_layer: u32::from(self.base_layer),
            layer_count: (self.layer_count != u16::MAX).then_some(u32::from(self.layer_count)),
            aspect: match self.aspect {
                RgTextureAspect::Depth => gpu::TextureAspect::Depth,
                RgTextureAspect::All | RgTextureAspect::Stencil => gpu::TextureAspect::All,
            },
            dimension: None,
        }
    }
}

/// Compile-time read-access token bound to a specific pass.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgRead<T> {
    pub(crate) handle: RgHandle<T>,
    pub(crate) pass_id: u16,
    pub(crate) subresource: SubresourceRange,
}

impl<T> RgRead<T> {
    pub(crate) const fn new(
        handle: RgHandle<T>,
        pass_id: u16,
        subresource: SubresourceRange,
    ) -> Self {
        Self {
            handle,
            pass_id,
            subresource,
        }
    }

    pub const fn handle(self) -> RgHandle<T> {
        self.handle
    }

    pub const fn subresource(self) -> SubresourceRange {
        self.subresource
    }
}

/// Compile-time write-access token bound to a specific pass.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgWrite<T> {
    pub(crate) handle: RgHandle<T>,
    pub(crate) pass_id: u16,
    pub(crate) subresource: SubresourceRange,
}

impl<T> RgWrite<T> {
    pub(crate) const fn new(
        handle: RgHandle<T>,
        pass_id: u16,
        subresource: SubresourceRange,
    ) -> Self {
        Self {
            handle,
            pass_id,
            subresource,
        }
    }

    pub const fn handle(self) -> RgHandle<T> {
        self.handle
    }

    pub const fn subresource(self) -> SubresourceRange {
        self.subresource
    }
}

/// Compile-time renderer-list read token bound to a specific pass.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgRendererListToken {
    pub(crate) handle: RgHandle<RendererListTag>,
    pub(crate) pass_id: u16,
}

impl RgRendererListToken {
    pub(crate) const fn new(handle: RgHandle<RendererListTag>, pass_id: u16) -> Self {
        Self { handle, pass_id }
    }

    pub const fn handle(self) -> RgHandle<RendererListTag> {
        self.handle
    }
}

/// Receipt returned by one-shot `export_texture` / `export_buffer`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgExported<T> {
    pub(crate) export_index: u16,
    pub(crate) generation: u16,
    _marker: PhantomData<fn() -> T>,
}

impl<T> RgExported<T> {
    pub(crate) const fn new(export_index: u16, generation: u16) -> Self {
        Self {
            export_index,
            generation,
            _marker: PhantomData,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Default)]
pub enum HistoryReuseMode {
    #[default]
    ExactMatch,
    OversizedReuse,
}

/// Persistent cross-frame history handle managed by `HistoryRegistry`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct RgHistorySlot {
    pub(crate) slot_id: u32,
    pub(crate) mode: HistoryReuseMode,
}

impl RgHistorySlot {
    pub const fn slot_id(self) -> u32 {
        self.slot_id
    }

    pub const fn mode(self) -> HistoryReuseMode {
        self.mode
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Default)]
pub enum HistoryFallback {
    #[default]
    Black,
    White,
    Zero,
}

#[derive(Copy, Clone, Debug)]
pub struct ImportedHistoryTexture {
    pub handle: RgHandle<TextureTag>,
    pub is_valid: bool,
    pub allocated_size: [u32; 2],
}
