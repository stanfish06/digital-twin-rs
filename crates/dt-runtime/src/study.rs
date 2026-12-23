//! Compares variants of a line without a server or a window (record D42): each scenario of a study
//! file runs the document's line from an empty one with some signals set differently, for hours of
//! simulation time, as fast as the machine allows.

use crate::physics::{Reading, Sim};
use anyhow::Context;
use dt_data::{Document, StationState, StationTotals};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const HEARTBEAT: Duration = Duration::from_secs(10);
/// Simulated seconds between two looks at a run: what it reports progress by and how exactly it
/// knows when the last part left.
const SLICE: f64 = 10.0;
/// A run stopped when nothing left for this share of its measured time.
const STOPPED: f64 = 0.1;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Study {
    /// Simulated hours each run measures.
    pub hours: f64,
    /// Simulated minutes before that, for the line to fill.
    #[serde(default = "warmup")]
    pub warmup_minutes: f64,
    /// Each scenario runs once per seed. The scenarios share their random times where they do not
    /// differ, so their runs with one seed compare like with like.
    pub seeds: Vec<u64>,
    /// The first is what the others are compared with.
    pub scenarios: Vec<Scenario>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    /// Signals in place of the document's `defaults`.
    #[serde(default)]
    pub set: BTreeMap<String, f64>,
}

fn warmup() -> f64 {
    10.0
}

/// One scenario with one seed, over the measured time.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub scenario: usize,
    pub seed: u64,
    /// Parts that went in and out.
    pub entered: u64,
    pub left: u64,
    /// Parts on the line at the end.
    pub inside: usize,
    /// Simulated seconds from the start of the run to the last part that left, when nothing did
    /// for a long time at the end.
    pub stopped: Option<f64>,
    pub stations: Vec<(String, StationTotals)>,
}

