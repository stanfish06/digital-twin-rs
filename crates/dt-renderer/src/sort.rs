//! Stable GPU radix sort of 20-bit keys (`shaders/sort.wgsl`), used to draw splats back to front.

use crate::gpu::{
    bind_group_entries, compute_with_layout, empty_buffer, layout, pipeline_layout, shader, storage, uniform,
    wgsl_section,
};
use bytemuck::{Pod, Zeroable};
use wgpu::{BufferUsages as U, ShaderStages as S};

pub(crate) const SORT: &str = include_str!("shaders/sort.wgsl");
/// Keys sort by these low bits.
pub(crate) const KEY_BITS: u32 = 20;
const DIGIT_BITS: u32 = 4;
const DIGITS: u32 = 1 << DIGIT_BITS;
const PASSES: u32 = KEY_BITS / DIGIT_BITS;
/// Keys per workgroup: `PER_GROUP` in `sort.wgsl`.
const PER_GROUP: u32 = 2048;
/// Sums per workgroup of the prefix passes: `ITEMS` in `sort.wgsl`.
const PREFIX_ITEMS: u32 = 512;
/// Two levels of prefix sums reach `PREFIX_ITEMS` squared digit counts.
pub(crate) const MAX_KEYS: u32 = PREFIX_ITEMS * PREFIX_ITEMS / DIGITS * PER_GROUP;
/// Distance between uniform blocks, for dynamic offsets.
const STRIDE: u32 = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    groups: u32,
    count: u32,
    bit: u32,
    first: u32,
}
const PARAMS_SIZE: u64 = size_of::<Params>() as u64;

pub(crate) struct RadixSort {
    prefix_layout: wgpu::BindGroupLayout,
    histogram_layout: wgpu::BindGroupLayout,
    reorder_layout: wgpu::BindGroupLayout,
    histogram: wgpu::ComputePipeline,
    prefix: wgpu::ComputePipeline,
    add_blocks: wgpu::ComputePipeline,
    reorder: wgpu::ComputePipeline,
}

/// Buffers for up to `capacity` keys.
pub(crate) struct SortBuffers {
    /// Write the keys here before `encode`; they are overwritten.
    pub keys: wgpu::Buffer,
    /// After `encode`: indices of the keys from the smallest key to the largest.
    pub order: wgpu::Buffer,
    params: wgpu::Buffer,
    /// By pass parity: read from the first pair of buffers, write to the second, and back.
    histogram: [wgpu::BindGroup; 2],
    reorder: [wgpu::BindGroup; 2],
    prefix: [wgpu::BindGroup; 2],
    capacity: u32,
    groups: u32,
}

impl RadixSort {
    pub fn new(device: &wgpu::Device) -> Self {
        let make = |name: &str, buffers: &[bool]| {
            let mut entries = vec![uniform(0, S::COMPUTE, true, PARAMS_SIZE)];
            entries.extend((1..).zip(buffers).map(|(i, read)| storage(i, *read, S::COMPUTE)));
            let l = layout(device, name, &entries);
            let module = shader(device, name, &[&wgsl_section(SORT, name)]);
            let pl = pipeline_layout(device, name, &[Some(&l)]);
            (l, module, pl)
        };
        let (histogram_layout, hm, hp) = make("histogram", &[true, false]);
        let (prefix_layout, pm, pp) = make("prefix", &[false, false]);
        let (reorder_layout, rm, rp) = make("reorder", &[true, true, true, false, false]);
        Self {
            histogram: compute_with_layout(device, &hm, "histogram", &hp),
            prefix: compute_with_layout(device, &pm, "prefix", &pp),
            add_blocks: compute_with_layout(device, &pm, "add_blocks", &pp),
            reorder: compute_with_layout(device, &rm, "reorder", &rp),
            histogram_layout,
            prefix_layout,
            reorder_layout,
        }
    }

