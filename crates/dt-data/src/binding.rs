use crate::signal::{Catalog, SignalId, Store};
use crate::state::{InstanceState, InstanceStates};
use serde::{Deserialize, Serialize};

/// Which parts a binding applies to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selector {
    All,
    /// No part: in a rule, an event without a part (a click on empty space); selects nothing
    /// in a binding.
    None,
    /// Parts whose mesh family (the mesh name up to the first `_`) matches, e.g. "motor".
    Family(String),
    Parts(Vec<u64>),
}

/// How a signal value becomes a color.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Mapping {
    /// `[[limit, color], ...]` in rising order: the first limit above the value picks its color,
    /// otherwise `else`.
    Thresholds {
        thresholds: Vec<(f64, String)>,
        #[serde(rename = "else")]
        otherwise: String,
    },
    /// Linear ramp through `colors` from `min` to `max`, clamped.
    Scale { scale: Scale },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub min: f64,
    pub max: f64,
    pub colors: Vec<String>,
}

/// The property a binding writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// Color override from `map`.
    Color,
    /// Highlighted while the value is non-zero.
    Highlight,
    /// Visible while the value is non-zero.
    Visible,
    /// Outline color from `map`; no outline where the map gives none.
    Outline,
}

/// "Signal `source` drives `target` of the parts `select` picks."
///
/// `source` is a signal path or a template: `{n}` is the part's position among the selected
/// parts (0, 1, ...) and `{part}` its PartId, so `motors/{n}/temp` gives each motor its own signal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    #[serde(default)]
    pub id: String,
    pub select: Selector,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<Mapping>,
    pub target: Target,
    /// Blend of the color override over the material color, 0 to 1.
    #[serde(default = "one")]
    pub opacity: f32,
}

fn one() -> f32 {
    1.0
}

/// What a binding needs to know about each instance, indexed by instance.
#[derive(Clone, Copy, Debug)]
pub struct PartInfo<'a> {
    pub part_id: u64,
    pub family: &'a str,
}

/// Parses "#RRGGBB" or "#RRGGBBAA" into sRGB bytes.
pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let h = s.strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

pub(crate) enum ColorMap {
    None,
    Thresholds(Vec<(f64, [u8; 4])>, [u8; 4]),
    Scale(f64, f64, Vec<[u8; 4]>),
}

impl ColorMap {
    pub(crate) fn new(m: &Option<Mapping>) -> Result<Self, String> {
        let c = |s: &String| parse_color(s).ok_or_else(|| format!("bad color {s:?}"));
        Ok(match m {
            None => ColorMap::None,
            Some(Mapping::Thresholds { thresholds, otherwise }) => ColorMap::Thresholds(
                thresholds
                    .iter()
                    .map(|(v, s)| Ok((*v, c(s)?)))
                    .collect::<Result<_, String>>()?,
                c(otherwise)?,
            ),
            Some(Mapping::Scale { scale }) => {
                if scale.colors.is_empty() {
                    return Err("scale needs at least one color".into());
                }
                ColorMap::Scale(
                    scale.min,
                    scale.max,
                    scale.colors.iter().map(c).collect::<Result<_, String>>()?,
                )
            }
        })
    }

    pub(crate) fn eval(&self, v: f64) -> Option<[u8; 4]> {
        if v.is_nan() {
            return None;
        }
        match self {
            ColorMap::None => None,
            ColorMap::Thresholds(t, otherwise) => {
                Some(t.iter().find(|(limit, _)| v < *limit).map_or(*otherwise, |(_, c)| *c))
            }
            ColorMap::Scale(min, max, colors) => {
                let t = ((v - min) / (max - min)).clamp(0.0, 1.0) * (colors.len() - 1) as f64;
                let i = (t.floor() as usize).min(colors.len() - 1);
                let j = (i + 1).min(colors.len() - 1);
                let f = t - i as f64;
                Some(std::array::from_fn(|k| {
                    (colors[i][k] as f64 * (1.0 - f) + colors[j][k] as f64 * f).round() as u8
                }))
            }
        }
    }
}

struct Resolved {
    id: String,
    target: Target,
    colors: ColorMap,
    opacity: u8,
}

impl Resolved {
    /// The mapped color of `v` as packed RGBA8 with `opacity` applied, 0 for none.
    fn packed(&self, v: f64) -> u32 {
        self.colors.eval(v).map_or(0, |c| {
            u32::from_le_bytes([c[0], c[1], c[2], ((c[3] as u32 * self.opacity as u32) / 255) as u8])
        })
    }
}

