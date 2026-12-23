//! Durations that vary: constants, signals or draws from a distribution. Draws come from a stream of
//! their own per use, seeded by the document and a name, so runs repeat and a change to one entry
//! leaves the draws of the others as they were.

use crate::motion::{Drive, DriveSpec, MotionPart, Value, value};
use crate::{Catalog, SignalId, Store};
use serde::{Deserialize, Serialize};

/// Seconds: an amount, or a draw with a mean.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TimeSpec {
    Random(RandomSpec),
    Fixed(Drive),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RandomSpec {
    pub law: Law,
    /// Seconds.
    pub mean: Drive,
    /// Standard deviation over the mean, for `lognormal`; an exponential's is 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cv: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Law {
    /// Independent arrivals and failures: the time to the next does not depend on the last.
    Exponential,
    /// Work times: above 0, with a tail of long ones.
    Lognormal,
}

/// A resolved `TimeSpec` with its random stream.
#[derive(Clone, Debug)]
pub(crate) struct Span {
    mean: Value,
    /// Law and `cv`.
    law: Option<(Law, f64)>,
    rng: Rng,
    /// `rng` before its first draw.
    first: Rng,
}

impl Span {
    /// `name` tells this use from the others under one `seed`.
    pub(crate) fn resolve(
        spec: &TimeSpec,
        parts: &[MotionPart],
        part: usize,
        catalog: &mut Catalog,
        seed: u64,
        name: &str,
    ) -> Result<Self, String> {
        let (mean, law) = match spec {
            TimeSpec::Fixed(d) => (d, None),
            TimeSpec::Random(r) => {
                let cv = match (r.law, r.cv) {
                    (Law::Exponential, None) => 1.0,
                    (Law::Exponential, Some(_)) => return Err("an exponential time has no cv".into()),
                    (Law::Lognormal, Some(cv)) if cv.is_finite() && cv >= 0.0 => cv,
                    (Law::Lognormal, _) => return Err("a lognormal time needs a cv of 0 or more".into()),
                };
                (&r.mean, Some((r.law, cv)))
            }
        };
        if let Drive::Spec(DriveSpec { integrate: true, .. }) = mean {
            return Err("a time cannot be integrated".into());
        }
        if let Drive::Const(c) = mean
            && !(c.is_finite() && *c >= 0.0)
        {
            return Err("a time must be finite and not negative".into());
        }
        let first = Rng::new(seed, name);
        Ok(Self {
            mean: value(mean, parts, part, catalog)?,
            law,
            rng: first.clone(),
            first,
        })
    }

    pub(crate) fn signal(&self) -> Option<SignalId> {
        self.mean.signal()
    }

    /// Draws the same durations again from the first.
    pub(crate) fn restart(&mut self) {
        self.rng = self.first.clone();
    }

    /// The next duration in seconds, at least 0; none while its signal has no value.
    pub(crate) fn draw(&mut self, t: f64, store: &Store) -> Option<f64> {
        Some(self.mean(t, store)? * self.share())
    }

    /// Mean duration now in seconds, at least 0; none while its signal has no value.
    pub(crate) fn mean(&mut self, t: f64, store: &Store) -> Option<f64> {
        Some(self.mean.eval(t, 0.0, 0.0, store).filter(|m| m.is_finite())?.max(0.0))
    }

    /// Draws the next duration as a multiple of the mean.
    pub(crate) fn share(&mut self) -> f64 {
        match self.law {
            None => 1.0,
            Some((Law::Exponential, _)) => -self.rng.unit().ln(),
            Some((Law::Lognormal, cv)) => {
                let var = (1.0 + cv * cv).ln();
                (self.rng.normal() * var.sqrt() - 0.5 * var).exp()
            }
        }
    }
}

/// SplitMix64: its sequence is part of what a seed means, so it does not come from a crate that may
/// change it.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64, name: &str) -> Self {
        // FNV-1a over the name, from a state mixed with the seed.
        let mut h = Self(seed).next() ^ 0xcbf2_9ce4_8422_2325;
        for b in name.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self(h)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in (0, 1].
    fn unit(&mut self) -> f64 {
        ((self.next() >> 11) + 1) as f64 / (1u64 << 53) as f64
    }

    /// Standard normal (Box-Muller).
    fn normal(&mut self) -> f64 {
        (-2.0 * self.unit().ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(json: &str, seed: u64, name: &str) -> Result<Span, String> {
        let parts = [MotionPart {
            part_id: 1,
            family: "gate",
            mesh: "gate",
            n: 0,
            parent: None,
            groups: &[],
        }];
        let spec: TimeSpec = serde_json::from_str(json).unwrap();
        Span::resolve(&spec, &parts, 0, &mut Catalog::default(), seed, name)
    }

    fn draws(json: &str, seed: u64, name: &str, n: usize) -> Vec<f64> {
        let mut s = span(json, seed, name).unwrap();
        (0..n).map(|_| s.draw(0.0, &Store::default()).unwrap()).collect()
    }

    #[test]
    fn draws_have_the_mean_and_spread_of_their_law() {
        for (json, mean, cv) in [
            (r#"{"law": "exponential", "mean": 300}"#, 300.0, 1.0),
            (r#"{"law": "lognormal", "mean": 8, "cv": 0.3}"#, 8.0, 0.3),
        ] {
            let v = draws(json, 7, "a", 200_000);
            let m = v.iter().sum::<f64>() / v.len() as f64;
            let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
            assert!((m / mean - 1.0).abs() < 0.01, "{json}: mean {m}");
            assert!((sd / m / cv - 1.0).abs() < 0.02, "{json}: cv {}", sd / m);
            assert!(v.iter().all(|x| *x >= 0.0));
        }
        assert_eq!(draws("12.5", 7, "a", 2), [12.5, 12.5]);
    }

    #[test]
    fn a_stream_depends_on_the_seed_and_its_name_only() {
        let json = r#"{"law": "exponential", "mean": 1}"#;
        assert_eq!(draws(json, 7, "a", 9), draws(json, 7, "a", 9));
        assert_ne!(draws(json, 7, "a", 9), draws(json, 7, "b", 9));
        assert_ne!(draws(json, 7, "a", 9), draws(json, 8, "a", 9));
    }

    #[test]
    fn wrong_times_are_refused_and_a_silent_signal_gives_none() {
        for json in [
            "-1",
            r#"{"signal": "takt", "integrate": true}"#,
            r#"{"law": "lognormal", "mean": 8}"#,
            r#"{"law": "exponential", "mean": 8, "cv": 0.3}"#,
        ] {
            assert!(span(json, 0, "a").is_err(), "{json}");
        }
        let mut s = span(r#"{"signal": "takt"}"#, 0, "a").unwrap();
        assert_eq!(s.draw(0.0, &Store::default()), None);
    }
}
