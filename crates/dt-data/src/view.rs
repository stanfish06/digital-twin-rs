//! Where the camera stands (`camera`, `views`) and how one picture becomes the next (`transition`),
//! for the start of a document and for its `view`, `scene` and `back` actions (record D55).

use crate::binding::parse_color;
use crate::ui::{Subject, expand};
use serde::{Deserialize, Serialize};

/// A place for the camera. Angles are in degrees and lengths in meters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CameraSpec {
    /// A view of the document, or else of the scene file.
    Named(String),
    Eye(EyeSpec),
    Part(PartViewSpec),
    Orbit(OrbitSpec),
}

/// The camera at `eye`, looking at `target`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EyeSpec {
    pub eye: [f32; 3],
    pub target: [f32; 3],
    /// Vertical field of view; as it is now without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f32>,
}

/// The camera around `target`. What is left out stays as it is now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrbitSpec {
    pub target: [f32; 3],
    /// Side that the camera stands on, from +X towards +Y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yaw: Option<f32>,
    /// Height of the camera above the horizon of the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f32>,
}

/// The camera around a part, where the part is now. Without a `distance` the part fits the picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartViewSpec {
    pub part: PartRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yaw: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PartRef {
    Id(u64),
    /// The `n`th part of a family.
    Nth {
        family: String,
        n: usize,
    },
    /// `"{part}"` in an action: the part it is about.
    Template(String),
}

impl CameraSpec {
    /// The place with `"{part}"` filled in; None when it needs a part and `subject` is none.
    pub fn about(&self, subject: Option<&Subject>) -> Option<Self> {
        let Self::Part(p) = self else {
            return Some(self.clone());
        };
        let PartRef::Template(t) = &p.part else {
            return Some(self.clone());
        };
        let id = expand(t, subject)?.parse().ok()?;
        Some(Self::Part(PartViewSpec {
            part: PartRef::Id(id),
            ..p.clone()
        }))
    }
}

/// A view with a name, for `camera`, actions and the app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSpec {
    pub name: String,
    pub camera: CameraSpec,
}

/// How one picture becomes the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionStyle {
    /// At once.
    Cut,
    Fade,
    /// Through a plain color.
    Dip,
    /// The camera moves. Into another scene it moves towards what was clicked while the scenes fade,
    /// and on the way back it moves out.
    #[default]
    Fly,
    /// Cell by cell in the order of an 8x8 Bayer matrix.
    Dither,
    /// A soft edge that crosses the picture.
    Wipe,
}

/// `"fade"`, or an object with a `style` and its settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "TransitionForm")]
pub struct TransitionSpec {
    pub style: TransitionStyle,
    /// Without a time, a flight takes longer the farther it goes, and the other styles have their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f32>,
    /// `dip`: the color between the pictures.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// `dither`: side of a cell in logical pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<f32>,
    /// `wipe`: where the edge moves, in degrees from right towards up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle: Option<f32>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TransitionForm {
    Style(TransitionStyle),
    Full(FullTransition),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FullTransition {
    style: TransitionStyle,
    seconds: Option<f32>,
    color: Option<String>,
    cell: Option<f32>,
    angle: Option<f32>,
}

impl From<TransitionForm> for TransitionSpec {
    fn from(f: TransitionForm) -> Self {
        match f {
            TransitionForm::Style(style) => style.into(),
            TransitionForm::Full(f) => Self {
                style: f.style,
                seconds: f.seconds,
                color: f.color,
                cell: f.cell,
                angle: f.angle,
            },
        }
    }
}

impl From<TransitionStyle> for TransitionSpec {
    fn from(style: TransitionStyle) -> Self {
        Self {
            style,
            ..Default::default()
        }
    }
}

impl TransitionSpec {
    /// The longest a transition may take.
    const MAX_SECONDS: f32 = 10.0;

    /// Seconds between two scenes.
    pub fn duration(&self) -> f32 {
        self.given_seconds().unwrap_or(match self.style {
            TransitionStyle::Cut => 0.0,
            TransitionStyle::Fade => 0.5,
            TransitionStyle::Dip => 0.8,
            TransitionStyle::Fly => 1.2,
            TransitionStyle::Dither | TransitionStyle::Wipe => 0.7,
        })
    }

    /// The time that the document sets, within limits.
    pub fn given_seconds(&self) -> Option<f32> {
        self.seconds
            .filter(|s| s.is_finite())
            .map(|s| s.clamp(0.0, Self::MAX_SECONDS))
    }

    pub fn cell(&self) -> f32 {
        self.cell.filter(|c| c.is_finite()).map_or(6.0, |c| c.clamp(1.0, 128.0))
    }

    pub fn angle(&self) -> f32 {
        self.angle.filter(|a| a.is_finite()).unwrap_or(0.0)
    }

