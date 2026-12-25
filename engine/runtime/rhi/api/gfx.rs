use crate::foundation::{Error, Result, ensure};
use std::{
    any::Any,
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(target_arch = "wasm32")]
use std::rc::Rc as Shared;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc as Shared;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(u64);

impl DeviceId {
    pub fn allocate() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub trait Resource: Any + Send + Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Any + Send + Sync> Resource for T {}
#[cfg(target_arch = "wasm32")]
pub trait Resource: Any {}
#[cfg(target_arch = "wasm32")]
impl<T: Any> Resource for T {}

macro_rules! resource {
    ($name:ident) => {
        resource!(#[derive(Clone)] $name);
    };
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        pub struct $name {
            device: DeviceId,
            raw: Shared<dyn Resource>,
        }

        impl $name {
            pub fn new(device: DeviceId, raw: impl Resource) -> Self {
                Self {
                    device,
                    raw: Shared::new(raw),
                }
            }

            /// True for clones of the same live backend allocation.
            pub fn same_resource(&self, other: &Self) -> bool {
                Shared::ptr_eq(&self.raw, &other.raw)
            }

            /// Stable O(1) identity key for the live backend allocation (used for bind-group cache hashing).
            pub fn resource_key(&self) -> usize {
                Shared::as_ptr(&self.raw) as *const () as usize
            }

            pub fn get<T: Resource>(&self, device: DeviceId) -> Result<&T> {
                ensure(
                    self.device == device,
                    "graphics resource belongs to another device",
                )?;
                (self.raw.as_ref() as &dyn Any)
                    .downcast_ref()
                    .ok_or_else(|| Error("graphics resource has the wrong backend type".into()))
            }
        }
    };
}
pub(crate) use resource;
resource!(Buffer);
resource!(Texture);
resource!(TextureView);
resource!(Sampler);
resource!(Bindings);
resource!(GraphicsPipeline);

/// One acquired image, consumed by presentation or discarded on drop.
pub struct SurfaceImage {
    device: DeviceId,
    raw: Box<dyn Resource>,
}

impl SurfaceImage {
    pub fn new(device: DeviceId, raw: impl Resource) -> Self {
        Self {
            device,
            raw: Box::new(raw),
        }
    }

