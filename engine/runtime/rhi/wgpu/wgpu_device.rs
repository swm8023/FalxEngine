use crate::foundation::{Error, Result, ensure};
use crate::rhi::gfx;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
};

mod gpu_device;

pub struct WgpuDevice {
    id: gfx::DeviceId,
    device: wgpu::Device,
    enabled_features: wgpu::Features,
    limits: wgpu::Limits,
    downlevel: wgpu::DownlevelFlags,
    queue: wgpu::Queue,
    surface: Option<Surface>,
    cache: RefCell<gpu_device::Cache>,
    timeline: gpu_device::Timeline,
    failure: Arc<Mutex<Option<String>>>,
    adapter: String,
    matched_prepass_compare: gfx::DepthCompare,
    transient_attachments: bool,
    load_op_dont_care: bool,
    #[cfg(feature = "profiler")]
    gpu_profiler: RefCell<gpu_device::GpuProfiler>,
    #[cfg(all(windows, feature = "pc-vulkan"))]
    backend: wgpu::Backend,
}

struct Surface {
    raw: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    size: Option<[u32; 2]>,
    present_mode: crate::window::PresentMode,
    supported_present_modes: Vec<crate::window::PresentMode>,
}

fn to_wgpu_present_mode(mode: crate::window::PresentMode) -> wgpu::PresentMode {
    match mode {
        crate::window::PresentMode::VSync => wgpu::PresentMode::Fifo,
        crate::window::PresentMode::Mailbox => wgpu::PresentMode::Mailbox,
        crate::window::PresentMode::Immediate => wgpu::PresentMode::Immediate,
    }
}

fn map_supported_present_modes(raw: &[wgpu::PresentMode]) -> Vec<crate::window::PresentMode> {
    let mut out = Vec::new();
    for mode in raw {
        let mapped = match mode {
            wgpu::PresentMode::Fifo | wgpu::PresentMode::FifoRelaxed => {
                crate::window::PresentMode::VSync
            }
            wgpu::PresentMode::Mailbox => crate::window::PresentMode::Mailbox,
            wgpu::PresentMode::Immediate => crate::window::PresentMode::Immediate,
            _ => continue,
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    if out.is_empty() {
        out.push(crate::window::PresentMode::VSync);
    }
    out
}

fn error(value: impl std::fmt::Display) -> Error {
    Error(value.to_string())
}

fn format(value: gfx::Format) -> wgpu::TextureFormat {
    match value {
        gfx::Format::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
        gfx::Format::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        gfx::Format::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
        gfx::Format::Bgra8Srgb => wgpu::TextureFormat::Bgra8UnormSrgb,
        gfx::Format::Depth24 => wgpu::TextureFormat::Depth24Plus,
        gfx::Format::Depth24PlusStencil8 => wgpu::TextureFormat::Depth24PlusStencil8,
        gfx::Format::Depth32Float => wgpu::TextureFormat::Depth32Float,
        gfx::Format::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        gfx::Format::Rgb10a2Unorm => wgpu::TextureFormat::Rgb10a2Unorm,
        gfx::Format::Rg11b10Ufloat => wgpu::TextureFormat::Rg11b10Ufloat,
        gfx::Format::Bc1RgbaUnorm => wgpu::TextureFormat::Bc1RgbaUnorm,
        gfx::Format::Bc1RgbaUnormSrgb => wgpu::TextureFormat::Bc1RgbaUnormSrgb,
        gfx::Format::Bc3RgbaUnorm => wgpu::TextureFormat::Bc3RgbaUnorm,
        gfx::Format::Bc3RgbaUnormSrgb => wgpu::TextureFormat::Bc3RgbaUnormSrgb,
        gfx::Format::Bc4RUnorm => wgpu::TextureFormat::Bc4RUnorm,
        gfx::Format::Bc5RgUnorm => wgpu::TextureFormat::Bc5RgUnorm,
        gfx::Format::Bc7RgbaUnorm => wgpu::TextureFormat::Bc7RgbaUnorm,
        gfx::Format::Bc7RgbaUnormSrgb => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        gfx::Format::Astc4x4Unorm => wgpu::TextureFormat::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::Unorm,
        },
        gfx::Format::Astc4x4UnormSrgb => wgpu::TextureFormat::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        gfx::Format::Astc6x6Unorm => wgpu::TextureFormat::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::Unorm,
        },
        gfx::Format::Astc6x6UnormSrgb => wgpu::TextureFormat::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
    }
}

