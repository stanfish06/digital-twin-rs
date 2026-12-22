/** x, y, z in meters, z up. */
export type Vec3 = readonly [number, number, number];

/** What a shape looks like. The runtime checks shapes; `GET /v1/layers:schema` has every limit. */
export type Form =
  | { readonly sphere: { readonly radius: number } }
  | { readonly box: { readonly size: Vec3 } }
  | {
      readonly cylinder: {
        readonly radius: number;
        readonly height: number;
        readonly top_radius?: number;
      };
    }
  | {
      readonly tube: {
        readonly points: readonly Vec3[];
        readonly radius: number;
        readonly smooth?: boolean;
        readonly arrow?: boolean;
      };
    }
  | {
      readonly sheet: {
        readonly size: readonly [number, number];
        readonly heights: readonly (readonly number[])[];
      };
    }
  | {
      readonly mesh: {
        readonly vertices: readonly Vec3[];
        readonly triangles: readonly (readonly [number, number, number])[];
      };
    }
  | { readonly cloud: { readonly size: Vec3 } }
  | { readonly points: { readonly points: readonly Vec3[]; readonly size: number } };

export type Live = number | { readonly signal: string; readonly default?: number };

/** One thing to draw. A shape under an id that the layer already has replaces that shape. */
export interface Shape {
  readonly id: string;
  readonly form: Form;
  readonly at?: Vec3;
  /** Degrees about X, then Y, then Z. */
  readonly turn?: Vec3;
  readonly color?: string;
  readonly values?: {
    readonly of: readonly Live[];
    readonly range: readonly [number, number];
    readonly ramp?: readonly string[];
  };
  readonly opacity?: number;
  readonly shade?: number;
  readonly visible?: Live;
}