    pub fn into_raw<T: Resource>(self, device: DeviceId) -> Result<T> {
        ensure(
            self.device == device,
            "surface image belongs to another device",
        )?;
        let raw: Box<dyn Any> = self.raw;
        raw.downcast::<T>()
            .map(|raw| *raw)
            .map_err(|_| Error("surface image has the wrong backend type".into()))
    }
}

impl GraphicsPipeline {
    pub fn same_object(&self, other: &Self) -> bool {
        Shared::ptr_eq(&self.raw, &other.raw)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Format {
    Rgba8,
    Rgba8Srgb,
    Bgra8,
    Bgra8Srgb,
    Depth24,
    Depth24PlusStencil8,
    Depth32Float,
    Rgba16Float,
    Rgb10a2Unorm,
    Rg11b10Ufloat,
    Bc1RgbaUnorm,
    Bc1RgbaUnormSrgb,
    Bc3RgbaUnorm,
    Bc3RgbaUnormSrgb,
    Bc4RUnorm,
    Bc5RgUnorm,
    Bc7RgbaUnorm,
    Bc7RgbaUnormSrgb,
    Astc4x4Unorm,
    Astc4x4UnormSrgb,
    Astc6x6Unorm,
    Astc6x6UnormSrgb,
}

impl Format {
    pub fn is_depth(self) -> bool {
        matches!(
            self,
            Self::Depth24 | Self::Depth24PlusStencil8 | Self::Depth32Float
        )
    }

    pub fn has_stencil(self) -> bool {
        matches!(self, Self::Depth24PlusStencil8)
    }

    pub fn block_dimensions(self) -> (u32, u32) {
        match self {
            Self::Rgba8
            | Self::Rgba8Srgb
            | Self::Bgra8
            | Self::Bgra8Srgb
            | Self::Depth24
            | Self::Depth24PlusStencil8
            | Self::Depth32Float
            | Self::Rgba16Float
            | Self::Rgb10a2Unorm
            | Self::Rg11b10Ufloat => (1, 1),
            Self::Bc1RgbaUnorm
            | Self::Bc1RgbaUnormSrgb
            | Self::Bc3RgbaUnorm
            | Self::Bc3RgbaUnormSrgb
            | Self::Bc4RUnorm
            | Self::Bc5RgUnorm
            | Self::Bc7RgbaUnorm
            | Self::Bc7RgbaUnormSrgb
            | Self::Astc4x4Unorm
            | Self::Astc4x4UnormSrgb => (4, 4),
            Self::Astc6x6Unorm | Self::Astc6x6UnormSrgb => (6, 6),
        }
    }

    pub fn block_byte_size(self) -> u32 {
        match self {
            Self::Rgba8
            | Self::Rgba8Srgb
            | Self::Bgra8
            | Self::Bgra8Srgb
            | Self::Depth24
            | Self::Depth24PlusStencil8
            | Self::Depth32Float
            | Self::Rgb10a2Unorm
            | Self::Rg11b10Ufloat => 4,
            Self::Rgba16Float | Self::Bc1RgbaUnorm | Self::Bc1RgbaUnormSrgb | Self::Bc4RUnorm => 8,
            Self::Bc3RgbaUnorm
            | Self::Bc3RgbaUnormSrgb
            | Self::Bc5RgUnorm
            | Self::Bc7RgbaUnorm
            | Self::Bc7RgbaUnormSrgb
            | Self::Astc4x4Unorm
            | Self::Astc4x4UnormSrgb
            | Self::Astc6x6Unorm
            | Self::Astc6x6UnormSrgb => 16,
        }
    }

    pub fn from_cooked(f: crate::fileloader::cooked::CookedPixelFormat) -> Self {
        use crate::fileloader::cooked::CookedPixelFormat as C;
        match f {
            C::Rgba8Unorm => Self::Rgba8,
            C::Rgba8UnormSrgb => Self::Rgba8Srgb,
            C::Rgba16Float => Self::Rgba16Float,
            C::Bc1RgbaUnorm => Self::Bc1RgbaUnorm,
            C::Bc1RgbaUnormSrgb => Self::Bc1RgbaUnormSrgb,
            C::Bc3RgbaUnorm => Self::Bc3RgbaUnorm,
            C::Bc3RgbaUnormSrgb => Self::Bc3RgbaUnormSrgb,
            C::Bc4RUnorm => Self::Bc4RUnorm,
            C::Bc5RgUnorm => Self::Bc5RgUnorm,
            C::Bc7RgbaUnorm => Self::Bc7RgbaUnorm,
            C::Bc7RgbaUnormSrgb => Self::Bc7RgbaUnormSrgb,
            C::Astc4x4Unorm => Self::Astc4x4Unorm,
            C::Astc4x4UnormSrgb => Self::Astc4x4UnormSrgb,
            C::Astc6x6Unorm => Self::Astc6x6Unorm,
            C::Astc6x6UnormSrgb => Self::Astc6x6UnormSrgb,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dimension {
    D2,
    D2Array,
    D3,
    Cube,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AddressMode {
    Repeat,
    ClampToEdge,
    MirrorRepeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterMode {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerDesc {
    pub address_u: AddressMode,
    pub address_v: AddressMode,
    pub address_w: AddressMode,
    pub mag_filter: FilterMode,
    pub min_filter: FilterMode,
    pub mipmap_filter: FilterMode,
    pub compare: Option<DepthCompare>,
    pub anisotropy: u16,
}

impl Default for SamplerDesc {
    fn default() -> Self {
        Self {
            address_u: AddressMode::Repeat,
            address_v: AddressMode::Repeat,
            address_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            compare: None,
            anisotropy: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureUsage {
    ColorTarget,
    DepthTarget,
    Sampled,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureDescription {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub dimension: Dimension,
    pub format: Format,
    pub usage: TextureUsage,
}

impl TextureDescription {
    pub fn extent(self) -> [u32; 3] {
        [self.width, self.height, self.depth]
    }

    pub fn validate(self) -> Result<()> {
        ensure(
            self.extent().into_iter().all(|size| size > 0),
            "empty texture",
        )?;
        ensure(
            match self.dimension {
                Dimension::D2 => self.depth == 1,
                Dimension::D2Array => self.depth >= 1,
                Dimension::Cube => self.depth == 6,
                Dimension::D3 => true,
            },
            "texture depth does not match dimension",
        )?;
        ensure(
            self.usage == TextureUsage::Sampled || self.dimension == Dimension::D2,
            "render attachments must be 2D",
        )?;
        ensure(
            self.format.is_depth() == (self.usage == TextureUsage::DepthTarget),
            "depth texture format and usage must agree",
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shader {
    Primitive,
    TextureCheck,
}

impl Shader {
    pub const ALL: [Self; 2] = [Self::Primitive, Self::TextureCheck];

    pub fn file_stem(self) -> &'static str {
        match self {
            Self::Primitive => "primitive",
            Self::TextureCheck => "texture-check",
        }
    }

    pub const VERTEX: &'static str = "vertex_main";
    pub const FRAGMENT: &'static str = "fragment_main";
}

#[derive(Clone, Copy)]
pub enum ShaderCode<'a> {
    Wgsl(&'a str),
    Dxil(TrustedDxil<'a>),
    Spirv(TrustedSpirv<'a>),
}

#[derive(Clone, Copy)]
pub struct TrustedDxil<'a> {
    shader: Shader,
    vertex: &'a [u8],
    fragment: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct TrustedSpirv<'a> {
    shader: Shader,
    vertex: &'a [u32],
    fragment: &'a [u32],
}

impl<'a> TrustedSpirv<'a> {
    /// # Safety
    /// Both stages must be valid Vulkan SPIR-V for the corresponding Falx pipeline layout.
    pub unsafe fn new(shader: Shader, vertex: &'a [u32], fragment: &'a [u32]) -> Self {
        Self {
            shader,
            vertex,
            fragment,
        }
    }

    pub fn shader(self) -> Shader {
        self.shader
    }

    pub fn stages(self) -> (&'a [u32], &'a [u32]) {
        (self.vertex, self.fragment)
    }
}

impl<'a> TrustedDxil<'a> {
    /// # Safety
    /// Both blobs must be valid DXIL stages built for the corresponding Falx pipeline layout.
    pub unsafe fn new(shader: Shader, vertex: &'a [u8], fragment: &'a [u8]) -> Self {
        Self {
            shader,
            vertex,
            fragment,
        }
    }

    pub fn shader(self) -> Shader {
        self.shader
    }

    pub fn stages(self) -> (&'a [u8], &'a [u8]) {
        (self.vertex, self.fragment)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BindingKind {
    Texture2D,
    Texture3D,
    Sampler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindingLayout {
    pub binding: u32,
    pub kind: BindingKind,
}

const TEXTURE_CHECK_LAYOUT: &[BindingLayout] = &[
    BindingLayout {
        binding: 0,
        kind: BindingKind::Texture2D,
    },
    BindingLayout {
        binding: 1,
        kind: BindingKind::Texture3D,
    },
    BindingLayout {
        binding: 2,
        kind: BindingKind::Sampler,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexLayout {
    ClipColor,
    Generated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CullMode {
    None,
    Back,
    Front,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Blend {
    Replace,
    Alpha,
    Additive,
    /// Adds RGB (`Src=One, Dst=One`) with `ColorWrites::COLOR`, leaving destination alpha untouched.
    AdditiveRgb,
    Premultiply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topology {
    TriangleList,
    TriangleStrip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DepthCompare {
    Never,
    Less,
    LessEqual,
    Equal,
    GreaterEqual,
    Greater,
    Always,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DepthBias {
    pub constant: i32,
    pub slope_scale: f32,
    pub clamp: f32,
}

impl DepthBias {
    pub const ZERO: Self = Self {
        constant: 0,
        slope_scale: 0.0,
        clamp: 0.0,
    };

    fn canonical_bits(v: f32) -> u32 {
        if v == 0.0 { 0 } else { v.to_bits() }
    }
}

impl PartialEq for DepthBias {
    fn eq(&self, other: &Self) -> bool {
        self.constant == other.constant
            && Self::canonical_bits(self.slope_scale) == Self::canonical_bits(other.slope_scale)
            && Self::canonical_bits(self.clamp) == Self::canonical_bits(other.clamp)
    }
}

impl Eq for DepthBias {}

impl std::hash::Hash for DepthBias {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.constant.hash(state);
        Self::canonical_bits(self.slope_scale).hash(state);
        Self::canonical_bits(self.clamp).hash(state);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StencilOp {
    #[default]
    Keep,
    Zero,
    Replace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StencilFaceState {
    pub compare: DepthCompare,
    pub fail_op: StencilOp,
    pub depth_fail_op: StencilOp,
    pub pass_op: StencilOp,
}

impl Default for StencilFaceState {
    fn default() -> Self {
        Self {
            compare: DepthCompare::Always,
            fail_op: StencilOp::Keep,
            depth_fail_op: StencilOp::Keep,
            pass_op: StencilOp::Keep,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StencilState {
    pub read_mask: u32,
    pub write_mask: u32,
    pub front: StencilFaceState,
    pub back: StencilFaceState,
}

impl Default for StencilState {
    fn default() -> Self {
        Self {
            read_mask: 0xFF,
            write_mask: 0xFF,
            front: StencilFaceState::default(),
            back: StencilFaceState::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepthState {
    pub format: Format,
    pub write: bool,
    pub compare: DepthCompare,
    pub bias: DepthBias,
    pub stencil: Option<StencilState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PipelineDescription {
    pub shader: Shader,
    pub vertex_layout: VertexLayout,
    pub bindings: &'static [BindingLayout],
    pub color: Format,
    pub depth: Option<DepthState>,
    pub topology: Topology,
    pub cull: CullMode,
    pub blend: Blend,
    pub samples: u32,
}

impl PipelineDescription {
    pub fn builtin(shader: Shader, color: Format) -> Self {
        let (vertex_layout, bindings, depth) = match shader {
            Shader::Primitive => (
                VertexLayout::ClipColor,
                &[][..],
                Some(DepthState {
                    format: Format::Depth24,
                    write: true,
                    compare: DepthCompare::Less,
                    bias: DepthBias::ZERO,
                    stencil: None,
                }),
            ),
            Shader::TextureCheck => (VertexLayout::Generated, TEXTURE_CHECK_LAYOUT, None),
        };
        Self {
            shader,
            vertex_layout,
            bindings,
            color,
            depth,
            topology: Topology::TriangleList,
            cull: CullMode::None,
            blend: Blend::Replace,
            samples: 1,
        }
    }
}

pub enum Binding<'a> {
    Texture(&'a TextureView),
    Sampler(&'a Sampler),
}

pub struct FrameTarget {
    pub image: SurfaceImage,
    pub color: TextureView,
    pub format: Format,
    pub size: [u32; 2],
}

pub type Readback<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + 'a>>;

pub trait Device: super::gpu::Device {
    fn create_buffer(&self, size: u64) -> Result<Buffer>;
    fn write_buffer(&self, buffer: &Buffer, bytes: &[u8]) -> Result<()>;
    fn create_texture(&self, description: TextureDescription) -> Result<Texture>;
    fn create_view(&self, texture: &Texture) -> Result<TextureView>;
    fn write_texture(&self, texture: &Texture, rgba: &[u8]) -> Result<()>;
    fn create_sampler(&self) -> Result<Sampler>;
    fn create_pipeline(
        &self,
        description: PipelineDescription,
        shader: ShaderCode<'_>,
    ) -> Result<GraphicsPipeline>;
    fn create_bindings(
        &self,
        pipeline: &GraphicsPipeline,
        bindings: &[Binding<'_>],
    ) -> Result<Bindings>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_handles_check_device_before_unwrapping() {
        let device = DeviceId::allocate();
        let buffer = Buffer::new(device, [1_u32, 2]);
        assert_eq!(*buffer.get::<[u32; 2]>(device).unwrap(), [1, 2]);
        assert!(
            buffer
                .get::<[u32; 2]>(DeviceId::allocate())
                .unwrap_err()
                .0
                .contains("another device")
        );
        assert!(buffer.get::<u32>(device).is_err());
    }

    #[test]
    fn compact_gbuffer_formats_blend_and_depth_bias_metadata() {
        for fmt in [Format::Rgb10a2Unorm, Format::Rg11b10Ufloat] {
            assert!(!fmt.is_depth());
            assert_eq!(fmt.block_dimensions(), (1, 1));
            assert_eq!(fmt.block_byte_size(), 4);
        }
        assert_ne!(Blend::AdditiveRgb, Blend::Additive);
        let bias = DepthBias {
            constant: 2,
            slope_scale: 1.5,
            clamp: 0.0,
        };
        let state = DepthState {
            format: Format::Depth32Float,
            write: true,
            compare: DepthCompare::LessEqual,
            bias,
            stencil: None,
        };
        assert_eq!(state.bias, bias);
        assert_eq!(DepthBias::ZERO, DepthBias::default());
    }

    #[test]
    fn depth24_plus_stencil8_and_stencil_state_metadata() {
        let fmt = Format::Depth24PlusStencil8;
        assert!(fmt.is_depth());
        assert!(fmt.has_stencil());
        assert!(!Format::Depth32Float.has_stencil());
        assert!(!Format::Depth24.has_stencil());
        assert_eq!(fmt.block_dimensions(), (1, 1));
        assert_eq!(fmt.block_byte_size(), 4);

        let write_state = StencilState {
            read_mask: 0x07,
            write_mask: 0x07,
            front: StencilFaceState {
                compare: DepthCompare::Always,
                fail_op: StencilOp::Keep,
                depth_fail_op: StencilOp::Keep,
                pass_op: StencilOp::Replace,
            },
            back: StencilFaceState {
                compare: DepthCompare::Always,
                fail_op: StencilOp::Keep,
                depth_fail_op: StencilOp::Keep,
                pass_op: StencilOp::Replace,
            },
        };
        let test_state = StencilState {
            read_mask: 0x07,
            write_mask: 0x00,
            front: StencilFaceState {
                compare: DepthCompare::Equal,
                fail_op: StencilOp::Keep,
                depth_fail_op: StencilOp::Keep,
                pass_op: StencilOp::Keep,
            },
            back: StencilFaceState {
                compare: DepthCompare::Equal,
                fail_op: StencilOp::Keep,
                depth_fail_op: StencilOp::Keep,
                pass_op: StencilOp::Keep,
            },
        };
        assert_ne!(write_state, test_state);
        assert_eq!(write_state.read_mask, 0x07);
        assert_eq!(write_state.write_mask, 0x07);
    }
}
