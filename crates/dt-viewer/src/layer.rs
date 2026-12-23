//! Live layers in the renderer (record D41): turns the shapes of `World::layers` into splats, keeps
//! them in one set of chunks that all layers share, and names the shape under a click.
//!
//! A change rewrites only the chunks it touches. New splats are made a limited number per frame, so
//! a large change shows up over several frames instead of stopping one.

use crate::shape;
use crate::twin::Twin;
use bytemuck::cast_slice;
use dt_data::{Catalog, LayersSeen, Shape, Store};
use dt_io::splat::{PackedSplat, order_chunk};
use dt_renderer::{SPLAT_CHUNK, SplatBuffers, SplatDraw};
use glam::{Mat3, Vec3};
use std::collections::BTreeMap;

/// Splats of all layers together, about. Past it every shape gets fewer, larger ones.
const MOST: usize = 1_000_000;
/// Splats made per frame before the shapes left wait for the next one.
pub const PER_FRAME: usize = 20_000;

struct Item {
    layer: String,
    shape: Shape,
    /// Position on the ramp of each value, in steps of 1/255, so that a signal that barely moves
    /// repaints nothing.
    levels: Vec<u8>,
    shown: bool,
    /// Splats it has when nothing makes them coarser, about.
    estimate: usize,
    follows_signals: bool,
    /// Place in the queue of shapes whose splats have to be made again. A shape that changes while it
    /// waits keeps its place, so shapes that change all the time cannot hold up the others.
    turn: Option<u64>,
    /// Chunks that hold its splats.
    chunks: Vec<usize>,
}

impl Item {
    /// Reads the signals. Returns whether the shape looks different now.
    fn read(&mut self, catalog: &Catalog, store: &Store) -> bool {
        let shown = self.shape.visible.eval(catalog, store) >= 0.5;
        let levels: Vec<u8> = match &self.shape.values {
            Some(v) => {
                let [a, b] = v.range;
                let level = |x: f32| ((x - a) / (b - a) * 255.0).round().clamp(0.0, 255.0) as u8;
                v.of.iter().map(|x| level(x.eval(catalog, store))).collect()
            }
            None => Vec::new(),
        };
        let changed = shown != self.shown || shown && levels != self.levels;
        (self.shown, self.levels) = (shown, levels);
        changed
    }
}

/// Up to `SPLAT_CHUNK` splats, of any shapes.
#[derive(Default)]
struct Chunk {
    splats: Vec<PackedSplat>,
    /// Item of each splat.
    owners: Vec<u64>,
    bounds: (Vec3, Vec3),
    /// `splats` are in the order that the renderer wants, and `bounds` are theirs.
    ordered: bool,
    /// The buffers have the splats.
    written: bool,
}

impl Chunk {
    fn changed(&mut self) {
        (self.ordered, self.written) = (false, false);
    }

    fn order(&mut self) {
        let mut order: Vec<u32> = (0..self.splats.len() as u32).collect();
        self.bounds = order_chunk(&self.splats, &mut order);
        self.splats = order.iter().map(|i| self.splats[*i as usize]).collect();
        self.owners = order.iter().map(|i| self.owners[*i as usize]).collect();
        self.ordered = true;
    }
}

#[derive(Default)]
pub struct LayerManager {
    seen: LayersSeen,
    /// Store epoch whose signals the items show.
    epoch: u64,
    ids: BTreeMap<(String, String), u64>,
    items: BTreeMap<u64, Item>,
    next: u64,
    turns: u64,
    coarse: f32,
    chunks: Vec<Chunk>,
    buffers: Option<SplatBuffers>,
    sun: Vec3,
}

impl LayerManager {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Shapes still wait for their splats.
    pub fn working(&self) -> bool {
        self.items.values().any(|i| i.turn.is_some())
    }

