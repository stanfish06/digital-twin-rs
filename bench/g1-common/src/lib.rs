//! Shared pieces of the G1 benchmarks: command-line arguments, the per-view frame schedule,
//! statistics and the JSON report that both benchmarks write.

use clap::Parser;
use dt_scenegen::{FactoryParams, View};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use web_time::Instant;

#[cfg(target_arch = "wasm32")]
pub mod web;

#[derive(Parser, Clone, Debug)]
pub struct BenchArgs {
    /// Number of parts in the generated factory.
    #[arg(long, default_value_t = 100_000)]
    pub parts: usize,
    #[arg(long, default_value_t = 1)]
    pub seed: u64,
    /// Dimension variants per part family (more variants, more unique meshes).
    #[arg(long, default_value_t = 8)]
    pub variety: u32,
    /// Window size in physical pixels.
    #[arg(long, default_value_t = 1920)]
    pub width: u32,
    #[arg(long, default_value_t = 1080)]
    pub height: u32,
    /// Frames rendered per view before measuring.
    #[arg(long, default_value_t = 120)]
    pub warmup: u32,
    /// Frames measured per view.
    #[arg(long, default_value_t = 300)]
    pub frames: u32,
    /// Comma-separated view names; all views when empty.
    #[arg(long, default_value = "")]
    pub views: String,
    /// Report path; default bench/results/<bench>-<parts>.json.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Save one PNG per view next to the report.
    #[arg(long)]
    pub screenshots: bool,
    /// Present with vsync. Off by default so frame time is not capped at the refresh rate.
    #[arg(long)]
    pub vsync: bool,
}

impl BenchArgs {
    pub fn factory(&self) -> FactoryParams {
        FactoryParams {
            parts: self.parts,
            seed: self.seed,
            variety: self.variety,
            ..Default::default()
        }
    }

    /// Views selected by `--views`, in scene order.
    pub fn select_views(&self, all: &[View]) -> Vec<View> {
        let wanted: Vec<&str> = self.views.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        all.iter()
            .filter(|v| wanted.is_empty() || wanted.contains(&v.name.as_str()))
            .cloned()
            .collect()
    }

    pub fn report_path(&self, bench: &str) -> PathBuf {
        self.out
            .clone()
            .unwrap_or_else(|| results_dir().join(format!("{bench}-{}.json", self.parts)))
    }
}

