/// Per-instance state that bindings and the API write and the renderer uploads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstanceState {
    /// Color override as sRGB RGBA8 (red in the low byte); alpha is the blend over the material
    /// color, 0 for none.
    pub color: u32,
    /// `HIDDEN` and `HIGHLIGHT` bits.
    pub flags: u32,
    /// Outline color as sRGB RGBA8; alpha is the strength, 0 for none.
    pub outline: u32,
}

impl InstanceState {
    pub const HIDDEN: u32 = 1;
    pub const HIGHLIGHT: u32 = 2;
}

/// One state per instance, plus the range written since the last upload.
#[derive(Clone, Debug, Default)]
pub struct InstanceStates {
    pub states: Vec<InstanceState>,
    dirty: Option<(usize, usize)>,
}

impl InstanceStates {
    pub fn new(n: usize) -> Self {
        Self {
            states: vec![InstanceState::default(); n],
            dirty: None,
        }
    }

    pub fn set(&mut self, i: usize, s: InstanceState) {
        if self.states[i] == s {
            return;
        }
        self.states[i] = s;
        self.dirty = Some(match self.dirty {
            Some((a, b)) => (a.min(i), b.max(i + 1)),
            None => (i, i + 1),
        });
    }

    pub fn get(&self, i: usize) -> InstanceState {
        self.states[i]
    }

    /// The written range `[start, end)` since the last call.
    pub fn take_dirty(&mut self) -> Option<(usize, usize)> {
        self.dirty.take()
    }

    /// Marks every instance written, after a reset or for the first upload.
    pub fn mark_all(&mut self) {
        if !self.states.is_empty() {
            self.dirty = Some((0, self.states.len()));
        }
    }
}
