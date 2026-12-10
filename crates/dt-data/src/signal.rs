use std::collections::HashMap;

pub type SignalId = u32;

/// Sample quality, as OPC UA and Sparkplug report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Quality {
    #[default]
    Unknown = 0,
    Good = 1,
    Uncertain = 2,
    Bad = 3,
    Stale = 4,
}

impl Quality {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Quality::Good,
            2 => Quality::Uncertain,
            3 => Quality::Bad,
            4 => Quality::Stale,
            _ => Quality::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub id: SignalId,
    pub time_ns: i64,
    pub quality: Quality,
    pub value: f64,
}

/// Signal paths and their dense ids, assigned in order of first use.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    paths: Vec<String>,
    by_path: HashMap<String, SignalId>,
}

impl Catalog {
    /// Returns the id of `path`, adding it if new.
    pub fn intern(&mut self, path: &str) -> SignalId {
        if let Some(&id) = self.by_path.get(path) {
            return id;
        }
        let id = self.paths.len() as SignalId;
        self.paths.push(path.to_owned());
        self.by_path.insert(path.to_owned(), id);
        id
    }

    pub fn get(&self, path: &str) -> Option<SignalId> {
        self.by_path.get(path).copied()
    }

    pub fn path(&self, id: SignalId) -> Option<&str> {
        self.paths.get(id as usize).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// Entries from id `from` on, for sending catalog additions.
    pub fn entries_from(&self, from: usize) -> impl Iterator<Item = (SignalId, &str)> {
        self.paths
            .iter()
            .enumerate()
            .skip(from)
            .map(|(i, p)| (i as SignalId, p.as_str()))
    }
}

/// Latest value of every signal as struct-of-arrays columns, plus the list of signals written
/// since the last `take_dirty`. Every write bumps a global epoch, so a reader can ask for what
/// changed since the epoch it last saw.
#[derive(Clone, Debug, Default)]
pub struct Store {
    pub value: Vec<f64>,
    pub time_ns: Vec<i64>,
    pub quality: Vec<Quality>,
    pub epoch: Vec<u64>,
    dirty: Vec<SignalId>,
    is_dirty: Vec<bool>,
    current: u64,
}

impl Store {
    fn grow(&mut self, n: usize) {
        if self.value.len() < n {
            self.value.resize(n, f64::NAN);
            self.time_ns.resize(n, 0);
            self.quality.resize(n, Quality::Unknown);
            self.epoch.resize(n, 0);
            self.is_dirty.resize(n, false);
        }
    }

    /// Writes samples. A sample older than the stored one for its signal is ignored.
    pub fn write(&mut self, samples: &[Sample]) {
        self.current += 1;
        for s in samples {
            let i = s.id as usize;
            self.grow(i + 1);
            if self.epoch[i] != 0 && s.time_ns < self.time_ns[i] {
                continue;
            }
            self.value[i] = s.value;
            self.time_ns[i] = s.time_ns;
            self.quality[i] = s.quality;
            self.epoch[i] = self.current;
            if !self.is_dirty[i] {
                self.is_dirty[i] = true;
                self.dirty.push(s.id);
            }
        }
    }

    /// Signals written since the last call.
    pub fn take_dirty(&mut self) -> Vec<SignalId> {
        for &id in &self.dirty {
            self.is_dirty[id as usize] = false;
        }
        std::mem::take(&mut self.dirty)
    }

    /// The epoch of the latest write; pass it to `changed_since` next time.
    pub fn epoch_now(&self) -> u64 {
        self.current
    }

    /// Latest samples of the signals written after `epoch`, for conflated sending.
    pub fn changed_since(&self, epoch: u64, mut keep: impl FnMut(SignalId) -> bool) -> Vec<Sample> {
        (0..self.value.len())
            .filter(|&i| self.epoch[i] > epoch && keep(i as SignalId))
            .map(|i| self.sample(i as SignalId))
            .collect()
    }

    pub fn sample(&self, id: SignalId) -> Sample {
        let i = id as usize;
        Sample {
            id,
            time_ns: self.time_ns[i],
            quality: self.quality[i],
            value: self.value[i],
        }
    }

    pub fn get(&self, id: SignalId) -> Option<f64> {
        let i = id as usize;
        (i < self.value.len() && self.epoch[i] != 0).then(|| self.value[i])
    }
}

/// Recent samples of the signals that charts and trails read (record D25). Only tracked signals
/// are kept, each in a ring of at most `capacity` samples.
#[derive(Clone, Debug, Default)]
pub struct History {
    rings: HashMap<SignalId, Ring>,
}

#[derive(Clone, Debug)]
struct Ring {
    capacity: usize,
    samples: std::collections::VecDeque<(i64, f64)>,
}

impl History {
    /// Samples kept per signal unless `track` asks for more: 60 s at 60 Hz.
    pub const DEFAULT_CAPACITY: usize = 3600;

