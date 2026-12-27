import { Schema } from "effect";

/** An event the twin dispatched, with CloudEvents 1.0 attribute names. */
export const TwinEvent = Schema.Struct({
  id: Schema.String,
  source: Schema.String,
  type: Schema.String,
  /** RFC 3339 UTC time. */
  time: Schema.String,
  data: Schema.Unknown,
});
export type TwinEvent = typeof TwinEvent.Type;

export const decodeEvents = Schema.decodeUnknownSync(Schema.Array(TwinEvent));

/** Graphics API a viewer draws with. */
export const Backend = Schema.Literals(["webgpu", "webgl"]);
export type Backend = typeof Backend.Type;
export const decodeBackend = Schema.decodeUnknownSync(Backend);

const Vec3 = Schema.Tuple([Schema.Number, Schema.Number, Schema.Number]);

export const Camera = Schema.Struct({ eye: Vec3, target: Vec3, fov_y_deg: Schema.Number });
export type Camera = typeof Camera.Type;
export const decodeCamera = Schema.decodeUnknownSync(Schema.fromJsonString(Camera));

/** Bounding sphere of a part where it is now: center x, y, z and radius. */
export const Sphere = Schema.Tuple([Schema.Number, Schema.Number, Schema.Number, Schema.Number]);
export type Sphere = typeof Sphere.Type;
export const decodeSphere = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.NullOr(Sphere)));

export const decodeParts = Schema.decodeUnknownSync(
  Schema.fromJsonString(Schema.Record(Schema.String, Schema.Number)),
);

/** A place that `back` returns to. */
export const Stop = Schema.Struct({ scene: Schema.String, camera: Camera });
export type Stop = typeof Stop.Type;
export const decodeStops = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Array(Stop)));

/** The scene that a viewer waits for. */
const SceneRequest = Schema.Struct({
  id: Schema.Number,
  scene: Schema.String,
  back: Schema.Boolean,
});
export type SceneRequest = typeof SceneRequest.Type;
export const decodeRequest = Schema.decodeUnknownSync(Schema.fromJsonString(SceneRequest));

export const decodeTrail = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Unknown));

export const decodeViews = Schema.decodeUnknownSync(
  Schema.fromJsonString(Schema.Array(Schema.String)),
);

type Point = readonly [number, number, number];

/** A part by its id, or the `n`th part of a family. */
export type PartRef = number | { family: string; n: number };

/**
 * A place for the camera: the name of a view, an eye and a target, angles around a target, or a
 * part. Angles are in degrees (`yaw` from +X towards +Y, the side the camera stands on; `pitch` above
 * the horizon), lengths in meters. What angles and parts leave out stays as it is.
 */
export type CameraSpec =
  | string
  | { eye: Point; target: Point; fov?: number }
  | { target: Point; yaw?: number; pitch?: number; distance?: number; fov?: number }
  | { part: PartRef; yaw?: number; pitch?: number; distance?: number; fov?: number };

export type TransitionStyle = "cut" | "fade" | "dip" | "fly" | "dither" | "wipe";

/** How one picture becomes the next: a style, or a style with its settings. */
export type Transition =
  | TransitionStyle
  | {
      style: TransitionStyle;
      seconds?: number;
      /** `dip`: the color between the pictures, "#RRGGBB". */
      color?: string;
      /** `dither`: side of a cell in CSS pixels. */
      cell?: number;
      /** `wipe`: where the edge moves, in degrees from right towards up. */
      angle?: number;
    };

/** Parts to draw see-through, such as walls. Clicks and hovers pass through them. */
export interface SeeThrough {
  /** Name of the parts' material in the scene file; `*` matches any text. */
  material?: string;
  /** Which parts; with `material`, both have to match. */
  select?: { family?: string; mesh?: string; group?: string; parts?: readonly number[] };
  /** 0 is solid, 1 invisible: a number, or a signal to change it with `write`. */
  amount: number | { signal: string; default?: number; scale?: number; offset?: number };
}

/** A scene that the twin can open: the URL of its file, and its document. */
export interface SceneSource {
  scene: string;
  /** Without one the document that is loaded stays. A runtime's document takes its place. */
  document?: TwinDocument;
}

export interface OpenOptions {
  /** Where the camera arrives; by default the document's `camera`, else the scene's first view. */
  view?: CameraSpec;
  /** By default the `transition` of the document that is left, else `fly`. */
  transition?: Transition;
  /** The part that leads to the scene: `fly` moves towards it. */
  part?: PartRef;
}

/**
 * The document: bindings, panels, rules, scene overlays and theme. The viewer checks the full
 * schema (docs/architecture.md, Document) and `load` throws its message on a mismatch.
 */
export interface TwinDocument {
  bindings?: readonly unknown[];
  panels?: readonly unknown[];
  rules?: readonly unknown[];
  scene?: readonly unknown[];
  motions?: readonly unknown[];
  /** Where entries overlap, the last one counts. */
  see_through?: readonly SeeThrough[];
  /** Where the camera starts. */
  camera?: CameraSpec | object;
  views?: readonly unknown[];
  /** How scenes that the document opens come in: a `Transition` (a string in imported JSON). */
  transition?: string | object;
  theme?: Readonly<Record<string, unknown>>;
}

/** Signal values by path. Booleans are written as 1 and 0. */
export type Signals = Readonly<Record<string, number | boolean>>;