impl Study {
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
    }

    fn check(&self, document: &Document) -> anyhow::Result<()> {
        let spec = document.physics.as_ref().context("the document has no physics entry")?;
        anyhow::ensure!(!spec.stations.is_empty(), "the document has no stations");
        anyhow::ensure!(!spec.exits.is_empty(), "the document has no exits to count at");
        anyhow::ensure!(self.hours.is_finite() && self.hours > 0.0, "hours must be more than 0");
        anyhow::ensure!(
            self.warmup_minutes.is_finite() && self.warmup_minutes >= 0.0,
            "warmup_minutes must not be negative"
        );
        anyhow::ensure!(
            !self.seeds.is_empty() && !self.scenarios.is_empty(),
            "a study needs seeds and scenarios"
        );
        let mut names = HashSet::new();
        for s in &self.scenarios {
            anyhow::ensure!(names.insert(&s.name), "two scenarios are called {:?}", s.name);
            // A misspelled signal would leave the scenario equal to the first.
            if let Some(path) = s.set.keys().find(|p| !spec.defaults.contains_key(*p)) {
                anyhow::bail!(
                    "scenario {:?} sets {path:?}, which the document's defaults do not have",
                    s.name
                );
            }
        }
        Ok(())
    }

    /// Runs every scenario with every seed, as many at once as the machine has cores. `repeat` runs the
    /// first one a second time and fails unless it gives the same numbers. `model` makes the part model.
    pub fn run(
        &self,
        document: &Document,
        model: impl Fn() -> anyhow::Result<dt_data::Model> + Sync,
        repeat: bool,
    ) -> anyhow::Result<Vec<Run>> {
        self.check(document)?;
        let mut jobs: Vec<(usize, u64)> = (0..self.scenarios.len())
            .flat_map(|s| self.seeds.iter().map(move |&seed| (s, seed)))
            .collect();
        if repeat {
            jobs.push(jobs[0]);
        }
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(jobs.len());
        let per_run = self.warmup_minutes * 60.0 + self.hours * 3600.0;
        log::info!(
            "study: {} runs of {:.1} h, {threads} at once",
            jobs.len(),
            per_run / 3600.0
        );
        let (next, done, simulated) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0));
        let results: Vec<Mutex<Option<anyhow::Result<Run>>>> = jobs.iter().map(|_| Mutex::new(None)).collect();
        let t0 = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some(k) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|&k| k < jobs.len()) {
                        let (scenario, seed) = jobs[k];
                        let r = model()
                            .and_then(|m| self.one(document, m, scenario, seed, &simulated))
                            .with_context(|| format!("scenario {:?}, seed {seed}", self.scenarios[scenario].name));
                        *results[k].lock().expect("a run's result") = Some(r);
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let mut beat = Instant::now();
            while done.load(Ordering::Relaxed) < jobs.len() {
                std::thread::sleep(Duration::from_millis(100));
                if beat.elapsed() >= HEARTBEAT {
                    beat = Instant::now();
                    let share = simulated.load(Ordering::Relaxed) as f64 / (per_run * jobs.len() as f64);
                    let left = t0.elapsed().as_secs_f64() * (1.0 / share.max(1e-6) - 1.0);
                    log::info!(
                        "study: {} of {} runs done, {:.0}% simulated, about {:.0} s left",
                        done.load(Ordering::Relaxed),
                        jobs.len(),
                        share * 100.0,
                        left
                    );
                }
            }
        });
        let mut runs = Vec::new();
        for r in results {
            runs.push(r.into_inner().expect("a run's result").expect("every job ran")?);
        }
        let real = t0.elapsed().as_secs_f64();
        log::info!(
            "study: {:.1} h simulated in {real:.0} s, {:.0} times real time",
            per_run * jobs.len() as f64 / 3600.0,
            per_run * jobs.len() as f64 / real
        );
        if repeat {
            let again = runs.pop().expect("the repeated run");
            anyhow::ensure!(
                again == runs[0],
                "the first run gave other numbers the second time: {again:?}, not {:?}",
                runs[0]
            );
            log::info!("study: the first run gave the same numbers twice");
        }
        Ok(runs)
    }

    fn one(
        &self,
        document: &Document,
        model: dt_data::Model,
        scenario: usize,
        seed: u64,
        simulated: &AtomicU64,
    ) -> anyhow::Result<Run> {
        let mut document = document.clone();
        let spec = document.physics.as_mut().expect("checked");
        spec.seed = seed;
        spec.defaults.extend(self.scenarios[scenario].set.clone());
        let mut sim = Sim::headless(document, model).map_err(anyhow::Error::msg)?;
        let warmup = self.warmup_minutes * 60.0;
        let end = warmup + self.hours * 3600.0;
        let mut start = sim.reading();
        let mut last_out = (start.left, 0.0);
        // The end of the warm-up is a slice's end, too.
        let mut at = 0.0;
        while at < end {
            let to = if at < warmup {
                (at + SLICE).min(warmup)
            } else {
                (at + SLICE).min(end)
            };
            sim.run_until(to);
            let now = sim.reading();
            if now.left > last_out.0 {
                last_out = (now.left, to);
            }
            simulated.fetch_add((to - at).round() as u64, Ordering::Relaxed);
            at = to;
            if at == warmup {
                start = now;
            }
        }
        let now = sim.reading();
        let Reading {
            entered,
            left,
            inside,
            stations,
        } = now;
        Ok(Run {
            scenario,
            seed,
            entered: entered - start.entered,
            left: left - start.left,
            inside,
            stopped: Some(last_out.1).filter(|t| end - t > STOPPED * (end - warmup)),
            stations: (stations.into_iter().zip(start.stations))
                .map(|((id, now), (_, was))| (id, now.since(&was)))
                .collect(),
        })
    }

    /// Parts per hour.
    fn rate(&self, r: &Run) -> f64 {
        r.left as f64 / self.hours
    }

    /// What a user reads: a line per scenario, then where each station's time went. Belts, which never
    /// work on a part, are left out.
    pub fn report(&self, runs: &[Run]) -> String {
        let of = |s: usize| runs.iter().filter(move |r| r.scenario == s);
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let rates: Vec<Vec<f64>> = (0..self.scenarios.len())
            .map(|s| of(s).map(|r| self.rate(r)).collect())
            .collect();
        let base = mean(&rates[0]);
        let wide = self
            .scenarios
            .iter()
            .map(|s| s.name.chars().count())
            .max()
            .unwrap_or(0)
            .max(8);
        let mut out = String::new();
        let seeds = if self.seeds.len() == 1 { "seed" } else { "seeds" };
        writeln!(
            out,
            "Parts out per hour over {} h, {} {seeds}",
            self.hours,
            self.seeds.len()
        )
        .unwrap();
        writeln!(
            out,
            "\n{:wide$}  {:>6}  {:>13}  {:>7}  busiest station",
            "scenario", "mean", "lowest-highest", "change"
        )
        .unwrap();
        for (s, scenario) in self.scenarios.iter().enumerate() {
            let v = &rates[s];
            let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x), h.max(x)));
            let shares = self.shares(runs, s);
            let used = |x: &[f64; 5]| x[StationState::Busy as usize] + x[StationState::Down as usize];
            let top = shares.iter().max_by(|a, b| used(&a.1).total_cmp(&used(&b.1)));
            let change = if s == 0 || base == 0.0 {
                String::new()
            } else {
                format!("{:+.1}%", (mean(v) / base - 1.0) * 100.0)
            };
            writeln!(
                out,
                "{:wide$}  {:>6.0}  {:>14}  {:>7}  {}",
                scenario.name,
                mean(v),
                format!("{lo:.0}-{hi:.0}"),
                change,
                top.map_or(String::new(), |(id, x)| format!(
                    "{id}, {:.0}% busy or down",
                    used(x) * 100.0
                ))
            )
            .unwrap();
        }
        let ids = runs[0]
            .stations
            .iter()
            .map(|(id, _)| id.len())
            .max()
            .unwrap_or(0)
            .max(7);
        writeln!(
            out,
            "\n{:wide$}  {:ids$}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}",
            "scenario", "station", "busy", "blocked", "waiting", "down", "off"
        )
        .unwrap();
        for (s, scenario) in self.scenarios.iter().enumerate() {
            for (id, x) in self.shares(runs, s) {
                let p = |k: StationState| format!("{:.1}%", x[k as usize] * 100.0);
                use StationState::*;
                writeln!(
                    out,
                    "{:wide$}  {id:ids$}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}",
                    scenario.name,
                    p(Busy),
                    p(Blocked),
                    p(Waiting),
                    p(Down),
                    p(Off)
                )
                .unwrap();
            }
        }
        for r in runs {
            if let Some(t) = r.stopped {
                writeln!(
                    out,
                    "\nThe line stopped in {:?} with seed {}: nothing left after {:.1} h.",
                    self.scenarios[r.scenario].name,
                    r.seed,
                    t / 3600.0
                )
                .unwrap();
            }
        }
        out
    }

    /// Share of the time each station of scenario `s` spent per state over its runs, without those that
    /// neither work nor break down in any run of the study.
    fn shares(&self, runs: &[Run], s: usize) -> Vec<(String, [f64; 5])> {
        let works = |k: usize| {
            runs.iter()
                .map(|r| &r.stations[k].1.seconds)
                .any(|s| s[StationState::Busy as usize] + s[StationState::Down as usize] > 0.0)
        };
        let own: Vec<&Run> = runs.iter().filter(|r| r.scenario == s).collect();
        (0..runs[0].stations.len())
            .filter(|&k| works(k))
            .map(|k| {
                let mut x = [0.0; 5];
                for r in &own {
                    let seconds = &r.stations[k].1.seconds;
                    let all: f64 = seconds.iter().sum();
                    x.iter_mut()
                        .zip(seconds)
                        .for_each(|(x, s)| *x += s / all / own.len() as f64);
                }
                (runs[0].stations[k].0.clone(), x)
            })
            .collect()
    }

    /// `runs.csv` and `stations.csv`: every run, for a spreadsheet.
    pub fn csv(&self, runs: &[Run]) -> [(&'static str, String); 2] {
        let quoted = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let name = |r: &Run| quoted(&self.scenarios[r.scenario].name);
        let mut a = "scenario,seed,hours,entered,left,left_per_hour,inside_at_end\n".to_owned();
        let mut b = "scenario,seed,station,waiting_s,busy_s,blocked_s,down_s,off_s,cycles,breakdowns\n".to_owned();
        for r in runs {
            writeln!(
                a,
                "{},{},{},{},{},{:.3},{}",
                name(r),
                r.seed,
                self.hours,
                r.entered,
                r.left,
                self.rate(r),
                r.inside
            )
            .unwrap();
            for (id, t) in &r.stations {
                let s = t.seconds.map(|s| format!("{s:.3}")).join(",");
                writeln!(
                    b,
                    "{},{},{},{s},{},{}",
                    name(r),
                    r.seed,
                    quoted(id),
                    t.cycles,
                    t.failures
                )
                .unwrap();
            }
        }
        [("runs.csv", a), ("stations.csv", b)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Document {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("documents/line.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn model() -> anyhow::Result<dt_data::Model> {
        let scene = dt_scenegen::factory(&dt_scenegen::FactoryParams {
            parts: 20_000,
            stock: 24,
            ..Default::default()
        });
        dt_data::Model::new(crate::factory::model(scene)).map_err(anyhow::Error::msg)
    }

    #[test]
    fn a_study_repeats_and_measures_without_its_warm_up() {
        let study: Study = serde_json::from_value(serde_json::json!({
            "hours": 0.05, "warmup_minutes": 2, "seeds": [1],
            "scenarios": [{"name": "One"}, {"name": "Two, with \"both\"", "set": {"robot/2/on": 1}}]
        }))
        .unwrap();
        let runs = study.run(&document(), model, true).unwrap();
        assert_eq!(runs.len(), 2);
        for r in &runs {
            assert!(r.left > 10 && r.stopped.is_none(), "{r:?}");
            for (id, t) in &r.stations {
                assert!((t.seconds.iter().sum::<f64>() - 180.0).abs() < 0.1, "{id}: {t:?}");
            }
        }
        assert!(runs[1].left > runs[0].left, "{} and {}", runs[0].left, runs[1].left);
        let report = study.report(&runs);
        assert!(report.contains("robot-1") && !report.contains("belt-feed"), "{report}");
        let [(_, a), (_, b)] = study.csv(&runs);
        assert_eq!(a.lines().count(), 3);
        assert!(a.contains("\"Two, with \"\"both\"\"\",1,0.05,"), "{a}");
        assert_eq!(b.lines().count(), 1 + 2 * runs[0].stations.len());
    }

    #[test]
    fn a_station_down_all_along_is_reported_and_ids_are_quoted() {
        let study: Study = serde_json::from_str(r#"{"hours": 1, "seeds": [1], "scenarios": [{"name": "a"}]}"#).unwrap();
        let spent = |seconds| StationTotals {
            seconds,
            ..Default::default()
        };
        let run = Run {
            scenario: 0,
            seed: 1,
            entered: 0,
            left: 0,
            inside: 0,
            stopped: Some(0.0),
            stations: vec![
                ("press, main".into(), spent([0.0, 0.0, 0.0, 3600.0, 0.0])),
                ("belt".into(), spent([3600.0, 0.0, 0.0, 0.0, 0.0])),
            ],
        };
        let report = study.report(std::slice::from_ref(&run));
        assert!(
            report.contains("press, main, 100% busy or down") && !report.contains("belt"),
            "{report}"
        );
        assert!(study.csv(&[run])[1].1.contains("\"a\",1,\"press, main\",0.000,"));
    }

    #[test]
    fn a_study_with_a_wrong_signal_or_no_seeds_is_refused() {
        for (json, why) in [
            (
                r#"{"hours": 1, "seeds": [1], "scenarios": [{"name": "a", "set": {"pres/0/speed": 1}}]}"#,
                "pres/0/speed",
            ),
            (r#"{"hours": 1, "seeds": [], "scenarios": [{"name": "a"}]}"#, "seeds"),
            (r#"{"hours": 0, "seeds": [1], "scenarios": [{"name": "a"}]}"#, "hours"),
            (
                r#"{"hours": 1, "seeds": [1], "scenarios": [{"name": "a"}, {"name": "a"}]}"#,
                "two scenarios",
            ),
        ] {
            let study: Study = serde_json::from_str(json).unwrap();
            let e = study.run(&document(), model, false).unwrap_err();
            assert!(e.to_string().contains(why), "{e} for {json}");
        }
    }
}
