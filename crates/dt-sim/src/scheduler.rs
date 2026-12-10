//! Fixed-timestep solver scheduler with accumulator, sub-step cap, pause and time scale.

/// Fixed-step accumulator shared by one solver instance.
#[derive(Clone, Debug)]
pub struct Scheduler {
    /// Fixed step size in seconds.
    pub dt: f32,
    /// Maximum sub-steps allowed in a single frame.
    pub max_substeps: u32,
    /// Scales incoming real time without changing `dt` (preserves solver stability).
    pub time_scale: f32,
    pub paused: bool,
    accumulator: f32,
    sim_time: f64,
    step_count: u64,
}

impl Scheduler {
    pub fn new(dt: f32, max_substeps: u32) -> Self {
        Self {
            dt: dt.max(1e-4),
            max_substeps: max_substeps.max(1),
            time_scale: 1.0,
            paused: false,
            accumulator: 0.0,
            sim_time: 0.0,
            step_count: 0,
        }
    }

    pub fn sim_time(&self) -> f64 {
        self.sim_time
    }

    pub fn step_count(&self) -> u64 {
        self.step_count
    }

    pub fn set_state(&mut self, sim_time: f64, step_count: u64) {
        self.sim_time = sim_time;
        self.step_count = step_count;
        self.accumulator = 0.0;
    }

    /// Accumulates `real_dt` and invokes `run_step(sim_time, dt)` for each due fixed step.
    /// Returns the number of steps executed this frame.
    pub fn advance(&mut self, real_dt: f32, mut run_step: impl FnMut(f64, f32)) -> u32 {
        if self.paused || !real_dt.is_finite() || real_dt <= 0.0 {
            return 0;
        }
        let dt = self.dt.max(1e-4);
        let max_accum = dt * self.max_substeps as f32;
        self.accumulator = (self.accumulator + real_dt * self.time_scale.max(0.0)).min(max_accum);
        let mut steps = 0;
        while self.accumulator >= dt && steps < self.max_substeps {
            self.accumulator -= dt;
            self.sim_time += dt as f64;
            self.step_count += 1;
            run_step(self.sim_time, dt);
            steps += 1;
        }
        steps
    }

    /// Runs exactly one fixed step even while paused.
    pub fn single_step(&mut self, mut run_step: impl FnMut(f64, f32)) {
        let dt = self.dt.max(1e-4);
        self.sim_time += dt as f64;
        self.step_count += 1;
        run_step(self.sim_time, dt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_step_accumulator_caps_and_pauses() {
        let mut s = Scheduler::new(1.0 / 60.0, 4);
        let mut ran = 0;
        // Half a step accumulates without firing.
        assert_eq!(s.advance(1.0 / 120.0, |_, _| ran += 1), 0);
        assert_eq!(ran, 0);
        // Another half fires 1 exact fixed step.
        assert_eq!(
            s.advance(1.0 / 120.0, |_, dt| {
                assert!((dt - 1.0 / 60.0).abs() < 1e-6);
                ran += 1;
            }),
            1
        );
        assert_eq!(s.step_count(), 1);

        // Huge frame spike is capped at max_substeps.
        assert_eq!(s.advance(5.0, |_, _| ran += 1), 4);
        assert_eq!(s.step_count(), 5);

        // Pause freezes advance; single_step still runs one step.
        s.paused = true;
        assert_eq!(s.advance(0.1, |_, _| ran += 1), 0);
        s.single_step(|_, _| ran += 1);
        assert_eq!(s.step_count(), 6);
        assert_eq!(ran, 6);
    }
}
