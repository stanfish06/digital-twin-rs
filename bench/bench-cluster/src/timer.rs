//! GPU pass timing with timestamp queries. Results are read back through a ring of buffers,
//! so a frame never waits on the GPU; each result arrives a few frames late.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Passes timed per frame, in query order (begin, end pairs).
pub const PASSES: [&str; 3] = ["cull", "geometry", "shade"];
const QUERIES: u32 = PASSES.len() as u32 * 2;
const RING: usize = 4;

struct Slot {
    buffer: wgpu::Buffer,
    /// Set when `buffer` holds a frame's results and is mapped.
    ready: Arc<AtomicBool>,
    in_flight: bool,
}

pub struct GpuTimer {
    pub set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    /// Slot written by the frame being encoded, if a free one exists.
    current: Option<usize>,
    period_ns: f64,
}

impl GpuTimer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let size = QUERIES as u64 * 8;
        let set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass timestamps"),
            count: QUERIES,
            ty: wgpu::QueryType::Timestamp,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamp resolve"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..RING)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("timestamp readback"),
                    size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                ready: Arc::new(AtomicBool::new(false)),
                in_flight: false,
            })
            .collect();
        Self {
            set,
            resolve,
            slots,
            current: None,
            period_ns: queue.get_timestamp_period() as f64,
        }
    }

    /// Timestamp writes for pass `index` of `PASSES`.
    pub fn compute_writes(&self, index: u32) -> wgpu::ComputePassTimestampWrites<'_> {
        wgpu::ComputePassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(index * 2),
            end_of_pass_write_index: Some(index * 2 + 1),
        }
    }

    pub fn render_writes(&self, index: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(index * 2),
            end_of_pass_write_index: Some(index * 2 + 1),
        }
    }

    /// Resolves this frame's queries into a free ring slot. Skips the frame when all slots wait.
    pub fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.current = self.slots.iter().position(|s| !s.in_flight);
        if let Some(i) = self.current {
            encoder.resolve_query_set(&self.set, 0..QUERIES, &self.resolve, 0);
            encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.slots[i].buffer, 0, QUERIES as u64 * 8);
        }
    }

    /// Call after submit: maps the slot written this frame.
    pub fn after_submit(&mut self) {
        if let Some(i) = self.current.take() {
            let slot = &mut self.slots[i];
            slot.in_flight = true;
            let ready = slot.ready.clone();
            slot.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
                if r.is_ok() {
                    ready.store(true, Ordering::Release);
                }
            });
        }
    }

    /// Per-pass milliseconds of every frame whose results have arrived, plus "total" from the
    /// first pass start to the last pass end.
    pub fn harvest(&mut self, device: &wgpu::Device) -> Vec<Vec<(&'static str, f64)>> {
        let _ = device.poll(wgpu::PollType::Poll);
        let mut out = Vec::new();
        for slot in &mut self.slots {
            if !slot.in_flight || !slot.ready.load(Ordering::Acquire) {
                continue;
            }
            let ticks: Vec<u64> = {
                let view = slot.buffer.get_mapped_range(..).expect("mapped timestamp buffer");
                bytemuck::cast_slice(&view).to_vec()
            };
            slot.buffer.unmap();
            slot.ready.store(false, Ordering::Release);
            slot.in_flight = false;
            let ms = |a: u64, b: u64| b.wrapping_sub(a) as f64 * self.period_ns / 1e6;
            let mut frame: Vec<(&'static str, f64)> = PASSES
                .iter()
                .enumerate()
                .map(|(k, name)| (*name, ms(ticks[2 * k], ticks[2 * k + 1])))
                .collect();
            frame.push(("total", ms(ticks[0], ticks[QUERIES as usize - 1])));
            out.push(frame);
        }
        out
    }
}
