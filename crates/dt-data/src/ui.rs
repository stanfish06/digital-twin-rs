//! The document a runtime sends viewers (bindings, panels, rules), and panel content resolved
//! from the signal store.
//!
//! Panels read signals the same way bindings do: external streams and values that components
//! write (a button's `set` or `toggle`) live in one `Store`, so a panel row, a count or a
//! binding can show either.

use crate::binding::{Binding, Bindings, ColorMap, Mapping, Selector};
use crate::event::Event;
use crate::signal::{Catalog, Quality, Sample, SignalId, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The control-plane document: what drives the scene, which panels exist and what events do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub panels: Vec<PanelSpec>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

/// A panel template. `title`, row labels, texts and signal paths are templates: `{part}` is the
/// subject's PartId, `{family}` its mesh family and `{n}` its position among its family's parts
/// (the same `{n}` a family binding uses).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelSpec {
    pub id: String,
    #[serde(default)]
    pub place: Place,
    #[serde(default)]
    pub title: String,
    /// Where the subject part comes from.
    #[serde(default)]
    pub subject: SubjectFrom,
    /// Open when the document loads. Defaults to true for HUD panels.
    #[serde(default)]
    pub open: Option<bool>,
    pub rows: Vec<RowSpec>,
}

impl PanelSpec {
    pub fn opens_at_load(&self) -> bool {
        self.open.unwrap_or(matches!(self.place, Place::Hud(_)))
    }
}

/// A world panel floats next to a point in the scene; a HUD panel is pinned to a screen corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    #[default]
    World,
    Hud(Corner),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectFrom {
    /// The part of the event that opened the panel.
    #[default]
    Event,
    /// The selected part, following the selection.
    Selection,
}

/// One row of a panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RowSpec {
    /// The latest value of a signal. `states` names values (`[[0, "Closed"], [1, "Open"]]`);
    /// `colors` colors the value like a color binding.
    Signal {
        label: String,
        signal: String,
        #[serde(default)]
        unit: String,
        #[serde(default)]
        digits: Option<u8>,
        #[serde(default)]
        states: Vec<(f64, String)>,
        #[serde(default)]
        colors: Option<Mapping>,
    },
    /// How many signals matching `count` (`*` matches any text) are above `above`.
    Count {
        label: String,
        count: String,
        #[serde(default)]
        above: f64,
        #[serde(default)]
        colors: Option<Mapping>,
    },
    /// One row per binding that drives the subject part.
    Bound {
        bound: bool,
    },
    /// A button that runs `do` with this panel's subject.
    Button {
        button: String,
        #[serde(rename = "do")]
        actions: Vec<Action>,
    },
    Text {
        label: String,
        text: String,
    },
}

/// "When an event of type `on` about a part that `select` picks happens, run `do`."
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub on: String,
    /// Absent: any event of the type. `"none"`: events without a part.
    #[serde(default)]
    pub select: Option<Selector>,
    #[serde(rename = "do")]
    pub actions: Vec<Action>,
}

impl Rule {
    pub fn matches(&self, event: &Event, part: Option<(u64, &str)>) -> bool {
        event.matches(&self.on)
            && match (&self.select, part) {
                (None, _) => true,
                (Some(Selector::None), p) => p.is_none(),
                (Some(_), None) => false,
                (Some(Selector::All), Some(_)) => true,
                (Some(Selector::Family(f)), Some((_, family))) => f == family,
                (Some(Selector::Parts(ids)), Some((id, _))) => ids.contains(&id),
            }
    }
}

/// What a rule or a button does. Paths are templates over the subject part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Open panel `id` about the event's part, at the event's position for a world panel.
    Open(String),
    /// Close panel `id`, or every world panel with `"*"`.
    Close(String),
    /// Write `value` to a signal in the viewer's store.
    Set { signal: String, value: f64 },
    /// Write 1 if the signal is 0 or unset, else 0.
    Toggle(String),
}

/// The part a panel or an action is about.
#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub instance: usize,
    pub part_id: u64,
    pub family: &'a str,
    /// Position among the parts of the same family.
    pub n: usize,
}

/// Fills `{part}`, `{family}` and `{n}`; `None` when the template needs a subject and has none.
pub fn expand(template: &str, subject: Option<&Subject>) -> Option<String> {
    if !template.contains('{') {
        return Some(template.to_owned());
    }
    let s = subject?;
    Some(
        template
            .replace("{part}", &s.part_id.to_string())
            .replace("{family}", s.family)
            .replace("{n}", &s.n.to_string()),
    )
}

/// A resolved panel: what to draw.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PanelView {
    pub title: String,
    pub rows: Vec<RowView>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RowView {
    pub label: String,
    pub value: String,
    /// sRGB color of the value, from `colors`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 4]>,
    /// Index of the row in the spec when it is a button.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub button: Option<usize>,
}