/// The color `map` gives value `v`; `None` without a map, for NaN, or for a bad map.
pub fn map_color(map: &Option<Mapping>, v: f64) -> Option<[u8; 4]> {
    ColorMap::new(map).ok()?.eval(v)
}

/// A binding document resolved against one scene: for each signal, the (binding, instance)
/// pairs it drives.
pub struct Bindings {
    resolved: Vec<Resolved>,
    by_signal: Vec<Vec<(u16, u32)>>,
    /// (binding, signal) pairs of each bound instance, for panels that list them.
    by_instance: std::collections::HashMap<u32, Vec<(u16, SignalId)>>,
    bound: usize,
}

impl Bindings {
    /// Resolves `doc` against the scene's parts, interning every source path in `catalog`.
    pub fn resolve(doc: &[Binding], parts: &[PartInfo], catalog: &mut Catalog) -> Result<Self, String> {
        let mut resolved = Vec::new();
        let mut by_signal: Vec<Vec<(u16, u32)>> = Vec::new();
        let mut by_instance: std::collections::HashMap<u32, Vec<(u16, SignalId)>> = Default::default();
        let mut bound = 0;
        for (bi, b) in doc.iter().enumerate() {
            let colors = ColorMap::new(&b.map).map_err(|e| format!("binding {:?}: {e}", b.id))?;
            if matches!(b.target, Target::Color | Target::Outline) && matches!(colors, ColorMap::None) {
                return Err(format!("binding {:?}: target {:?} needs a map", b.id, b.target));
            }
            resolved.push(Resolved {
                id: b.id.clone(),
                target: b.target,
                colors,
                opacity: (b.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            });
            let mut n = 0usize;
            for (i, p) in parts.iter().enumerate() {
                let hit = match &b.select {
                    Selector::All => true,
                    Selector::None => false,
                    Selector::Family(f) => p.family == f,
                    Selector::Parts(ids) => ids.contains(&p.part_id),
                };
                if !hit {
                    continue;
                }
                let path = b
                    .source
                    .replace("{n}", &n.to_string())
                    .replace("{part}", &p.part_id.to_string());
                n += 1;
                let id = catalog.intern(&path) as usize;
                if by_signal.len() <= id {
                    by_signal.resize_with(id + 1, Vec::new);
                }
                by_signal[id].push((bi as u16, i as u32));
                by_instance
                    .entry(i as u32)
                    .or_default()
                    .push((bi as u16, id as SignalId));
                bound += 1;
            }
        }
        Ok(Self {
            resolved,
            by_signal,
            by_instance,
            bound,
        })
    }

    /// The (binding id, signal) pairs that drive `instance`.
    pub fn signals_for(&self, instance: usize) -> impl Iterator<Item = (&str, SignalId)> {
        self.by_instance
            .get(&(instance as u32))
            .into_iter()
            .flatten()
            .map(|&(bi, sid)| (self.resolved[bi as usize].id.as_str(), sid))
    }

    /// For each of the document's `count` bindings, the signals that it reads, once per part that it
    /// drives and `holds` accepts. Ids need not be unique, so only the position tells bindings apart.
    pub(crate) fn signals_by_binding(&self, count: usize, holds: impl Fn(u32) -> bool) -> Vec<Vec<SignalId>> {
        let mut lists = vec![Vec::new(); count];
        for (signal, pairs) in self.by_signal.iter().enumerate() {
            for (binding, part) in pairs {
                if let Some(list) = lists.get_mut(*binding as usize).filter(|_| holds(*part)) {
                    list.push(signal as SignalId);
                }
            }
        }
        lists
    }

    /// Number of (binding, instance) pairs.
    pub fn len(&self) -> usize {
        self.bound
    }

    pub fn is_empty(&self) -> bool {
        self.bound == 0
    }

    /// Writes the state of every instance driven by the `dirty` signals.
    pub fn apply(&self, store: &Store, dirty: &[SignalId], states: &mut InstanceStates) {
        for &id in dirty {
            let Some(pairs) = self.by_signal.get(id as usize) else {
                continue;
            };
            let Some(v) = store.get(id) else { continue };
            for &(bi, inst) in pairs {
                let r = &self.resolved[bi as usize];
                let i = inst as usize;
                let mut s = states.get(i);
                match r.target {
                    Target::Color => s.color = r.packed(v),
                    Target::Outline => s.outline = r.packed(v),
                    Target::Highlight => {
                        s.flags = if v != 0.0 {
                            s.flags | InstanceState::HIGHLIGHT
                        } else {
                            s.flags & !InstanceState::HIGHLIGHT
                        };
                    }
                    Target::Visible => {
                        s.flags = if v != 0.0 {
                            s.flags & !InstanceState::HIDDEN
                        } else {
                            s.flags | InstanceState::HIDDEN
                        };
                    }
                }
                states.set(i, s);
            }
        }
    }

    /// Applies every signal that has a value, after a resolve.
    pub fn apply_all(&self, store: &Store, states: &mut InstanceStates) {
        let ids: Vec<SignalId> = (0..self.by_signal.len() as SignalId).collect();
        self.apply(store, &ids, states);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::{Quality, Sample};

    fn doc() -> Vec<Binding> {
        serde_json::from_str(
            r##"[
              {"id": "temp", "select": {"family": "motor"}, "source": "motors/{n}/temp",
               "map": {"thresholds": [[60, "#77AC30"], [80, "#EDB120"]], "else": "#A2142F"}, "target": "color"},
              {"id": "alarm", "select": {"parts": [7]}, "source": "cab/{part}/alarm", "target": "highlight"},
              {"id": "load", "select": "all", "source": "hall/load",
               "map": {"scale": {"min": 0, "max": 1, "colors": ["#000000", "#FF0000"]}}, "target": "color", "opacity": 0.5}
            ]"##,
        )
        .unwrap()
    }

    fn parts() -> Vec<PartInfo<'static>> {
        vec![
            PartInfo {
                part_id: 5,
                family: "motor",
            },
            PartInfo {
                part_id: 7,
                family: "cabinet",
            },
            PartInfo {
                part_id: 9,
                family: "motor",
            },
        ]
    }