    /// The color of `dip` in sRGB bytes; near black without a valid one.
    pub fn color(&self) -> [u8; 4] {
        self.color
            .as_deref()
            .and_then(parse_color)
            .unwrap_or([0x0B, 0x0D, 0x10, 255])
    }
}

/// Target of a `view` action: a camera, or `{"to": camera, "transition": ...}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "ViewForm")]
pub struct ViewLink {
    pub to: CameraSpec,
    /// `fly` without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionSpec>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ViewForm {
    Full {
        to: CameraSpec,
        transition: Option<TransitionSpec>,
    },
    Camera(CameraSpec),
}

impl From<ViewForm> for ViewLink {
    fn from(f: ViewForm) -> Self {
        match f {
            ViewForm::Full { to, transition } => Self { to, transition },
            ViewForm::Camera(to) => Self { to, transition: None },
        }
    }
}

/// Target of a `scene` action: a scene's name, or `{"to": name, "view": camera, "transition": ...}`.
/// The app that shows the twin says which scenes there are; a document cannot name a file or URL.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SceneForm")]
pub struct SceneLink {
    pub to: String,
    /// Where the camera arrives; the start of the scene without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<CameraSpec>,
    /// The document's `transition` without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionSpec>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SceneForm {
    Name(String),
    Full(FullSceneLink),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FullSceneLink {
    to: String,
    view: Option<CameraSpec>,
    transition: Option<TransitionSpec>,
}

impl From<SceneForm> for SceneLink {
    fn from(f: SceneForm) -> Self {
        match f {
            SceneForm::Name(to) => Self {
                to,
                view: None,
                transition: None,
            },
            SceneForm::Full(f) => Self {
                to: f.to,
                view: f.view,
                transition: f.transition,
            },
        }
    }
}

/// How far `back` goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackTo {
    /// The last place the camera left, in this scene or the one before.
    #[default]
    Stop,
    /// The place where the last scene was left.
    Scene,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Document};

    fn parse<T: serde::de::DeserializeOwned>(s: &str) -> T {
        serde_json::from_str(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn a_camera_is_a_name_a_pose_angles_or_a_part() {
        assert_eq!(parse::<CameraSpec>(r#""aisle""#), CameraSpec::Named("aisle".into()));
        let eye = parse::<CameraSpec>(r#"{"eye": [1, 2, 3], "target": [0, 0, 0], "fov": 40}"#);
        assert!(matches!(eye, CameraSpec::Eye(EyeSpec { fov: Some(40.0), .. })));
        let orbit = parse::<CameraSpec>(r#"{"target": [0, 0, 1], "yaw": -90, "pitch": 30, "distance": 12}"#);
        assert!(matches!(
            orbit,
            CameraSpec::Orbit(OrbitSpec {
                yaw: Some(-90.0),
                distance: Some(12.0),
                fov: None,
                ..
            })
        ));
        let part = parse::<CameraSpec>(r#"{"part": {"family": "motor", "n": 3}, "pitch": 20}"#);
        assert!(matches!(
            part,
            CameraSpec::Part(PartViewSpec {
                part: PartRef::Nth { n: 3, .. },
                ..
            })
        ));
        // A misspelled field is an error and not a camera somewhere else.
        assert!(serde_json::from_str::<CameraSpec>(r#"{"target": [0, 0, 1], "yow": 3}"#).is_err());
        assert!(serde_json::from_str::<CameraSpec>(r#"{"eye": [1, 2, 3]}"#).is_err());
    }

    #[test]
    fn a_part_template_takes_the_part_of_the_event() {
        let c = parse::<CameraSpec>(r#"{"part": "{part}", "distance": 4}"#);
        let s = Subject {
            instance: 0,
            part_id: 77,
            family: "motor",
            n: 2,
        };
        let CameraSpec::Part(p) = c.about(Some(&s)).unwrap() else {
            panic!("not a part")
        };
        assert_eq!((p.part, p.distance), (PartRef::Id(77), Some(4.0)));
        assert_eq!(c.about(None), None);
        let named = CameraSpec::Named("aisle".into());
        assert_eq!(named.about(None), Some(named));
    }

    #[test]
    fn actions_have_short_and_full_forms_that_survive_a_round_trip() {
        for s in [
            r#"{"view": "aisle"}"#,
            r#"{"view": {"part": "{part}"}}"#,
            r#"{"view": {"to": {"target": [1, 2, 3]}, "transition": "dither"}}"#,
            r#"{"scene": "cell"}"#,
            r#"{"scene": {"to": "cell", "view": "front", "transition": {"style": "wipe", "angle": 90}}}"#,
            r#"{"back": "stop"}"#,
            r#"{"back": "scene"}"#,
        ] {
            let a: Action = parse(s);
            assert_eq!(parse::<Action>(&serde_json::to_string(&a).unwrap()), a, "{s}");
        }
        let Action::View(v) = parse(r#"{"view": {"to": "aisle", "transition": "fade"}}"#) else {
            panic!("not a view")
        };
        assert_eq!(v.to, CameraSpec::Named("aisle".into()));
        assert_eq!(v.transition.unwrap().style, TransitionStyle::Fade);
        assert!(serde_json::from_str::<Action>(r#"{"scene": {"to": "cell", "url": "https://x"}}"#).is_err());
    }

    #[test]
    fn a_document_sets_its_start_and_its_own_views() {
        let d: Document = parse(
            r##"{"camera": "pumps", "transition": {"style": "dip", "color": "#FFFFFF", "seconds": 99},
                "views": [{"name": "pumps", "camera": {"target": [4, 5, 1], "yaw": 200}}]}"##,
        );
        assert_eq!(d.camera, Some(CameraSpec::Named("pumps".into())));
        assert_eq!(d.views[0].name, "pumps");
        let t = d.transition.unwrap();
        assert_eq!((t.duration(), t.color()), (10.0, [255; 4]));
        // A document without them stays as short as before.
        assert!(!serde_json::to_string(&Document::default()).unwrap().contains("camera"));
    }

    #[test]
    fn settings_that_are_not_numbers_fall_back() {
        let t = TransitionSpec {
            style: TransitionStyle::Dither,
            seconds: Some(f32::NAN),
            cell: Some(0.0),
            ..Default::default()
        };
        assert_eq!((t.duration(), t.cell()), (0.7, 1.0));
    }
}
