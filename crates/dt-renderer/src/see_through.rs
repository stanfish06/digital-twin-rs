//! Draws see-through parts (record D56): visibility layers of their own in front of the solid scene,
//! shaded like the solid parts and blended over them. Picks, ambient occlusion and the occlusion
//! test of world panels read the solid scene only, so all of them reach what is behind.
//!
//! The first layer holds the nearest see-through surface of each pixel, the next one the nearest
//! behind that (depth peeling), so parts need no sorting. Surfaces past `LAYERS` are not drawn.

use crate::gpu::{bind_group_entries, fullscreen_pipeline, layout, pipeline_layout, sampler, target, texture};
use crate::renderer::{DEPTH_FORMAT, HDR_FORMAT, VIS_FORMAT};

/// Two show the far wall of a room through the near one.
const LAYERS: usize = 2;

pub struct SeeThroughPass {
    limits_layout: wgpu::BindGroupLayout,
    geometry: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
    /// Nearest first.
    layers: Vec<Layer>,
}

/// Size-dependent targets of a layer and the bind groups that read them.
struct Layer {
    vis: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// The depths that the layer lies between: the solid scene's and the layer's in front.
    limits_bg: wgpu::BindGroup,
    shade_bg: wgpu::BindGroup,
}

/// `shade_bg` binds what the shading pass reads, with the given visibility texture.
fn make_layers(
    device: &wgpu::Device,
    limits_layout: &wgpu::BindGroupLayout,
    size: (u32, u32),
    solid_depth: &wgpu::TextureView,
    near: &wgpu::Sampler,
    shade_bg: impl Fn(&wgpu::TextureView) -> wgpu::BindGroup,
) -> Vec<Layer> {
    use wgpu::BindingResource::{Sampler, TextureView};
    use wgpu::TextureUsages as U;
    let view = |label, size, format, usage| {
        target(device, label, size, 1, format, usage | U::TEXTURE_BINDING).create_view(&Default::default())
    };
    // One texel of 0, which limits nothing: textures start out as zeros.
    let mut front = view(
        "see-through no limit",
        (1, 1),
        wgpu::TextureFormat::R32Float,
        U::empty(),
    );
    (0..LAYERS)
        .map(|_| {
            let vis = view("see-through visibility", size, VIS_FORMAT, U::RENDER_ATTACHMENT);
            let depth = view("see-through depth", size, DEPTH_FORMAT, U::RENDER_ATTACHMENT);
            let limits = [TextureView(solid_depth), TextureView(&front), Sampler(near)];
            let layer = Layer {
                limits_bg: bind_group_entries(device, limits_layout, &limits),
                shade_bg: shade_bg(&vis),
                vis,
                depth,
            };
            front = layer.depth.clone();
            layer
        })
        .collect()
}

impl SeeThroughPass {
    /// `raster` and `shade` are the modules of the solid scene, and `layouts` the bind group layouts
    /// of its geometry, buckets and shading.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        raster: &wgpu::ShaderModule,
        shade: &wgpu::ShaderModule,
        [geo, bucket, shading]: [&wgpu::BindGroupLayout; 3],
        size: (u32, u32),
        solid_depth: &wgpu::TextureView,
        near: &wgpu::Sampler,
        shade_bg: impl Fn(&wgpu::TextureView) -> wgpu::BindGroup,
    ) -> Self {
        let fs = wgpu::ShaderStages::FRAGMENT;
        let depth = |binding| {
            let float = wgpu::TextureSampleType::Float { filterable: false };
            texture(binding, fs, float, wgpu::TextureViewDimension::D2)
        };
        let limits_layout = layout(
            device,
            "see-through limits",
            &[
                depth(0),
                depth(1),
                sampler(2, fs, wgpu::SamplerBindingType::NonFiltering),
            ],
        );
        let geometry = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("see-through visibility"),
            layout: Some(&pipeline_layout(
                device,
                "see-through visibility",
                &[Some(geo), Some(bucket), Some(&limits_layout)],
            )),
            vertex: wgpu::VertexState {
                module: raster,
                entry_point: Some("vs_geometry"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: raster,
                entry_point: Some("fs_see_through"),
                compilation_options: Default::default(),
                targets: &[Some(VIS_FORMAT.into())],
            }),
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let shade = fullscreen_pipeline(
            device,
            shade,
            Some(&pipeline_layout(
                device,
                "see-through shade",
                &[Some(geo), Some(shading)],
            )),
            "fs_shade_see_through",
            HDR_FORMAT,
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                // The HDR target stays opaque.
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
        );
        let layers = make_layers(device, &limits_layout, size, solid_depth, near, shade_bg);
        Self {
            limits_layout,
            geometry,
            shade,
            layers,
        }
    }

    pub fn rebuild_targets(
        &mut self,
        device: &wgpu::Device,
        size: (u32, u32),
        solid_depth: &wgpu::TextureView,
        near: &wgpu::Sampler,
        shade_bg: impl Fn(&wgpu::TextureView) -> wgpu::BindGroup,
    ) {
        self.layers = make_layers(device, &self.limits_layout, size, solid_depth, near, shade_bg);
    }

    /// Draws the layers and blends them into `hdr`. `draw` draws the clusters of the see-through view,
    /// and `geo` is the bind group with its visible list and the offset of its camera.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        hdr: &wgpu::TextureView,
        geo: (&wgpu::BindGroup, u32),
        draw: impl Fn(&mut wgpu::RenderPass),
    ) {
        for layer in &self.layers {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("see-through visibility"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &layer.vis,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &layer.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.geometry);
            pass.set_bind_group(2, &layer.limits_bg, &[]);
            draw(&mut pass);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("see-through shade"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: hdr,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.shade);
        pass.set_bind_group(0, geo.0, &[geo.1]);
        for layer in self.layers.iter().rev() {
            pass.set_bind_group(1, &layer.shade_bg, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
