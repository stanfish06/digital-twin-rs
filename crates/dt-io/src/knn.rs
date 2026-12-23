//! Nearest neighbours in a balanced k-d tree stored in the point array itself: the median of a
//! range is its root, the halves on either side are its subtrees.

use glam::Vec3;

/// Ranges this short are scanned instead of split.
const LEAF: usize = 12;
/// Ranges longer than this build their halves in parallel.
const PARALLEL: usize = 1 << 15;

pub struct KdTree {
    /// Points in tree order with their index in the input.
    points: Vec<(Vec3, u32)>,
    /// Split axis of the range whose median is at this position.
    axes: Vec<u8>,
}

/// The `K` nearest points found so far, nearest first.
pub struct Nearest<const K: usize> {
    pub dist2: [f32; K],
    pub index: [u32; K],
    pub len: usize,
}

impl<const K: usize> Nearest<K> {
    fn worst(&self) -> f32 {
        if self.len < K { f32::INFINITY } else { self.dist2[K - 1] }
    }

    fn insert(&mut self, d2: f32, i: u32) {
        if d2 >= self.worst() {
            return;
        }
        let mut at = self.len.min(K - 1);
        while at > 0 && self.dist2[at - 1] > d2 {
            self.dist2[at] = self.dist2[at - 1];
            self.index[at] = self.index[at - 1];
            at -= 1;
        }
        self.dist2[at] = d2;
        self.index[at] = i;
        self.len = (self.len + 1).min(K);
    }
}

fn build(points: &mut [(Vec3, u32)], axes: &mut [u8]) {
    if points.len() <= LEAF {
        return;
    }
    let (lo, hi) = points
        .iter()
        .fold((Vec3::MAX, Vec3::MIN), |(lo, hi), (p, _)| (lo.min(*p), hi.max(*p)));
    let axis = (hi - lo).max_position();
    let mid = points.len() / 2;
    points.select_nth_unstable_by(mid, |a, b| a.0[axis].total_cmp(&b.0[axis]));
    axes[mid] = axis as u8;
    let (pl, pr) = points.split_at_mut(mid);
    let (al, ar) = axes.split_at_mut(mid);
    if pl.len() > PARALLEL {
        rayon::join(|| build(pl, al), || build(&mut pr[1..], &mut ar[1..]));
    } else {
        build(pl, al);
        build(&mut pr[1..], &mut ar[1..]);
    }
}

impl KdTree {
    pub fn new(points: &[Vec3]) -> Self {
        let mut points: Vec<(Vec3, u32)> = points.iter().zip(0u32..).map(|(p, i)| (*p, i)).collect();
        let mut axes = vec![0u8; points.len()];
        build(&mut points, &mut axes);
        Self { points, axes }
    }

    /// The `K` points nearest to `p`; a point of the tree finds itself first.
    pub fn nearest<const K: usize>(&self, p: Vec3) -> Nearest<K> {
        let mut best = Nearest {
            dist2: [f32::INFINITY; K],
            index: [0; K],
            len: 0,
        };
        self.search(0, self.points.len(), p, &mut best);
        best
    }

    fn search<const K: usize>(&self, lo: usize, hi: usize, p: Vec3, best: &mut Nearest<K>) {
        if hi - lo <= LEAF {
            for (q, i) in &self.points[lo..hi] {
                best.insert(q.distance_squared(p), *i);
            }
            return;
        }
        let mid = lo + (hi - lo) / 2;
        let (q, i) = self.points[mid];
        best.insert(q.distance_squared(p), i);
        let axis = self.axes[mid] as usize;
        let side = p[axis] - q[axis];
        let (near, far) = if side < 0.0 {
            ((lo, mid), (mid + 1, hi))
        } else {
            ((mid + 1, hi), (lo, mid))
        };
        self.search(near.0, near.1, p, best);
        // The other half can only hold closer points when the split plane is nearer than the worst.
        if side * side < best.worst() {
            self.search(far.0, far.1, p, best);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_brute_force() {
        let mut s = 7u32;
        let mut r = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        // Duplicates included: scanners return the same point twice.
        let mut pts: Vec<Vec3> = (0..3000).map(|_| Vec3::new(r() * 10.0, r() * 3.0, r())).collect();
        pts.extend_from_within(..50);
        let tree = KdTree::new(&pts);
        for q in pts.iter().step_by(37) {
            let got = tree.nearest::<8>(*q);
            let mut all: Vec<f32> = pts.iter().map(|p| p.distance_squared(*q)).collect();
            all.sort_by(f32::total_cmp);
            assert_eq!(got.len, 8);
            assert_eq!(got.dist2.as_slice(), &all[..8]);
            assert!(
                got.index
                    .iter()
                    .zip(got.dist2)
                    .all(|(i, d)| pts[*i as usize].distance_squared(*q) == d)
            );
        }
    }

    #[test]
    fn fewer_points_than_asked() {
        assert_eq!(KdTree::new(&[Vec3::ZERO, Vec3::X]).nearest::<8>(Vec3::ZERO).len, 2);
        assert_eq!(KdTree::new(&[]).nearest::<8>(Vec3::ZERO).len, 0);
    }
}