/// Shown for a value that is missing: no subject, or no sample yet.
pub const MISSING: &str = "\u{2013}";

/// Whether `path` matches `pattern`, where `*` matches any text.
pub fn glob(pattern: &str, path: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = parts.collect();
    let Some((last, middle)) = pieces.split_last() else {
        return rest.is_empty();
    };
    for piece in middle {
        match rest.find(piece) {
            Some(i) => rest = &rest[i + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Resolves panel templates against the store. Keeps the signals each `count` pattern matched,
/// extended as the catalog grows.
#[derive(Default)]
pub struct Resolver {
    counts: HashMap<String, (usize, Vec<SignalId>)>,
}

impl Resolver {
    pub fn panel(
        &mut self,
        spec: &PanelSpec,
        subject: Option<&Subject>,
        catalog: &mut Catalog,
        store: &Store,
        bindings: Option<&Bindings>,
    ) -> PanelView {
        let text = |t: &str| expand(t, subject).unwrap_or_else(|| MISSING.to_owned());
        let mut rows = Vec::new();
        for (i, row) in spec.rows.iter().enumerate() {
            match row {
                RowSpec::Signal {
                    label,
                    signal,
                    unit,
                    digits,
                    states,
                    colors,
                } => {
                    let value = expand(signal, subject).and_then(|p| store.get(catalog.intern(&p)));
                    rows.push(RowView {
                        label: text(label),
                        value: format_value(value, unit, *digits, states),
                        color: value.and_then(|v| ColorMap::new(colors).ok()?.eval(v)),
                        button: None,
                    });
                }
                RowSpec::Count {
                    label,
                    count,
                    above,
                    colors,
                } => {
                    let (seen, ids) = self.counts.entry(count.clone()).or_default();
                    ids.extend(
                        catalog
                            .entries_from(*seen)
                            .filter(|(_, p)| glob(count, p))
                            .map(|(id, _)| id),
                    );
                    *seen = catalog.len();
                    let n = ids
                        .iter()
                        .filter(|&&id| store.get(id).is_some_and(|v| v > *above))
                        .count();
                    rows.push(RowView {
                        label: text(label),
                        value: n.to_string(),
                        color: ColorMap::new(colors).ok().and_then(|c| c.eval(n as f64)),
                        button: None,
                    });
                }
                RowSpec::Bound { bound: true } => {
                    if let (Some(s), Some(b)) = (subject, bindings) {
                        for (id, sid) in b.signals_for(s.instance) {
                            rows.push(RowView {
                                label: id.to_owned(),
                                value: format_value(store.get(sid), "", None, &[]),
                                color: None,
                                button: None,
                            });
                        }
                    }
                }
                RowSpec::Bound { bound: false } => {}
                RowSpec::Button { button, .. } => rows.push(RowView {
                    label: text(button),
                    value: String::new(),
                    color: None,
                    button: Some(i),
                }),
                RowSpec::Text { label, text: t } => rows.push(RowView {
                    label: text(label),
                    value: text(t),
                    color: None,
                    button: None,
                }),
            }
        }
        PanelView {
            title: text(&spec.title),
            rows,
        }
    }
}

/// A named state when one is within 0.5 of `v`, else the number with `digits` decimals (1 by
/// default, 0 for whole numbers) and the unit.
pub fn format_value(v: Option<f64>, unit: &str, digits: Option<u8>, states: &[(f64, String)]) -> String {
    let Some(v) = v.filter(|v| v.is_finite()) else {
        return MISSING.to_owned();
    };
    if let Some((_, name)) = states.iter().find(|(s, _)| (v - s).abs() < 0.5) {
        return name.clone();
    }
    let d = digits.unwrap_or(if v.fract() == 0.0 { 0 } else { 1 }) as usize;
    if unit.is_empty() {
        format!("{v:.d$}")
    } else {
        format!("{v:.d$} {unit}")
    }
}

/// The sample an action writes to the viewer's store; `None` when the path needs a subject.
pub fn action_sample(
    action: &Action,
    subject: Option<&Subject>,
    catalog: &mut Catalog,
    store: &Store,
    time_ns: i64,
) -> Option<Sample> {
    let (path, value) = match action {
        Action::Set { signal, value } => (expand(signal, subject)?, *value),
        Action::Toggle(signal) => {
            let path = expand(signal, subject)?;
            let on = store.get(catalog.intern(&path)).is_some_and(|v| v != 0.0);
            (path, if on { 0.0 } else { 1.0 })
        }
        Action::Open(_) | Action::Close(_) => return None,
    };
    Some(Sample {
        id: catalog.intern(&path),
        time_ns,
        quality: Quality::Good,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r##"{
      "panels": [
        {"id": "cabinet", "title": "Cabinet {n}", "rows": [
          {"label": "Door", "signal": "cab/{n}/door", "states": [[0, "Closed"], [1, "Open"]],
           "colors": {"thresholds": [[0.5, "#77AC30"]], "else": "#EDB120"}},
          {"label": "Temp", "signal": "cab/{n}/temp", "unit": "degC"},
          {"button": "Acknowledge", "do": [{"toggle": "local/cab/{n}/ack"}]},
          {"label": "Part", "text": "{part}"}
        ]},
        {"id": "hud", "place": {"hud": "top-right"}, "rows": [
          {"label": "Open doors", "count": "cab/*/door"},
          {"label": "Acknowledged", "count": "local/cab/*/ack"}
        ]}
      ],
      "rules": [
        {"on": "dt.part.click", "select": {"family": "cabinet"}, "do": [{"open": "cabinet"}]},
        {"on": "dt.part.click", "select": "none", "do": [{"close": "*"}]}
      ]
    }"##;

    fn write(cat: &mut Catalog, store: &mut Store, path: &str, value: f64, t: i64) {
        let id = cat.intern(path);
        store.write(&[Sample {
            id,
            time_ns: t,
            quality: Quality::Good,
            value,
        }]);
    }

    #[test]
    fn panels_show_named_states_counts_and_component_written_values() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        assert!(!doc.panels[0].opens_at_load() && doc.panels[1].opens_at_load());
        let (mut cat, mut store, mut r) = (Catalog::default(), Store::default(), Resolver::default());
        write(&mut cat, &mut store, "cab/2/door", 1.0, 1);
        write(&mut cat, &mut store, "cab/3/door", 0.0, 1);
        write(&mut cat, &mut store, "cab/2/temp", 41.25, 1);
        let s = Subject {
            instance: 9,
            part_id: 77,
            family: "cabinet",
            n: 2,
        };
        let v = r.panel(&doc.panels[0], Some(&s), &mut cat, &store, None);
        assert_eq!(v.title, "Cabinet 2");
        let cells: Vec<(&str, &str)> = v.rows.iter().map(|r| (r.label.as_str(), r.value.as_str())).collect();
        assert_eq!(
            cells,
            [
                ("Door", "Open"),
                ("Temp", "41.2 degC"),
                ("Acknowledge", ""),
                ("Part", "77")
            ]
        );
        assert_eq!(v.rows[0].color, Some([0xED, 0xB1, 0x20, 255]));
        assert_eq!(v.rows[2].button, Some(2));

        // The button writes a local signal; the HUD count reads it like any other signal.
        let RowSpec::Button { actions, .. } = &doc.panels[0].rows[2] else {
            panic!()
        };
        let sample = action_sample(&actions[0], Some(&s), &mut cat, &store, 2).unwrap();
        store.write(&[sample]);
        let hud = r.panel(&doc.panels[1], None, &mut cat, &store, None);
        let counts: Vec<&str> = hud.rows.iter().map(|r| r.value.as_str()).collect();
        assert_eq!(counts, ["1", "1"]);
        // Toggling again clears it.
        let sample = action_sample(&actions[0], Some(&s), &mut cat, &store, 3).unwrap();
        assert_eq!(sample.value, 0.0);
    }

    #[test]
    fn missing_subjects_and_values_show_a_dash() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        let (mut cat, store, mut r) = (Catalog::default(), Store::default(), Resolver::default());
        let v = r.panel(&doc.panels[0], None, &mut cat, &store, None);
        assert_eq!(v.title, MISSING);
        assert!(v.rows.iter().filter(|r| r.button.is_none()).all(|r| r.value == MISSING));
    }

    #[test]
    fn rules_match_by_type_family_and_empty_space() {
        let doc: Document = serde_json::from_str(DOC).unwrap();
        let click = Event::now("t", 1, "dt.part.click", serde_json::Value::Null);
        assert!(doc.rules[0].matches(&click, Some((5, "cabinet"))));
        assert!(!doc.rules[0].matches(&click, Some((5, "motor"))));
        assert!(!doc.rules[0].matches(&click, None));
        assert!(doc.rules[1].matches(&click, None));
        assert!(!doc.rules[1].matches(&click, Some((5, "motor"))));
    }

    #[test]
    fn glob_matches_wildcards() {
        assert!(glob("a/*/b", "a/12/b") && glob("*", "x") && glob("a/*", "a/") && glob("a/b", "a/b"));
        assert!(!glob("a/*/b", "a/12/c") && !glob("a/b", "a/bc") && !glob("x*y*z", "xzy"));
    }
}