    pub fn buffers(&self, device: &wgpu::Device, capacity: u32) -> SortBuffers {
        assert!(capacity <= MAX_KEYS, "{capacity} keys, at most {MAX_KEYS}");
        let make =
            |label, words: u32| empty_buffer(device, label, words as u64 * 4, U::STORAGE | U::COPY_SRC | U::COPY_DST);
        let keys = [make("sort keys", capacity), make("sort keys 2", capacity)];
        let values = [make("sort values 2", capacity), make("sort values", capacity)];
        let sum_count = capacity.div_ceil(PER_GROUP).max(1) * DIGITS;
        let sums = make("sort sums", sum_count);
        let blocks = make("sort blocks", sum_count.div_ceil(PREFIX_ITEMS));
        let total = make("sort total", 1);
        let params = empty_buffer(
            device,
            "sort params",
            ((PASSES + 2) * STRIDE) as u64,
            U::UNIFORM | U::COPY_DST,
        );
        let p = || {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &params,
                offset: 0,
                size: wgpu::BufferSize::new(PARAMS_SIZE),
            })
        };
        let histogram = [0, 1].map(|i| {
            let k = keys[i].as_entire_binding();
            bind_group_entries(device, &self.histogram_layout, &[p(), k, sums.as_entire_binding()])
        });
        let reorder = [0, 1].map(|i| {
            let entries = [
                p(),
                keys[i].as_entire_binding(),
                values[i].as_entire_binding(),
                sums.as_entire_binding(),
                keys[1 - i].as_entire_binding(),
                values[1 - i].as_entire_binding(),
            ];
            bind_group_entries(device, &self.reorder_layout, &entries)
        });
        let prefix = [(&sums, &blocks), (&blocks, &total)].map(|(items, totals)| {
            let entries = [p(), items.as_entire_binding(), totals.as_entire_binding()];
            bind_group_entries(device, &self.prefix_layout, &entries)
        });
        // The number of passes is odd, so the last one writes the second pair.
        const { assert!(PASSES % 2 == 1) };
        let [keys, _] = keys;
        let [_, order] = values;
        SortBuffers {
            keys,
            order,
            params,
            histogram,
            reorder,
            prefix,
            capacity,
            groups: 0,
        }
    }

    pub fn encode(&self, pass: &mut wgpu::ComputePass, b: &SortBuffers) {
        if b.groups == 0 {
            return;
        }
        let sums = b.groups * DIGITS;
        for k in 0..PASSES {
            let side = (k % 2) as usize;
            pass.set_pipeline(&self.histogram);
            pass.set_bind_group(0, &b.histogram[side], &[k * STRIDE]);
            pass.dispatch_workgroups(b.groups, 1, 1);
            pass.set_pipeline(&self.prefix);
            pass.set_bind_group(0, &b.prefix[0], &[PASSES * STRIDE]);
            pass.dispatch_workgroups(sums.div_ceil(PREFIX_ITEMS), 1, 1);
            pass.set_bind_group(0, &b.prefix[1], &[(PASSES + 1) * STRIDE]);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&self.add_blocks);
            pass.set_bind_group(0, &b.prefix[0], &[PASSES * STRIDE]);
            pass.dispatch_workgroups(sums.div_ceil(PREFIX_ITEMS), 1, 1);
            pass.set_pipeline(&self.reorder);
            pass.set_bind_group(0, &b.reorder[side], &[k * STRIDE]);
            pass.dispatch_workgroups(b.groups, 1, 1);
        }
    }
}

impl SortBuffers {
    /// Sets how many keys the next `encode` sorts.
    pub fn prepare(&mut self, queue: &wgpu::Queue, count: u32) {
        assert!(count <= self.capacity, "{count} keys in a buffer for {}", self.capacity);
        self.groups = count.div_ceil(PER_GROUP);
        let sums = self.groups * DIGITS;
        let mut bytes = vec![0u8; ((PASSES + 2) * STRIDE) as usize];
        for k in 0..PASSES + 2 {
            let p = Params {
                groups: self.groups,
                count: match k {
                    PASSES => sums,
                    _ if k > PASSES => sums.div_ceil(PREFIX_ITEMS),
                    _ => count,
                },
                bit: k * DIGIT_BITS,
                first: (k == 0) as u32,
            };
            let at = (k * STRIDE) as usize;
            bytes[at..at + PARAMS_SIZE as usize].copy_from_slice(bytemuck::bytes_of(&p));
        }
        queue.write_buffer(&self.params, 0, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device with WebGPU's default limits, or None on machines without a GPU.
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        pollster::block_on(adapter.request_device(&Default::default())).ok()
    }

    #[test]
    fn sorts_like_the_cpu_and_keeps_equal_keys_in_order() {
        let Some((device, queue)) = gpu() else {
            eprintln!("skipped: no GPU");
            return;
        };
        let sort = RadixSort::new(&device);
        let mut state = 1u32;
        let mut random = || {
            // xorshift32
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let capacity = 1_100_000;
        let mut b = sort.buffers(&device, capacity);
        let read = empty_buffer(&device, "read", capacity as u64 * 4, U::COPY_DST | U::MAP_READ);
        // Around the workgroup and prefix block sizes, and past 32 groups, where the second level
        // of prefix sums starts to count. Few distinct keys show whether equal ones stay in order.
        for (count, range) in [
            (1, 1 << 20),
            (2047, 1 << 20),
            (2048, 7),
            (2049, 1 << 20),
            (65_536, 1),
            (65_537, 1 << 20),
            (300_000, 100),
            (capacity, 1 << 20),
        ] {
            let keys: Vec<u32> = (0..count).map(|_| random() % range).collect();
            queue.write_buffer(&b.keys, 0, bytemuck::cast_slice(&keys));
            b.prepare(&queue, count);
            let mut enc = device.create_command_encoder(&Default::default());
            sort.encode(&mut enc.begin_compute_pass(&Default::default()), &b);
            enc.copy_buffer_to_buffer(&b.order, 0, &read, 0, count as u64 * 4);
            queue.submit([enc.finish()]);
            read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let got: Vec<u32> =
                bytemuck::cast_slice(&read.get_mapped_range(..).unwrap()[..count as usize * 4]).to_vec();
            read.unmap();
            let mut want: Vec<u32> = (0..count).collect();
            want.sort_by_key(|i| keys[*i as usize]);
            let wrong = got.iter().zip(&want).filter(|(a, b)| a != b).count();
            assert_eq!(wrong, 0, "{wrong} of {count} keys below {range} are out of place");
        }
    }
}
