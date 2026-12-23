//! Site maps for panels (record D46): a textured mesh drawn into its own small texture, apart from
//! the scene. The app draws a map again only when something on it changed.

use crate::gpu::{
    bind_group_entries, init_buffer, layout, pipeline_layout, sampler, shader, target, texture, uniform, wgsl_section,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use std::ops::Range;
use wgpu::{BufferUsages as B, ShaderStages as S, TextureUsages as T};

pub(crate) const MAP: &str = include_str!("shaders/map.wgsl");
/// Shader modules in the file.
#[cfg(test)]
pub(crate) const SECTIONS: [&str; 2] = ["draw", "mips"];
/// Most tinted areas on a map; the array length in map.wgsl.
pub const MAX_MAP_AREAS: usize = 64;
/// sRGB values with premultiplied alpha.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const IMAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;
/// Texels per row of the tint texture.
const TINTS: u32 = 1024;
/// Direction to the light, high in the southwest as on printed maps.
const LIGHT: Vec3 = Vec3::new(-0.45, -0.45, 0.77);

/// Layout of a map's vertices, the same as `dt_io::mesh::Vertex`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct MapVertex {
    pub position: [f32; 3],
    /// All zero where the surface should be shaded flat.
    pub normal: [i8; 4],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub object: u32,
}

/// sRGB pixels, at most the device's largest texture side long and wide.
#[derive(Clone, Copy)]
pub struct MapImage<'a> {
    pub size: (u32, u32),
    pub rgba: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct MapMaterial {
    /// Linear color, multiplied with the image.
    pub color: [f32; 4],
    pub image: Option<usize>,
    /// Beyond the edges of the image, along u and v.
    pub wrap: [wgpu::AddressMode; 2],
    /// Pixels with less alpha are holes.
    pub cutoff: f32,
    pub blend: bool,
    /// The colors already hold the light.
    pub unlit: bool,
}

/// What to upload. `draws` are ranges of `indices` with their material, see-through ones last.
pub struct MapModel<'a> {
    pub vertices: &'a [MapVertex],
    pub indices: &'a [u32],
    pub draws: &'a [(Range<u32>, usize)],
    pub materials: &'a [MapMaterial],
    pub images: &'a [MapImage<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapAreaTint {
    pub middle: Vec2,
    pub size: Vec2,
    /// Turn in radians.
    pub yaw: f32,
    pub tint: [u8; 4],
}

/// How a map is drawn. Points are meters from the map's own origin, turned and scaled as in the world.
pub struct MapView<'a> {
    /// To clip space, with reversed depth.
    pub clip: Mat4,
    pub eye: Vec3,
    /// Turn in radians and scale of the model.
    pub yaw: f32,
    pub scale: f32,
    pub areas: &'a [MapAreaTint],
    /// sRGB color for each object, with alpha for how much of it covers the object.
    pub tints: &'a [[u8; 4]],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AreaUniform {
    middle: [f32; 2],
    turn: [f32; 2],
    half_size: [f32; 2],
    pad: [f32; 2],
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    clip: Mat4,
    eye: [f32; 4],
    light: [f32; 4],
    model: [f32; 4],
    areas: [AreaUniform; MAX_MAP_AREAS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    color: [f32; 4],
    style: [f32; 4],
}

/// The pipelines that all maps share.
pub struct MapPass {
    view_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    solid: wgpu::RenderPipeline,
    blended: wgpu::RenderPipeline,
    mip_layout: wgpu::BindGroupLayout,
    mip: wgpu::RenderPipeline,
    mip_sampler: wgpu::Sampler,
}

/// A map's mesh and images on the GPU.
pub struct MapBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// Indices, material, whether it is see-through.
    draws: Vec<(Range<u32>, usize, bool)>,
    materials: Vec<wgpu::BindGroup>,
}

/// The texture that one panel shows, with what drawing into it needs.
pub struct MapTarget {
    pub texture: wgpu::Texture,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolved: wgpu::TextureView,
    view: wgpu::Buffer,
    tints: wgpu::Texture,
    group: wgpu::BindGroup,
}