    /// Follows the twin's layers and signals. Makes about `budget` splats at most, and returns
    /// whether the renderer needs the draws again.
    pub fn sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, twin: &Twin, sun: Vec3, budget: usize) -> bool {
        let w = &twin.world;
        for change in w.layers.changes(&mut self.seen) {
            for id in change.remove {
                if let Some(k) = self.ids.remove(&(change.layer.clone(), id)) {
                    self.clear(k);
                    self.items.remove(&k);
                }
            }
            for shape in change.set {
                let key = (change.layer.clone(), shape.id.clone());
                let k = *self.ids.entry(key).or_insert(self.next);
                self.next = self.next.max(k + 1);
                let follows_signals = shape.signals().next().is_some();
                // The old splats stay until the new ones are there.
                let old = self.items.remove(&k);
                let mut item = Item {
                    layer: change.layer.clone(),
                    follows_signals,
                    estimate: shape::estimate(&shape.form),
                    shape,
                    levels: Vec::new(),
                    shown: old.as_ref().is_some_and(|i| i.shown),
                    turn: old.as_ref().and_then(|i| i.turn),
                    chunks: old.map_or_else(Vec::new, |i| i.chunks),
                };
                item.read(&w.catalog, &w.store);
                self.items.insert(k, item);
                self.queue(k);
            }
        }
        let epoch = w.store.epoch_now();
        if epoch != self.epoch {
            self.epoch = epoch;
            let followers = self.items.iter_mut().filter(|(_, i)| i.follows_signals);
            let changed = followers.filter_map(|(k, i)| i.read(&w.catalog, &w.store).then_some(*k));
            for k in changed.collect::<Vec<_>>() {
                self.queue(k);
            }
        }
        let total: usize = self.items.values().map(|i| i.estimate).sum();
        // In steps, so that one more shape seldom remakes all the others.
        let steps = ((total as f32 / MOST as f32).max(1.0).log2() * 2.0).ceil();
        let coarse = (steps * 0.25).exp2();
        if (coarse, sun) != (self.coarse, self.sun) {
            (self.coarse, self.sun) = (coarse, sun);
            for k in self.items.keys().copied().collect::<Vec<_>>() {
                self.queue(k);
            }
        }
        let mut made = 0;
        while made < budget
            && let waiting = self.items.iter_mut().filter(|(_, i)| i.turn.is_some())
            && let Some((&k, i)) = waiting.min_by_key(|(_, i)| i.turn)
        {
            i.turn = None;
            let splats = if i.shown {
                let levels: Vec<f32> = i.levels.iter().map(|v| *v as f32 / 255.0).collect();
                shape::splats(&i.shape, &levels, coarse, sun)
            } else {
                Vec::new()
            };
            // Also counts shapes without splats, so that thousands of them end the frame too.
            made += splats.len() + 100;
            self.clear(k);
            self.place(k, splats);
        }
        self.write(device, queue)
    }

    fn queue(&mut self, item: u64) {
        self.turns += 1;
        if let Some(i) = self.items.get_mut(&item) {
            i.turn.get_or_insert(self.turns);
        }
    }

    fn clear(&mut self, item: u64) {
        let Some(i) = self.items.get_mut(&item) else { return };
        for c in std::mem::take(&mut i.chunks) {
            let c = &mut self.chunks[c];
            let mut owners = c.owners.iter();
            c.splats.retain(|_| owners.next() != Some(&item));
            c.owners.retain(|o| *o != item);
            c.changed();
        }
    }

    /// Fills empty chunks with the splats, and puts the rest into the fullest chunk with room.
    fn place(&mut self, item: u64, splats: Vec<PackedSplat>) {
        for run in splats.chunks(SPLAT_CHUNK) {
            let fits = |c: &Chunk| c.splats.len() + run.len() <= SPLAT_CHUNK;
            let best = self
                .chunks
                .iter()
                .enumerate()
                .filter(|(_, c)| fits(c))
                .max_by_key(|(_, c)| c.splats.len());
            let k = best.map(|(k, _)| k).unwrap_or_else(|| {
                self.chunks.push(Chunk::default());
                self.chunks.len() - 1
            });
            let c = &mut self.chunks[k];
            c.splats.extend_from_slice(run);
            c.owners.extend(std::iter::repeat_n(item, run.len()));
            c.changed();
            if let Some(i) = self.items.get_mut(&item) {
                i.chunks.push(k);
            }
        }
    }

    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        // Chunks at the end that emptied make room for smaller buffers.
        while self.chunks.last().is_some_and(|c| c.splats.is_empty()) {
            self.chunks.pop();
        }
        let have = self.buffers.as_ref().map_or(0, SplatBuffers::chunk_count);
        let need = self.chunks.len();
        let mut changed = false;
        if need > have || need < have / 4 {
            self.buffers = (need > 0).then(|| SplatBuffers::new(device, need.next_power_of_two(), 0, false, false));
            self.chunks.iter_mut().for_each(|c| c.written = false);
            changed = true;
        }
        let Some(buffers) = &mut self.buffers else {
            return changed;
        };
        // Popped chunks still hold splats in the buffers.
        for k in need..buffers.chunk_count() {
            if buffers.count(k) > 0 {
                buffers.write_chunk(queue, k, &[], &[], (Vec3::ZERO, Vec3::ZERO));
                changed = true;
            }
        }
        for (k, c) in self.chunks.iter_mut().enumerate().filter(|(_, c)| !c.written) {
            if !c.ordered {
                c.order();
            }
            buffers.write_chunk(queue, k, cast_slice(&c.splats), &[], c.bounds);
            c.written = true;
            changed = true;
        }
        changed
    }

    pub fn draw(&self) -> Option<SplatDraw<'_>> {
        self.buffers.as_ref().map(|buffers| SplatDraw {
            buffers,
            rotation: Mat3::IDENTITY,
            scale: 1.0,
            translation: Vec3::ZERO,
        })
    }

    /// The `dt.layer.click` event data of a pick on splat `splat` at `position`.
    pub fn describe(&self, splat: u32, position: Vec3) -> Option<serde_json::Value> {
        let splat = splat as usize;
        let k = self.chunks.get(splat / SPLAT_CHUNK)?.owners.get(splat % SPLAT_CHUNK)?;
        let i = self.items.get(k)?;
        Some(serde_json::json!({
            "layer": i.layer,
            "shape": i.shape.id,
            "position": position.to_array(),
        }))
    }

    /// What `<view>-layers.json` says about the layers.
    pub fn report(&self, twin: &Twin) -> serde_json::Value {
        let layers = &twin.world.layers;
        let list = layers.list().map(|(id, _)| {
            let shapes: Vec<&Shape> = layers.shapes(id).into_iter().flatten().collect();
            (id.to_owned(), serde_json::json!({ "shapes": shapes }))
        });
        serde_json::json!({
            "layers": list.collect::<serde_json::Map<_, _>>(),
            "splats": self.chunks.iter().map(|c| c.splats.len()).sum::<usize>(),
            "chunks": self.chunks.len(),
        })
    }
}
