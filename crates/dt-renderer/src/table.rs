//! Capability tiers and scene tables. A table is an array of fixed-size records that shaders index:
//! a storage buffer on `Tier::Core`, an integer data texture on `Tier::WebGl2`, where storage
//! buffers do not exist. `shaders/fetch_storage.wgsl` and `shaders/fetch_texture.wgsl` read them
//! through the same functions.

use crate::gpu::{empty_buffer, storage, texture};
use wgpu::util::DeviceExt;

/// What the device can do, and with it which code paths the renderer takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// WebGPU core: storage buffers, compute culling, indirect draws.
    Core,
    /// No storage buffers and no compute: tables are data textures and culling runs on the CPU.
    WebGl2,
}

impl Tier {
    /// The tier of `device`, from the limits it was created with.
    pub fn of(device: &wgpu::Device) -> Self {
        let l = device.limits();
        if l.max_storage_buffers_per_shader_stage < 8 || l.max_compute_workgroups_per_dimension == 0 {
            Self::WebGl2
        } else {
            Self::Core
        }
    }
}

/// Texels per row of a data texture: the smallest `MAX_TEXTURE_SIZE` WebGL2 allows.
pub const TABLE_WIDTH: u32 = 2048;

pub enum Table {
    Buffer(wgpu::Buffer),
    Texture {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
}

/// A rectangle of a table's texture and the byte range of the data that fills it.
#[derive(Debug, PartialEq)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    start: usize,
    end: usize,
}

/// Splits texels `first..first + count` into at most three rectangles: the rest of the first row,
/// the full rows, and the start of the last row.
fn rects(first: u32, count: u32, texel: u32) -> Vec<Rect> {
    let mut out = Vec::new();
    let (mut at, end) = (first, first + count);
    while at < end {
        let (x, y) = (at % TABLE_WIDTH, at / TABLE_WIDTH);
        let left = end - at;
        let (width, height) = if x > 0 || left < TABLE_WIDTH {
            (left.min(TABLE_WIDTH - x), 1)
        } else {
            (TABLE_WIDTH, left / TABLE_WIDTH)
        };
        let start = ((at - first) * texel) as usize;
        at += width * height;
        out.push(Rect {
            x,
            y,
            width,
            height,
            start,
            end: ((at - first) * texel) as usize,
        });
    }
    out
}

impl Table {
    /// A table of `bytes` bytes whose texture form has texels of `format` (R32Uint, Rg32Uint or
    /// Rgba32Uint).
    pub fn empty(device: &wgpu::Device, tier: Tier, label: &str, bytes: u64, format: wgpu::TextureFormat) -> Self {
        match tier {
            Tier::Core => Self::Buffer(empty_buffer(
                device,
                label,
                bytes,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            )),
            Tier::WebGl2 => {
                let texel = format.block_copy_size(None).unwrap_or(16) as u64;
                let rows = bytes.div_ceil(texel).div_ceil(TABLE_WIDTH as u64).max(1) as u32;
                let texture = crate::gpu::target(
                    device,
                    label,
                    (TABLE_WIDTH, rows),
                    1,
                    format,
                    wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                );
                let view = texture.create_view(&Default::default());
                Self::Texture { texture, view }
            }
        }
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tier: Tier,
        label: &str,
        data: &[u8],
        format: wgpu::TextureFormat,
    ) -> Self {
        if tier == Tier::Core && !data.is_empty() {
            return Self::Buffer(device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: data,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            }));
        }
        let t = Self::empty(device, tier, label, data.len() as u64, format);
        t.write(queue, 0, data);
        t
    }

    /// Overwrites bytes from `offset`; offset and length are whole texels.
    pub fn write(&self, queue: &wgpu::Queue, offset: u64, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        match self {
            Self::Buffer(b) => queue.write_buffer(b, offset, data),
            Self::Texture { texture, .. } => {
                let texel = texture.format().block_copy_size(None).unwrap_or(16);
                debug_assert!(offset.is_multiple_of(texel as u64) && data.len().is_multiple_of(texel as usize));
                for r in rects((offset / texel as u64) as u32, data.len() as u32 / texel, texel) {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: r.x, y: r.y, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &data[r.start..r.end],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(r.width * texel),
                            rows_per_image: None,
                        },
                        wgpu::Extent3d {
                            width: r.width,
                            height: r.height,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }
    }

    pub fn binding(&self) -> wgpu::BindingResource<'_> {
        match self {
            Self::Buffer(b) => b.as_entire_binding(),
            Self::Texture { view, .. } => wgpu::BindingResource::TextureView(view),
        }
    }

    /// Records of `stride` bytes the table holds.
    pub fn capacity(&self, stride: u64) -> u64 {
        match self {
            Self::Buffer(b) => b.size() / stride,
            Self::Texture { texture, .. } => {
                let texel = texture.format().block_copy_size(None).unwrap_or(16) as u64;
                TABLE_WIDTH as u64 * texture.height() as u64 * texel / stride
            }
        }
    }
}

/// Bind group layout entry of a table read in a render stage.
pub fn table(tier: Tier, binding: u32, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    match tier {
        Tier::Core => storage(binding, true, vis),
        Tier::WebGl2 => texture(
            binding,
            vis,
            wgpu::TextureSampleType::Uint,
            wgpu::TextureViewDimension::D2,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every texel of a range is written once, at its place, whatever row the range starts in.
    #[test]
    fn rects_cover_the_range_once() {
        let w = TABLE_WIDTH;
        for (first, count) in [
            (0, 1),
            (0, w),
            (5, 10),
            (w - 1, 2),
            (7, 3 * w),
            (w, 2 * w + 3),
            (w * 2 + 9, w * 4),
        ] {
            let mut next = first;
            for r in rects(first, count, 8) {
                assert!(r.x + r.width <= w, "{first} {count}: {r:?}");
                assert!(r.height == 1 || r.x == 0 && r.width == w);
                assert_eq!(r.y * w + r.x, next);
                assert_eq!(r.start, ((next - first) * 8) as usize);
                next += r.width * r.height;
                assert_eq!(r.end, ((next - first) * 8) as usize);
            }
            assert_eq!(next, first + count);
        }
    }
}