impl MapPass {
    pub fn new(device: &wgpu::Device) -> Self {
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let exact = wgpu::TextureSampleType::Float { filterable: false };
        let d2 = wgpu::TextureViewDimension::D2;
        let filtering = wgpu::SamplerBindingType::Filtering;
        let view_layout = layout(
            device,
            "map view",
            &[
                uniform(0, S::VERTEX_FRAGMENT, false, size_of::<ViewUniform>() as u64),
                texture(1, S::VERTEX, exact, d2),
            ],
        );
        let material_layout = layout(
            device,
            "map material",
            &[
                uniform(0, S::FRAGMENT, false, size_of::<MaterialUniform>() as u64),
                texture(1, S::FRAGMENT, float, d2),
                sampler(2, S::FRAGMENT, filtering),
            ],
        );
        let mip_layout = layout(
            device,
            "map mips",
            &[texture(0, S::FRAGMENT, float, d2), sampler(1, S::FRAGMENT, filtering)],
        );
        let draw = shader(device, "map draw", &[&wgsl_section(MAP, "draw")]);
        let mips = shader(device, "map mips", &[&wgsl_section(MAP, "mips")]);
        let vertex = wgpu::VertexBufferLayout {
            array_stride: size_of::<MapVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Snorm8x4, 2 => Float32x2, 3 => Unorm8x4, 4 => Uint32
            ],
        };
        let groups = pipeline_layout(device, "map draw", &[Some(&view_layout), Some(&material_layout)]);
        let pipeline = |blend: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("map draw"),
                layout: Some(&groups),
                vertex: wgpu::VertexState {
                    module: &draw,
                    entry_point: Some("vs_map"),
                    compilation_options: Default::default(),
                    buffers: &[Some(vertex.clone())],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &draw,
                    entry_point: Some("fs_map"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend: blend.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let mip = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("map mips"),
            layout: Some(&pipeline_layout(device, "map mips", &[Some(&mip_layout)])),
            vertex: wgpu::VertexState {
                module: &mips,
                entry_point: Some("vs_mip"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &mips,
                entry_point: Some("fs_mip"),
                compilation_options: Default::default(),
                targets: &[Some(IMAGE_FORMAT.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            solid: pipeline(false),
            blended: pipeline(true),
            view_layout,
            material_layout,
            mip_layout,
            mip,
            mip_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("map mips"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
        }
    }

    /// An image with its smaller versions, each drawn from the one before.
    fn image(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        image: &MapImage,
    ) -> wgpu::TextureView {
        let (w, h) = image.size;
        let levels = w.max(h).ilog2() + 1;
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("map image"),
            size,
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: IMAGE_FORMAT,
            usage: T::TEXTURE_BINDING | T::COPY_DST | T::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        queue.write_texture(
            tex.as_image_copy(),
            image.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: None,
            },
            size,
        );
        let level = |i: u32| {
            tex.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: i,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for i in 1..levels {
            let group = bind_group_entries(
                device,
                &self.mip_layout,
                &[
                    wgpu::BindingResource::TextureView(&level(i - 1)),
                    wgpu::BindingResource::Sampler(&self.mip_sampler),
                ],
            );
            let into = level(i);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("map mips"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &into,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.mip);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        tex.create_view(&Default::default())
    }

    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, model: &MapModel) -> MapBuffers {
        let mut enc = device.create_command_encoder(&Default::default());
        let white = MapImage {
            size: (1, 1),
            rgba: &[255; 4],
        };
        let white = self.image(device, queue, &mut enc, &white);
        let images: Vec<_> = model
            .images
            .iter()
            .map(|i| self.image(device, queue, &mut enc, i))
            .collect();
        queue.submit([enc.finish()]);
        let materials = model
            .materials
            .iter()
            .map(|m| {
                let uniform = MaterialUniform {
                    color: m.color,
                    style: [m.cutoff, m.unlit as u32 as f32, m.blend as u32 as f32, 0.0],
                };
                let uniform = init_buffer(device, "map material", bytemuck::bytes_of(&uniform), B::UNIFORM);
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("map image"),
                    address_mode_u: m.wrap[0],
                    address_mode_v: m.wrap[1],
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    mipmap_filter: wgpu::MipmapFilterMode::Linear,
                    // The ground is seen at a slant.
                    anisotropy_clamp: 8,
                    ..Default::default()
                });
                bind_group_entries(
                    device,
                    &self.material_layout,
                    &[
                        uniform.as_entire_binding(),
                        wgpu::BindingResource::TextureView(m.image.map_or(&white, |i| &images[i])),
                        wgpu::BindingResource::Sampler(&sampler),
                    ],
                )
            })
            .collect();
        MapBuffers {
            vertices: init_buffer(device, "map vertices", bytemuck::cast_slice(model.vertices), B::VERTEX),
            indices: init_buffer(device, "map indices", bytemuck::cast_slice(model.indices), B::INDEX),
            draws: model
                .draws
                .iter()
                .map(|(r, m)| (r.clone(), *m, model.materials[*m].blend))
                .collect(),
            materials,
        }
    }

    /// Draws `map` over a transparent background.
    pub fn draw(
        &self,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        map: &MapBuffers,
        to: &MapTarget,
        view: &MapView,
    ) {
        let mut areas = [AreaUniform::zeroed(); MAX_MAP_AREAS];
        for (slot, a) in areas.iter_mut().zip(view.areas) {
            let linear = a.tint.map(|c| {
                let c = c as f32 / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            *slot = AreaUniform {
                middle: a.middle.into(),
                turn: [a.yaw.cos(), a.yaw.sin()],
                half_size: (a.size / 2.0).into(),
                pad: [0.0; 2],
                tint: [linear[0], linear[1], linear[2], a.tint[3] as f32 / 255.0],
            };
        }
        let (sin, cos) = view.yaw.sin_cos();
        let uniform = ViewUniform {
            clip: view.clip,
            eye: view.eye.extend(1.0).into(),
            light: LIGHT.normalize().extend(0.0).into(),
            model: [
                view.scale * cos,
                view.scale * sin,
                view.scale,
                view.areas.len().min(MAX_MAP_AREAS) as f32,
            ],
            areas,
        };
        queue.write_buffer(&to.view, 0, bytemuck::bytes_of(&uniform));
        let mut tints = view.tints.to_vec();
        tints.resize((to.tints.width() * to.tints.height()) as usize, [0; 4]);
        queue.write_texture(
            to.tints.as_image_copy(),
            bytemuck::cast_slice(&tints),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * to.tints.width()),
                rows_per_image: None,
            },
            to.tints.size(),
        );
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("map"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &to.color,
                depth_slice: None,
                resolve_target: Some(&to.resolved),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &to.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_bind_group(0, &to.group, &[]);
        pass.set_vertex_buffer(0, map.vertices.slice(..));
        pass.set_index_buffer(map.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (range, material, blend) in &map.draws {
            pass.set_pipeline(if *blend { &self.blended } else { &self.solid });
            pass.set_bind_group(1, &map.materials[*material], &[]);
            pass.draw_indexed(range.clone(), 0, 0..1);
        }
    }

    /// A texture of `size` pixels for a map with `objects` objects.
    pub fn target(&self, device: &wgpu::Device, size: (u32, u32), objects: usize) -> MapTarget {
        let multisampled = |label, format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size.0.max(1),
                        height: size.1.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: SAMPLES,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: T::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let texture = target(device, "map", size, 1, FORMAT, T::RENDER_ATTACHMENT | T::COPY_SRC);
        let rows = (objects as u32).div_ceil(TINTS);
        let tints = target(
            device,
            "map tints",
            (TINTS, rows),
            1,
            FORMAT,
            T::TEXTURE_BINDING | T::COPY_DST,
        );
        let view = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("map view"),
            size: size_of::<ViewUniform>() as u64,
            usage: B::UNIFORM | B::COPY_DST,
            mapped_at_creation: false,
        });
        let group = bind_group_entries(
            device,
            &self.view_layout,
            &[
                view.as_entire_binding(),
                wgpu::BindingResource::TextureView(&tints.create_view(&Default::default())),
            ],
        );
        MapTarget {
            color: multisampled("map color", FORMAT),
            depth: multisampled("map depth", DEPTH),
            resolved: texture.create_view(&Default::default()),
            texture,
            view,
            tints,
            group,
        }
    }
}