fn surface_format(value: wgpu::TextureFormat) -> Result<gfx::Format> {
    match value {
        wgpu::TextureFormat::Rgba8Unorm => Ok(gfx::Format::Rgba8),
        wgpu::TextureFormat::Rgba8UnormSrgb => Ok(gfx::Format::Rgba8Srgb),
        wgpu::TextureFormat::Bgra8Unorm => Ok(gfx::Format::Bgra8),
        wgpu::TextureFormat::Bgra8UnormSrgb => Ok(gfx::Format::Bgra8Srgb),
        _ => Err(error(format!("unsupported surface format: {value:?}"))),
    }
}

impl WgpuDevice {
    /// RenderDoc expects the ID3D12Device or the dispatch table of the VkInstance.
    /// The returned identifier is valid only while this device is alive.
    #[cfg(all(windows, feature = "native-editor"))]
    pub(crate) fn capture_device(&self) -> Option<*mut std::ffi::c_void> {
        use ash::vk::Handle;
        use windows::core::Interface;
        // SAFETY: the HAL objects remain owned by this device. The Vulkan
        // loader defines the first word of a dispatchable handle as its table.
        unsafe {
            if let Some(dx) = self.device.as_hal::<wgpu::hal::api::Dx12>() {
                return Some(dx.raw_device().as_raw());
            }
            let vk = self.device.as_hal::<wgpu::hal::api::Vulkan>()?;
            let instance = vk.shared_instance().raw_instance().handle().as_raw();
            Some(*(instance as *const *mut std::ffi::c_void))
        }
    }

    #[cfg(any(target_os = "android", all(windows, feature = "pc-vulkan")))]
    fn vulkan_instance() -> wgpu::Instance {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        #[cfg(all(windows, feature = "native-editor"))]
        desc.flags.insert(wgpu::InstanceFlags::DEBUG);
        wgpu::Instance::new(desc)
    }

    #[cfg(target_os = "android")]
    /// # Safety
    /// The native window must remain valid until the device and its surface are dropped.
    pub async unsafe fn vulkan(target: wgpu::SurfaceTargetUnsafe) -> Result<Self> {
        let instance = Self::vulkan_instance();
        let surface = unsafe { instance.create_surface_unsafe(target) }.map_err(error)?;
        Self::open(instance, Some(surface), wgpu::Backend::Vulkan).await
    }

    #[cfg(all(windows, feature = "pc-vulkan"))]
    /// # Safety
    /// The native surface handles must remain valid for this device's lifetime.
    pub async unsafe fn vulkan(surface: Option<wgpu::SurfaceTargetUnsafe>) -> Result<Self> {
        let instance = Self::vulkan_instance();
        let surface = surface
            .map(|target| unsafe { instance.create_surface_unsafe(target) })
            .transpose()
            .map_err(error)?;
        Self::open(instance, surface, wgpu::Backend::Vulkan).await
    }

    #[cfg(any(target_os="android",all(windows,feature="pc-vulkan")))]
    pub async fn vulkan_headless() -> Result<Self> {
        Self::open(Self::vulkan_instance(), None, wgpu::Backend::Vulkan).await
    }

    #[cfg(windows)]
    /// # Safety
    /// The native surface handles must remain valid for this device's lifetime.
    pub async unsafe fn dx12(surface: Option<wgpu::SurfaceTargetUnsafe>) -> Result<Self> {
        unsafe { Self::dx12_with_capture(surface, false).await }
    }

