//! Draws one picture turning into another: the variants of a transition between scenes or views
//! (record D55). It uses no storage buffers, so both tiers have it.

use crate::Tier;
use crate::gpu::{
    bind_group_entries, empty_buffer, fullscreen_pipeline, layout, pipeline_layout, shader, texture, uniform,
};
use crate::renderer::source;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BlendStyle {
    Fade,
    /// Through a plain sRGB color.
    Dip([u8; 4]),
    /// Cell by cell; the side of a cell in pixels.
    Dither(f32),
    /// Behind a soft edge that moves at this angle, in radians from right towards up.
    Wipe(f32),
}

impl BlendStyle {
    fn index(self) -> u32 {
        match self {
            Self::Fade => 0,
            Self::Dip(_) => 1,
            Self::Dither(_) => 2,
            Self::Wipe(_) => 3,
        }
    }
}

/// `Blend` in blend.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    t: f32,
    style: u32,
    cell: f32,
    pad: f32,
    color: [f32; 4],
    dir: [f32; 2],
    size: [f32; 2],
}

fn uniform_of(style: BlendStyle, t: f32, (w, h): (u32, u32)) -> Uniform {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let mut u = Uniform {
        t,
        style: style.index(),
        cell: 1.0,
        dir: [1.0, 0.0],
        size: [w as f32, h as f32],
        ..Default::default()
    };
    match style {
        BlendStyle::Fade => {}
        BlendStyle::Dip([r, g, b, _]) => u.color = [linear(r), linear(g), linear(b), 1.0],
        // Whole pixels, so that every cell has the same size.
        BlendStyle::Dither(cell) => u.cell = cell.round().max(1.0),
        BlendStyle::Wipe(angle) => u.dir = [angle.cos(), -angle.sin()],
    }
    u
}

struct Targets {
    size: (u32, u32),
    before: wgpu::TextureView,
    after: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

/// The two pictures and the pass that mixes them.
pub struct BlendPass {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    targets: Targets,
}

impl BlendPass {
    /// Pictures and target have `format` and `size` pixels.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> Self {
        let fs = wgpu::ShaderStages::FRAGMENT;
        let picture = |i| {
            texture(
                i,
                fs,
                wgpu::TextureSampleType::Float { filterable: false },
                wgpu::TextureViewDimension::D2,
            )
        };
        let layout = layout(
            device,
            "blend",
            &[
                uniform(0, fs, false, size_of::<Uniform>() as u64),
                picture(1),
                picture(2),
            ],
        );
        let module = shader(device, "blend", &[&source("blend", Tier::of(device))]);
        let pipeline = fullscreen_pipeline(
            device,
            &module,
            Some(&pipeline_layout(device, "blend", &[Some(&layout)])),
            "fs_blend",
            format,
            None,
        );
        let uniform = empty_buffer(
            device,
            "blend",
            size_of::<Uniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let targets = Self::targets(device, &layout, &uniform, format, size);
        Self {
            format,
            layout,
            pipeline,
            uniform,
            targets,
        }
    }

    fn targets(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform: &wgpu::Buffer,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> Targets {
        let [before, after] = ["blend before", "blend after"].map(|label| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            crate::gpu::target(device, label, size, 1, format, usage).create_view(&Default::default())
        });
        let bind = bind_group_entries(
            device,
            layout,
            &[
                uniform.as_entire_binding(),
                wgpu::BindingResource::TextureView(&before),
                wgpu::BindingResource::TextureView(&after),
            ],
        );
        Targets {
            size,
            before,
            after,
            bind,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.targets.size
    }

    /// New, empty pictures of another size.
    pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        self.targets = Self::targets(device, &self.layout, &self.uniform, self.format, size);
    }

    /// The picture that goes; draw into it before `encode`.
    pub fn before(&self) -> &wgpu::TextureView {
        &self.targets.before
    }

    /// The picture that comes.
    pub fn after(&self) -> &wgpu::TextureView {
        &self.targets.after
    }

    /// Mixes the pictures into `target`; `t` runs from 0 (before) to 1 (after). One call per
    /// submission, since the settings are in one buffer.
    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        style: BlendStyle,
        t: f32,
    ) {
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&uniform_of(style, t, self.targets.size)),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blend"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.targets.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_reach_the_shader() {
        assert_eq!(size_of::<Uniform>(), 48);
        let u = uniform_of(BlendStyle::Dither(5.6), 0.5, (100, 50));
        assert_eq!((u.style, u.cell, u.size), (2, 6.0, [100.0, 50.0]));
        // Up on the screen is towards smaller y.
        let up = uniform_of(BlendStyle::Wipe(std::f32::consts::FRAC_PI_2), 0.0, (1, 1)).dir;
        assert!(up[0].abs() < 1e-6 && up[1] == -1.0);
        assert_eq!(
            uniform_of(BlendStyle::Dip([255, 0, 255, 9]), 0.0, (1, 1)).color,
            [1.0, 0.0, 1.0, 1.0]
        );
    }
}