/// `$DT_RESULTS` or `bench/results`.
pub fn results_dir() -> PathBuf {
    std::env::var_os("DT_RESULTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("bench/results"))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub min: f64,
    pub max: f64,
}

impl Stats {
    pub fn of(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut s = samples.to_vec();
        s.sort_by(f64::total_cmp);
        let q = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
        Self {
            mean: s.iter().sum::<f64>() / s.len() as f64,
            p50: q(0.5),
            p95: q(0.95),
            p99: q(0.99),
            min: s[0],
            max: s[s.len() - 1],
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ViewResult {
    pub name: String,
    pub frames: usize,
    /// Wall-clock time between consecutive frames.
    pub frame_ms: Stats,
    /// GPU time per pass from timestamp queries, when the adapter supports them.
    pub gpu_ms: BTreeMap<String, Stats>,
    /// Bench-specific counts, e.g. visible instances or drawn clusters.
    pub counters: BTreeMap<String, f64>,
    pub screenshot: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub bench: String,
    pub backend: String,
    pub adapter: String,
    pub driver: String,
    pub width: u32,
    pub height: u32,
    pub parts: usize,
    pub unique_meshes: usize,
    pub instanced_triangles: u64,
    pub settings: BTreeMap<String, String>,
    pub views: Vec<ViewResult>,
}

impl Report {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serializes")
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.to_json())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Warmup,
    Measure,
    /// One extra frame at the final pose, for a screenshot.
    Capture,
}

/// Camera for one frame.
#[derive(Clone, Copy, Debug)]
pub struct FramePlan {
    pub view: usize,
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y_deg: f32,
    /// Render this frame to a screenshot.
    pub capture: bool,
    /// First measured frame of the view.
    pub measure_start: bool,
    /// Last untimed frame before measurement; benches read back per-view counters here.
    pub last_warmup: bool,
}

/// Walks the views: warmup frames, measured frames, then an optional capture frame per view.
/// Path views move during warmup and measurement alike, so the measured frames cover the path.
pub struct ViewRunner {
    views: Vec<View>,
    warmup: u32,
    frames: u32,
    capture: bool,
    view: usize,
    phase: Phase,
    frame: u32,
    last: Option<Instant>,
    results: Vec<ViewResult>,
    frame_samples: Vec<f64>,
    gpu_samples: BTreeMap<String, Vec<f64>>,
}

impl ViewRunner {
    pub fn new(views: Vec<View>, args: &BenchArgs) -> Self {
        let results = views
            .iter()
            .map(|v| ViewResult {
                name: v.name.clone(),
                ..Default::default()
            })
            .collect();
        Self {
            views,
            warmup: args.warmup.max(1),
            frames: args.frames.max(1),
            capture: args.screenshots,
            view: 0,
            phase: Phase::Warmup,
            frame: 0,
            last: None,
            results,
            frame_samples: Vec::new(),
            gpu_samples: BTreeMap::new(),
        }
    }

    pub fn finished(&self) -> bool {
        self.view >= self.views.len()
    }

    /// Plan for the next frame, or `None` when all views are done. Call once per frame.
    pub fn begin_frame(&mut self) -> Option<FramePlan> {
        let now = Instant::now();
        if self.phase == Phase::Measure
            && let Some(last) = self.last
        {
            self.frame_samples.push((now - last).as_secs_f64() * 1e3);
        }
        self.last = Some(now);
        self.advance();
        let v = self.views.get(self.view)?;
        // `advance` has already counted this frame.
        let index = self.frame - 1;
        let t = match self.phase {
            Phase::Warmup => 0.0,
            Phase::Measure => index as f32 / self.frames as f32,
            Phase::Capture => 0.0,
        };
        let (eye, target) = v.pose(t);
        Some(FramePlan {
            view: self.view,
            eye,
            target,
            fov_y_deg: v.fov_y_deg,
            capture: self.phase == Phase::Capture,
            measure_start: self.phase == Phase::Measure && index == 0,
            last_warmup: self.phase == Phase::Warmup && index + 1 == self.warmup,
        })
    }

    /// Moves to the next phase or view when the current one has its frame count.
    fn advance(&mut self) {
        loop {
            let done = match self.phase {
                Phase::Warmup => self.frame >= self.warmup,
                // Frame i is timed at the start of frame i + 1, so the last sample of a view
                // arrives with the call that ends it.
                Phase::Measure => self.frame >= self.frames,
                Phase::Capture => self.frame >= 1,
            };
            if !done || self.finished() {
                self.frame += 1;
                return;
            }
            self.frame = 0;
            self.phase = match self.phase {
                Phase::Warmup => Phase::Measure,
                Phase::Measure => {
                    self.close_view();
                    if self.capture { Phase::Capture } else { self.next_view() }
                }
                Phase::Capture => self.next_view(),
            };
            // The frame after a measured run starts a new timing interval.
            self.last = Some(Instant::now());
        }
    }

    fn close_view(&mut self) {
        let r = &mut self.results[self.view];
        r.frames = self.frame_samples.len();
        r.frame_ms = Stats::of(&self.frame_samples);
        r.gpu_ms = self
            .gpu_samples
            .iter()
            .map(|(k, v)| (k.clone(), Stats::of(v)))
            .collect();
        self.frame_samples.clear();
        self.gpu_samples.clear();
    }

    fn next_view(&mut self) -> Phase {
        self.view += 1;
        Phase::Warmup
    }

    /// GPU pass time for a frame of the current view; ignored outside measurement.
    pub fn record_gpu(&mut self, pass: &str, ms: f64) {
        if self.phase == Phase::Measure {
            self.gpu_samples.entry(pass.to_string()).or_default().push(ms);
        }
    }

    pub fn measuring(&self) -> bool {
        self.phase == Phase::Measure
    }

    pub fn set_counter(&mut self, view: usize, name: &str, value: f64) {
        if let Some(r) = self.results.get_mut(view) {
            r.counters.insert(name.to_string(), value);
        }
    }

    pub fn set_screenshot(&mut self, view: usize, path: String) {
        if let Some(r) = self.results.get_mut(view) {
            r.screenshot = Some(path);
        }
    }

    pub fn view_name(&self, view: usize) -> &str {
        &self.views[view].name
    }

    pub fn into_results(self) -> Vec<ViewResult> {
        self.results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(warmup: u32, frames: u32, screenshots: bool) -> BenchArgs {
        let mut a = BenchArgs::parse_from(["bench"]);
        a.warmup = warmup;
        a.frames = frames;
        a.screenshots = screenshots;
        a
    }

    fn view(name: &str) -> View {
        View {
            name: name.into(),
            keys: vec![([0.0; 3], [1.0, 0.0, 0.0])],
            fov_y_deg: 60.0,
        }
    }

    #[test]
    fn runner_measures_each_view_and_captures_once() {
        let mut r = ViewRunner::new(vec![view("a"), view("b")], &args(2, 5, true));
        // Warmup must be at least 1 for `last_warmup`; the benches enforce that.
        let mut plans = Vec::new();
        while let Some(p) = r.begin_frame() {
            plans.push(p);
            assert!(plans.len() < 100);
        }
        // Per view: 2 warmup + 5 measured + 1 capture.
        assert_eq!(plans.len(), 2 * (2 + 5 + 1));
        assert_eq!(plans.iter().filter(|p| p.capture).count(), 2);
        assert_eq!(plans.iter().filter(|p| p.measure_start).count(), 2);
        assert_eq!(plans.iter().filter(|p| p.last_warmup).count(), 2);
        let res = r.into_results();
        assert!(res.iter().all(|v| v.frames == 5));
    }

    #[test]
    fn stats_percentiles() {
        let s = Stats::of(&(1..=100).map(f64::from).collect::<Vec<_>>());
        assert_eq!((s.min, s.max, s.p50), (1.0, 100.0, 51.0));
        assert!((s.mean - 50.5).abs() < 1e-9);
    }
}