    #[cfg(windows)]
    /// # Safety
    /// As for dx12, the caller owns the native window through surface teardown.
    pub async unsafe fn dx12_with_capture(
        surface: Option<wgpu::SurfaceTargetUnsafe>,
        capturing: bool,
    ) -> Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        // RenderDoc owns the DXGI debug interface and can return a dummy
        // IDXGIInfoQueue even on machines without the validation layer.
        if capturing {
            desc.flags.remove(wgpu::InstanceFlags::VALIDATION);
            desc.flags.insert(wgpu::InstanceFlags::DEBUG);
        }
        desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromHwnd;
        // wgpu compiles its own indirect-call validation shaders at device creation.
        // Let system FXC target SM5.1 for those, even when DXC is on PATH.
        // Falx shaders bypass this compiler and still require SM6 DXIL.
        desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
        let instance = wgpu::Instance::new(desc);
        // The native host owns the window until the RHI thread has stopped.
        let surface = surface
            .map(|target| unsafe { instance.create_surface_unsafe(target) })
            .transpose()
            .map_err(error)?;
        Self::open(instance, surface, wgpu::Backend::Dx12).await
    }

    #[cfg(target_arch = "wasm32")]
    pub async fn browser(canvas: web_sys::HtmlCanvasElement) -> Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::BROWSER_WEBGPU;
        let instance = wgpu::Instance::new(desc);
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(error)?;
        Self::open(instance, Some(surface), wgpu::Backend::BrowserWebGpu).await
    }

    #[cfg(windows)]
    fn supports_dxil(device: &wgpu::Device) -> bool {
        use windows::Win32::Graphics::Direct3D12::{
            D3D_SHADER_MODEL_6_0, D3D12_FEATURE_DATA_SHADER_MODEL, D3D12_FEATURE_SHADER_MODEL,
        };
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: D3D_SHADER_MODEL_6_0,
        };
        // SAFETY: The HAL guard keeps the device alive. The query only writes
        // the matching feature data structure and does not change device state.
        unsafe {
            let Some(dx) = device.as_hal::<wgpu::hal::api::Dx12>() else {
                return false;
            };
            dx.raw_device()
                .CheckFeatureSupport(
                    D3D12_FEATURE_SHADER_MODEL,
                    std::ptr::from_mut(&mut model).cast(),
                    size_of_val(&model) as u32,
                )
                .is_ok()
                && model.HighestShaderModel == D3D_SHADER_MODEL_6_0
        }
    }

    async fn open(
        instance: wgpu::Instance,
        surface: Option<wgpu::Surface<'static>>,
        backend: wgpu::Backend,
    ) -> Result<Self> {
        // Pin offline measurements to the same physical GPU across backends.
        // Never change the windowed host or silently substitute another adapter.
        #[cfg(all(windows, feature = "profiler"))]
        if surface.is_none()
            && let Ok(name) = std::env::var("FALX_VERIFY_ADAPTER")
        {
            let adapter = instance
                .enumerate_adapters(wgpu::Backends::all())
                .await
                .into_iter()
                .find(|a| {
                    let info = a.get_info();
                    info.backend == backend && info.name == name
                })
                .ok_or_else(|| error(format!("{backend:?} adapter not found: {name}")))?;
            let (device, queue) = Self::request_device(&adapter, backend).await?;
            if backend == wgpu::Backend::Dx12 && !Self::supports_dxil(&device) {
                return Err(error(format!("{name} does not support Shader Model 6.0")));
            }
            return Self::from_device(adapter, device, queue, None);
        }
        #[cfg(windows)]
        if backend == wgpu::Backend::Dx12 {
            // With FXC, wgpu also exposes SM5.1-only adapters. Preserve the
            // default adapter order and skip those before loading any DXIL.
            let mut first_error = None;
            for adapter in instance.enumerate_adapters(wgpu::Backends::DX12).await {
                if surface
                    .as_ref()
                    .is_some_and(|s| !adapter.is_surface_supported(s))
                {
                    continue;
                }
                // An older adapter may fail the device limits before we can
                // query its shader model. Do not hide failures behind WARP.
                if first_error.is_some() && adapter.get_info().device_type == wgpu::DeviceType::Cpu
                {
                    continue;
                }
                let (device, queue) = match Self::request_device(&adapter, backend).await {
                    Ok(pair) => pair,
                    Err(e) => {
                        first_error.get_or_insert(e);
                        continue;
                    }
                };
                if Self::supports_dxil(&device) {
                    return Self::from_device(adapter, device, queue, surface);
                }
            }
            return Err(first_error
                .unwrap_or_else(|| error("DirectX 12 需要支持 Shader Model 6.0 的显卡和驱动")));
        }
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: surface.as_ref(),
                // A browser may otherwise select the integrated GPU even on a
                // workstation with a discrete adapter. This is a hint, not a
                // requirement: WebGPU can still return its default device.
                #[cfg(target_arch = "wasm32")]
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .map_err(|e| error(format!("{backend:?} adapter: {e}")))?;
        let (device, queue) = Self::request_device(&adapter, backend).await?;
        Self::from_device(adapter, device, queue, surface)
    }

    async fn request_device(
        adapter: &wgpu::Adapter,
        backend: wgpu::Backend,
    ) -> Result<(wgpu::Device, wgpu::Queue)> {
        let info = adapter.get_info();
        ensure(info.backend == backend, "unexpected graphics backend")?;
        let adapter_features = adapter.features();
        let mut required_features =
            if matches!(backend, wgpu::Backend::Dx12 | wgpu::Backend::Vulkan) {
                wgpu::Features::PASSTHROUGH_SHADERS
            } else {
                wgpu::Features::empty()
            };
        if adapter_features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC) {
            required_features |= wgpu::Features::TEXTURE_COMPRESSION_BC;
        }
        if adapter_features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC) {
            required_features |= wgpu::Features::TEXTURE_COMPRESSION_ASTC;
        }
        if adapter_features.contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE) {
            required_features |= wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        }
        #[cfg(feature = "profiler")]
        if adapter_features.contains(wgpu::Features::TIMESTAMP_QUERY) {
            required_features |= wgpu::Features::TIMESTAMP_QUERY;
        }
        // Five color attachments (`SceneColor` + 4x32-bit GBuffer) use 20-24 B/px physically,
        // while WebGPU's `target_pixel_byte_cost` bills each Rg11b10/Rgba16F/Rgb10a2/Rgba8
        // target at 8 B/sample (5 * 8 = 40). Request 40 when supported while keeping sampled
        // textures at the portable 16-texture WebGPU baseline.
        let supported = adapter.limits();
        let mut required_limits = wgpu::Limits::default();
        if supported.max_color_attachments >= 5
            && supported.max_color_attachment_bytes_per_sample >= 40
        {
            required_limits.max_color_attachment_bytes_per_sample = 40;
        }
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Falx device"),
                required_features,
                required_limits,
                // On DX12, smaller heap blocks avoid severe GPU stalls when render
                // targets are allocated after uploading the scene's mesh data.
                memory_hints: if backend == wgpu::Backend::Dx12 {
                    wgpu::MemoryHints::MemoryUsage
                } else {
                    wgpu::MemoryHints::default()
                },
                ..Default::default()
            })
            .await
            .map_err(|e| error(format!("{backend:?} ({}): {e}", info.name)))
    }

    fn from_device(
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface: Option<wgpu::Surface<'static>>,
    ) -> Result<Self> {
        let info = adapter.get_info();
        // Snapshot the features and limits actually granted to this device.
        // WebGPU would otherwise cross into JS for each resource and draw.
        let enabled_features = device.features();
        let downlevel = adapter.get_downlevel_capabilities().flags;
        let limits = device.limits();
        #[cfg(feature = "profiler")]
        let timestamp_query = enabled_features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let timeline = gpu_device::Timeline::default();
        let failure = Arc::new(Mutex::new(None));
        let failure_on_error = Arc::clone(&failure);
        let signal_on_error = timeline.signal();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            failure_on_error
                .lock()
                .unwrap()
                .get_or_insert_with(|| e.to_string());
            signal_on_error.wake();
        }));
        let failure_on_loss = Arc::clone(&failure);
        let signal_on_loss = timeline.signal();
        device.set_device_lost_callback(move |reason, message| {
            *failure_on_loss.lock().unwrap() =
                Some(format!("GPU device lost ({reason:?}): {message}"));
            signal_on_loss.wake();
        });
        let surface = surface
            .map(|raw| {
                let mut config = raw
                    .get_default_config(&adapter, 1, 1)
                    .ok_or_else(|| error("no compatible presentation configuration"))?;
                config.present_mode = wgpu::PresentMode::Fifo;
                let caps = raw.get_capabilities(&adapter);
                let supported_present_modes = map_supported_present_modes(&caps.present_modes);
                let supported = caps.formats;
                let unorm = config.format.remove_srgb_suffix();
                if supported.contains(&unorm) && surface_format(unorm).is_ok() {
                    config.format = unorm;
                } else if surface_format(config.format).is_err() {
                    config.format = supported
                        .into_iter()
                        .find(|format| surface_format(*format).is_ok())
                        .ok_or_else(|| error("no supported 8-bit presentation format"))?;
                }
                surface_format(config.format)?;
                Ok::<_, Error>(Surface {
                    raw,
                    config,
                    size: None,
                    present_mode: crate::window::PresentMode::VSync,
                    supported_present_modes,
                })
            })
            .transpose()?;
        let adapter_name = if info.name.is_empty() {
            format!("{:?}", info.backend)
        } else {
            format!("{:?}: {}", info.backend, info.name)
        };
        #[cfg(feature = "profiler")]
        let gpu_profiler = RefCell::new(gpu_device::GpuProfiler::new(
            &device,
            &queue,
            &adapter_name,
            timestamp_query,
        ));
        Ok(Self {
            id: gfx::DeviceId::allocate(),
            device,
            enabled_features,
            limits,
            downlevel,
            queue,
            surface,
            cache: RefCell::default(),
            timeline,
            failure,
            adapter: adapter_name,
            // On this Windows Vulkan device even two identical indexed
            // quads can lose the last writer with fixed-function Equal.
            // See indirect_gpu::vulkan_equal_depth_export. Other devices
            // and all general Equal pipeline descriptors remain untouched.
            matched_prepass_compare: if cfg!(windows)
                && info.backend == wgpu::Backend::Vulkan
                && (info.vendor, info.device) == (0x8086, 0x7d67)
            {
                gfx::DepthCompare::LessEqual
            } else {
                gfx::DepthCompare::Equal
            },
            transient_attachments: info.transient_saves_memory == Some(true),
            load_op_dont_care: !cfg!(target_arch = "wasm32"),
            #[cfg(feature = "profiler")]
            gpu_profiler,
            #[cfg(all(windows, feature = "pc-vulkan"))]
            backend: info.backend,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter
    }

    pub fn check(&self) -> Result<()> {
        match self.failure.lock().unwrap().as_ref() {
            Some(message) => Err(error(message)),
            None => Ok(()),
        }
    }

    #[cfg(any(windows, target_os = "android"))]
    pub fn wait_idle(&self) -> Result<()> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(error)?;
        self.check()
    }
}

#[cfg(any(windows, target_os = "android"))]
pub use wgpu::{SurfaceTargetUnsafe, rwh};