    fn write(store: &mut Store, cat: &Catalog, path: &str, v: f64) -> SignalId {
        let id = cat.get(path).expect("path was resolved");
        store.write(&[Sample {
            id,
            time_ns: 1,
            quality: Quality::Good,
            value: v,
        }]);
        id
    }

    #[test]
    fn templates_give_each_selected_part_its_own_signal() {
        let mut cat = Catalog::default();
        let b = Bindings::resolve(&doc()[..2], &parts(), &mut cat).unwrap();
        assert_eq!(b.len(), 3);
        assert!(cat.get("motors/0/temp").is_some() && cat.get("motors/1/temp").is_some());
        assert!(cat.get("motors/2/temp").is_none(), "only two motors");
        assert!(cat.get("cab/7/alarm").is_some());
    }

    #[test]
    fn thresholds_pick_the_first_limit_above_the_value() {
        let mut cat = Catalog::default();
        let b = Bindings::resolve(&doc()[..2], &parts(), &mut cat).unwrap();
        let mut store = Store::default();
        let mut st = InstanceStates::new(3);
        let a = write(&mut store, &cat, "motors/0/temp", 65.0);
        let c = write(&mut store, &cat, "motors/1/temp", 95.0);
        b.apply(&store, &[a, c], &mut st);
        assert_eq!(
            st.get(0).color.to_le_bytes(),
            [0xED, 0xB1, 0x20, 255],
            "65 is under 80: amber"
        );
        assert_eq!(
            st.get(2).color.to_le_bytes(),
            [0xA2, 0x14, 0x2F, 255],
            "95 is above all limits: else"
        );
        assert_eq!(st.get(1), InstanceState::default(), "cabinet untouched");
        assert_eq!(st.take_dirty(), Some((0, 3)));
    }

    #[test]
    fn highlight_follows_the_value_and_scale_blends_with_opacity() {
        let mut cat = Catalog::default();
        let b = Bindings::resolve(&doc(), &parts(), &mut cat).unwrap();
        let mut store = Store::default();
        let mut st = InstanceStates::new(3);
        let al = write(&mut store, &cat, "cab/7/alarm", 1.0);
        b.apply(&store, &[al], &mut st);
        assert_eq!(st.get(1).flags, InstanceState::HIGHLIGHT);
        write(&mut store, &cat, "cab/7/alarm", 0.0);
        b.apply(&store, &[al], &mut st);
        assert_eq!(st.get(1).flags, 0);
        let load = write(&mut store, &cat, "hall/load", 0.5);
        b.apply(&store, &[load], &mut st);
        // Half way between black and red, at half opacity.
        assert_eq!(st.get(1).color.to_le_bytes(), [128, 0, 0, 128]);
    }

    #[test]
    fn a_color_target_without_a_map_is_rejected() {
        let bad: Vec<Binding> =
            serde_json::from_str(r#"[{"select": "all", "source": "x", "target": "color"}]"#).unwrap();
        assert!(Bindings::resolve(&bad, &parts(), &mut Catalog::default()).is_err());
        assert_eq!(parse_color("#77AC30"), Some([0x77, 0xAC, 0x30, 255]));
        assert_eq!(parse_color("77AC30"), None);
    }
}
