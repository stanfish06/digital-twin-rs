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

export const decodeViews = Schema.decodeUnknownSync(
  Schema.fromJsonString(Schema.Array(Schema.String)),
);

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
  theme?: Readonly<Record<string, unknown>>;
}

/** Signal values by path. Booleans are written as 1 and 0. */
export type Signals = Readonly<Record<string, number | boolean>>;