    /// Starts keeping samples of `id` (from the next `record`), or grows its ring.
    pub fn track(&mut self, id: SignalId, capacity: usize) {
        let r = self.rings.entry(id).or_insert_with(|| Ring {
            capacity,
            samples: Default::default(),
        });
        r.capacity = r.capacity.max(capacity);
    }

    pub fn is_tracked(&self, id: SignalId) -> bool {
        self.rings.contains_key(&id)
    }

    /// Keeps only tracked rings for which `keep` returns true.
    pub fn retain(&mut self, mut keep: impl FnMut(SignalId) -> bool) {
        self.rings.retain(|&id, _| keep(id));
    }

    /// Appends samples of tracked signals; a sample older than the newest kept one is dropped.
    pub fn record(&mut self, samples: &[Sample]) {
        for s in samples {
            let Some(r) = self.rings.get_mut(&s.id) else { continue };
            if r.samples.back().is_some_and(|&(t, _)| s.time_ns < t) {
                continue;
            }
            if r.samples.len() == r.capacity {
                r.samples.pop_front();
            }
            r.samples.push_back((s.time_ns, s.value));
        }
    }

    /// Kept samples of `id` at or after `from_ns`, oldest first.
    pub fn since(&self, id: SignalId, from_ns: i64) -> impl Iterator<Item = (i64, f64)> + '_ {
        let r = self.rings.get(&id);
        let start = r.map_or(0, |r| r.samples.partition_point(|&(t, _)| t < from_ns));
        r.into_iter().flat_map(move |r| r.samples.range(start..).copied())
    }

    /// Time of the newest kept sample of `id`.
    pub fn latest(&self, id: SignalId) -> Option<i64> {
        self.rings.get(&id)?.samples.back().map(|&(t, _)| t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_tracked_signals_in_bounded_rings() {
        let mut h = History::default();
        h.track(1, 3);
        h.record(&[s(1, 10, 1.0), s(2, 10, 5.0), s(1, 20, 2.0), s(1, 15, 9.0)]);
        h.record(&[s(1, 30, 3.0), s(1, 40, 4.0)]);
        assert!(!h.is_tracked(2));
        assert_eq!(h.since(1, 0).collect::<Vec<_>>(), [(20, 2.0), (30, 3.0), (40, 4.0)]);
        assert_eq!(h.since(1, 30).count(), 2);
        assert_eq!(h.latest(1), Some(40));
        assert_eq!(h.since(2, 0).count(), 0);
        h.track(3, 2);
        h.record(&[s(3, 50, 7.0)]);
        h.retain(|id| id == 3);
        assert!(!h.is_tracked(1));
        assert!(h.is_tracked(3));
        assert_eq!(h.latest(3), Some(50));
    }

    fn s(id: SignalId, t: i64, v: f64) -> Sample {
        Sample {
            id,
            time_ns: t,
            quality: Quality::Good,
            value: v,
        }
    }

    #[test]
    fn store_keeps_the_newest_sample_and_lists_each_change_once() {
        let mut st = Store::default();
        st.write(&[s(2, 10, 1.0), s(2, 20, 2.0), s(0, 5, 7.0)]);
        // An out-of-order sample does not overwrite a newer one.
        st.write(&[s(2, 15, 9.0)]);
        assert_eq!(st.get(2), Some(2.0));
        assert_eq!(st.get(1), None, "never written");
        let mut d = st.take_dirty();
        d.sort();
        assert_eq!(d, vec![0, 2]);
        assert!(st.take_dirty().is_empty());
    }

    #[test]
    fn changed_since_returns_only_later_writes() {
        let mut st = Store::default();
        st.write(&[s(0, 1, 1.0), s(1, 1, 1.0)]);
        let seen = st.epoch_now();
        st.write(&[s(1, 2, 3.0)]);
        let c = st.changed_since(seen, |_| true);
        assert_eq!(c, vec![s(1, 2, 3.0)]);
        assert!(st.changed_since(st.epoch_now(), |_| true).is_empty());
    }

    #[test]
    fn catalog_ids_are_dense_and_stable() {
        let mut c = Catalog::default();
        assert_eq!(c.intern("a"), 0);
        assert_eq!(c.intern("b"), 1);
        assert_eq!(c.intern("a"), 0);
        assert_eq!(c.entries_from(1).collect::<Vec<_>>(), vec![(1, "b")]);
    }
}
