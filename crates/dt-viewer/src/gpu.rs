//! Opening the GPU for a chosen backend, and the surface frames are drawn to. The window app and
//! the browser embedding both start here, so they fall back to WebGL2 by the same rule.

use anyhow::{Context, Result};
use dt_renderer::Tier;

/// Graphics API to draw with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, serde::Deserialize)]
#[value(rename_all = "lower")]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// WebGPU, or WebGL2 where WebGPU has no usable device.
    #[default]
    Auto,
    /// WebGPU only; opening fails without it.
    WebGpu,
    /// WebGL2. Natively the same code path runs on the platform's own API, limited to what WebGL2
    /// has.
    WebGl,
}

/// An open device and the surface it presents to, if one was asked for.
pub struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub surface: Option<wgpu::Surface<'static>>,
}

impl Gpu {
    /// Opens `backend`. `instance` describes the wgpu instance (its `backends` are set here for the
    /// browser) and `surface` makes the surface, if any. Both can be called twice when `Auto`
    /// falls back.
    pub async fn open(
        backend: Backend,
        instance: impl Fn() -> wgpu::InstanceDescriptor,
        surface: impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>>,
    ) -> Result<Self> {
        let mut reason = String::new();
        if backend != Backend::WebGl {
            match Self::open_core(&instance, &surface).await {
                Ok(gpu) => return Ok(gpu),
                Err(e) if backend == Backend::WebGpu => return Err(e.context("WebGPU")),
                Err(e) => {
                    log::warn!("no usable WebGPU device ({e:#}); drawing with WebGL2");
                    reason = format!(", after WebGPU failed ({e:#})");
                }
            }
        }
        Self::open_webgl(&instance, &surface)
            .await
            .with_context(|| format!("WebGL2{reason}"))
    }

    async fn open_core(
        instance: &impl Fn() -> wgpu::InstanceDescriptor,
        surface: &impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>>,
    ) -> Result<Self> {
        #[allow(unused_mut)]
        let mut desc = instance();
        #[cfg(target_arch = "wasm32")]
        {
            desc.backends = wgpu::Backends::BROWSER_WEBGPU;
        }
        let instance = wgpu::Instance::new(desc);
        // A canvas keeps the first context type it is given, so in the browser the surface is made
        // only once a device exists; until then the canvas stays free for WebGL2.
        #[cfg(target_arch = "wasm32")]
        let adapter = request_adapter(&instance, None).await.map_err(|_| {
            anyhow::anyhow!("the browser gives no WebGPU adapter; it needs https or localhost and a supported GPU")
        })?;
        #[cfg(not(target_arch = "wasm32"))]
        let made = surface(&instance)?;
        #[cfg(not(target_arch = "wasm32"))]
        let adapter = request_adapter(&instance, made.as_ref()).await?;
        let (device, queue) = device_with(&adapter, wgpu::Limits::default()).await?;
        #[cfg(target_arch = "wasm32")]
        let made = surface(&instance)?;
        Ok(Self {
            adapter,
            device,
            queue,
            surface: made,
        })
    }

    async fn open_webgl(
        instance: &impl Fn() -> wgpu::InstanceDescriptor,
        surface: &impl Fn(&wgpu::Instance) -> Result<Option<wgpu::Surface<'static>>>,
    ) -> Result<Self> {
        #[allow(unused_mut)]
        let mut desc = instance();
        #[cfg(target_arch = "wasm32")]
        {
            desc.backends = wgpu::Backends::GL;
        }
        let instance = wgpu::Instance::new(desc);
        // The WebGL2 adapter belongs to a canvas context, so the surface comes first.
        let made = surface(&instance)?;
        let adapter = request_adapter(&instance, made.as_ref()).await?;
        let limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        let (device, queue) = device_with(&adapter, limits).await?;
        Ok(Self {
            adapter,
            device,
            queue,
            surface: made,
        })
    }

    pub fn tier(&self) -> Tier {
        Tier::of(&self.device)
    }
}

async fn request_adapter(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<wgpu::Adapter> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .context("no GPU adapter")?;
    let info = adapter.get_info();
    log::info!("adapter: {} ({:?}, {})", info.name, info.backend, info.driver_info);
    Ok(adapter)
}

async fn device_with(adapter: &wgpu::Adapter, limits: wgpu::Limits) -> Result<(wgpu::Device, wgpu::Queue)> {
    Ok(adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: None,
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        })
        .await?)
}

/// A high-performance adapter and a device with WebGPU default limits.
pub async fn request_device(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let adapter = request_adapter(instance, surface).await?;
    device_with(&adapter, wgpu::Limits::default()).await
}

/// A surface with its configuration.
pub struct Screen {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// sRGB format frames are drawn in.
    pub format: wgpu::TextureFormat,
}

impl Screen {
    pub fn new(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        size: (u32, u32),
    ) -> Result<Self> {
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb};
        // WebGPU canvases take only the plain formats and are drawn through an sRGB view; GL
        // surfaces have no views in another format and offer the sRGB format itself.
        let views = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS);
        let wanted = if views {
            [Bgra8Unorm, Rgba8Unorm]
        } else {
            [Bgra8UnormSrgb, Rgba8UnormSrgb]
        };
        let formats = surface.get_capabilities(adapter).formats;
        let format = formats
            .iter()
            .copied()
            .find(|f| wanted.contains(f))
            .with_context(|| format!("surface has none of {wanted:?}, only {formats:?}"))?;
        let view = format.add_srgb_suffix();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: if views { vec![view] } else { Vec::new() },
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            width: size.0,
            height: size.1,
            desired_maximum_frame_latency: 2,
            present_mode: wgpu::PresentMode::AutoVsync,
        };
        surface.configure(device, &config);
        Ok(Self {
            surface,
            config,
            format: view,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        (self.config.width, self.config.height) = size;
        self.surface.configure(device, &self.config);
    }

    /// The next frame's texture and its sRGB view; None when the surface had to be set up again.
    pub fn frame(&self, device: &wgpu::Device) -> Option<(wgpu::SurfaceTexture, wgpu::TextureView)> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                self.surface.configure(device, &self.config);
                return None;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.format),
            ..Default::default()
        });
        Some((frame, view))
    }
}
