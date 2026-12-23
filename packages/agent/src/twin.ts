import { Schema } from "effect";
import type { Shape } from "./shapes.ts";

const Vec3 = Schema.Tuple([Schema.Number, Schema.Number, Schema.Number]);

/** An event of the twin, with CloudEvents 1.0 attribute names. */
export const TwinEvent = Schema.Struct({
  id: Schema.String,
  source: Schema.String,
  type: Schema.String,
  time: Schema.String,
  data: Schema.Unknown,
});
export type TwinEvent = typeof TwinEvent.Type;

const found = {
  key: Schema.String,
  kind: Schema.Literals(["part", "group"]),
  name: Schema.String,
  family: Schema.optional(Schema.String),
  /** The part's number in its family, as signal paths use it. */
  n: Schema.optional(Schema.Number),
  /** Keys of what contains the node. */
  in: Schema.Array(Schema.String),
  center: Schema.optional(Vec3),
  distance_m: Schema.optional(Schema.Number),
  /** The twin highlights or outlines the part now. */
  marked: Schema.Boolean,
  /** Path and value of the signal that the search tested. */
  signal: Schema.optional(Schema.Tuple([Schema.String, Schema.Number])),
};
export const FoundNode = Schema.Struct(found);
export type FoundNode = typeof FoundNode.Type;

const FindAnswer = Schema.Struct({
  total: Schema.Number,
  nodes: Schema.Array(FoundNode),
  note: Schema.optional(Schema.String),
});
export type FindAnswer = typeof FindAnswer.Type;

export const SignalValue = Schema.Struct({
  path: Schema.String,
  value: Schema.NullOr(Schema.Number),
  age_s: Schema.optional(Schema.Number),
  /** Only for values that are not good. */
  quality: Schema.optional(Schema.String),
  trend: Schema.optional(
    Schema.Struct({
      span_s: Schema.Number,
      samples: Schema.Number,
      first: Schema.Number,
      min: Schema.Number,
      max: Schema.Number,
      mean: Schema.Number,
    }),
  ),
});
export type SignalValue = typeof SignalValue.Type;

const ReadNode = Schema.Struct({
  ...found,
  size: Schema.optional(Vec3),
  properties: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
  signals: Schema.Array(SignalValue),
  signals_total: Schema.Number,
  contents: Schema.optional(
    Schema.Struct({
      parts: Schema.Number,
      families: Schema.Array(Schema.Tuple([Schema.String, Schema.Number])),
      marked: Schema.Number,
      marked_keys: Schema.Array(Schema.String),
    }),
  ),
  relation: Schema.optional(
    Schema.Struct({
      to: Schema.String,
      distance_m: Schema.Number,
      offset: Vec3,
      heading_deg: Schema.Number,
    }),
  ),
});
export type ReadNode = typeof ReadNode.Type;

const Counts = Schema.Array(Schema.Tuple([Schema.String, Schema.Number]));
/** What the twin or the agent's scope holds. Numbers in keys and paths are replaced by `*`. */
export const Overview = Schema.Struct({
  parts: Schema.Number,
  groups: Schema.Number,
  /** Smallest and largest corner in meters: [x, y, z, x, y, z]. */
  bounds: Schema.optional(Schema.Array(Schema.Number)),
  marked: Schema.Number,
  group_keys: Counts,
  families: Counts,
  bindings: Schema.Array(
    Schema.Struct({
      id: Schema.String,
      parts: Schema.String,
      source: Schema.String,
      target: Schema.Unknown,
      /** How many parts are in each band of the binding's values now. */
      values: Counts,
    }),
  ),
  /** `bindings` holds the first of them. */
  bindings_total: Schema.Number,
  signal_paths: Counts,
  views: Schema.Array(Schema.String),
});
export type Overview = typeof Overview.Type;

const ReadAnswer = Schema.Struct({
  /** Only in answers to a request without keys and signals. */
  overview: Schema.optional(Overview),
  nodes: Schema.Array(ReadNode),
  signals: Schema.optional(Schema.Array(SignalValue)),
  signals_total: Schema.Number,
});
export type ReadAnswer = typeof ReadAnswer.Type;

const count = (max: number) =>
  Schema.Int.check(Schema.isGreaterThanOrEqualTo(1), Schema.isLessThanOrEqualTo(max));
const says = <S extends Schema.Top>(schema: S, description: string) =>
  Schema.optional(schema.annotate({ description }));

/** The input of `twin_find`. `make agent-check` compares its fields with the runtime's. */
export const FindRequest = Schema.Struct({
  text: says(
    Schema.String,
    'Words that all occur in the node\'s name, key, family and number, or properties: "robot 0", "motor 12", "line 3 conveyor".',
  ),
  kind: says(Schema.Literals(["part", "group"]), "Only parts or only groups."),
  family: says(
    Schema.String,
    'Part family, such as "motor". The overview (twin_read without keys) lists them.',
  ),
  under: says(Schema.String, 'Key of a group or part to search below, such as "line/0".'),
  properties: says(
    Schema.Record(Schema.String, Schema.Union([Schema.String, Schema.Number, Schema.Boolean])),
    "Properties and the values they must have.",
  ),
  marked: says(
    Schema.Boolean,
    "Only parts that the twin highlights or outlines now, which is how it shows alarms and warnings.",
  ),
  signal: says(
    Schema.Struct({
      path: Schema.String.annotate({
        description:
          'Words in the signal\'s path, such as "temp", a whole path, or a glob over the whole path, such as "line/motor/*/temp".',
      }),
      above: says(Schema.Number, "Only values greater than this."),
      below: says(Schema.Number, "Only values less than this."),
    }),
    "Only parts driven by a matching signal whose latest value is inside the limits.",
  ),
  near: says(
    Schema.String,
    "Key of the node to measure distance from. Its own parts are left out.",
  ),
  at: says(Vec3, "Point to measure distance from: [x, y, z] in meters, z up."),
  within_m: says(Schema.Number, "Largest distance from near or at in meters."),
  sort: says(
    Schema.Literals(["best", "highest", "lowest"]),
    "best is nearest first with near or at, else the best word match first. highest and lowest sort by the tested signal.",
  ),
  limit: says(count(200), "Results to return, 1 to 200. Default 20."),
});
export type FindRequest = typeof FindRequest.Type;

/** The input of `twin_read`. */
export const ReadRequest = Schema.Struct({
  keys: says(
    Schema.Array(Schema.String),
    "Keys of up to 20 nodes, as twin_find returns them. Without keys and signals the answer is an overview.",
  ),
  signals: says(
    Schema.Array(Schema.String),
    'Signals to read by path, or by a glob such as "agv/*/battery". The overview lists the paths.',
  ),
  relative_to: says(
    Schema.String,
    "Key of a node to give each node's distance and direction from.",
  ),
  window_s: says(Schema.Int, "Seconds of signal history to summarize, 0 to 300. Default 60."),
});
export type ReadRequest = typeof ReadRequest.Type;

const Failure = Schema.fromJsonString(
  Schema.Struct({ error: Schema.Struct({ code: Schema.String, message: Schema.String }) }),
);
const readFailure = Schema.decodeUnknownOption(Failure);

/** The runtime refused a call, or did not answer (code "UNREACHABLE"). */
export class TwinError extends Error {
  override readonly name = "TwinError";
  readonly code: string;

  constructor(code: string, message: string, options?: ErrorOptions) {
    super(message, options);
    this.code = code;
  }
}

export interface TwinOptions {
  /** Address of the runtime, such as "http://127.0.0.1:8320". */
  readonly url: string;
  /** Key of the node that the client sees, with all it contains. Everything by default. */
  readonly scope?: string | undefined;
  /** The live layer that the client draws in. Without it, drawing fails. */
  readonly layer?: string | undefined;
  readonly fetch?: typeof fetch;
  readonly signal?: AbortSignal | undefined;
}

const TIMEOUT_MS = 10_000;

/** The runtime's API, limited to a scope and to one layer. */
export class Twin {
  readonly #options: TwinOptions;
  /** Drawings that the runtime has not answered yet, shared with the clients of `until`. */
  #drawing = new Set<Promise<unknown>>();

  constructor(options: TwinOptions) {
    this.#options = { ...options, url: options.url.replace(/\/$/, "") };
  }

  /** The same client, whose calls also end with `signal`. */
  until(signal: AbortSignal): Twin {
    const { signal: outer } = this.#options;
    const twin = new Twin({
      ...this.#options,
      signal: outer ? AbortSignal.any([outer, signal]) : signal,
    });
    twin.#drawing = this.#drawing;
    return twin;
  }

  /** Searches parts and groups by every given condition. */
  async find(request: FindRequest): Promise<FindAnswer> {
    return this.#ask("/v1/model:find", request, FindAnswer);
  }

  /** Reads nodes by key and signals by path. */
  async read(request: ReadRequest): Promise<ReadAnswer> {
    return this.#ask("/v1/model:read", request, ReadAnswer);
  }

  /** The answer of `find` in short lines, as a model reads it. */
  findText(request: FindRequest): Promise<string> {
    return this.#query("/v1/model:find", request, "text/plain");
  }

  /** The answer of `read` in short lines. Without keys and signals, an overview of the scope. */
  readText(request: ReadRequest = {}): Promise<string> {
    return this.#query("/v1/model:read", request, "text/plain");
  }

  /** Draws shapes in the client's own layer, and removes others by id. */
  async draw(set: readonly Shape[], remove: readonly string[] = []): Promise<void> {
    await this.drawUnchecked({ set, remove });
  }

  /** `draw` for shapes that a model wrote: the runtime checks them and says what is wrong. */
  async drawUnchecked(change: { set: unknown; remove: unknown }): Promise<void> {
    const { signal, ...options } = this.#options;
    const path = this.#layer();
    signal?.throwIfAborted();
    // The runtime finishes a drawing even when the request ends early. So the request goes on
    // without the signal, and `clear` waits for its answer.
    const sent = new Twin(options).#send("PATCH", path, change);
    this.#drawing.add(sent);
    try {
      await sent;
    } finally {
      this.#drawing.delete(sent);
    }
  }

  /** Removes everything that the client drew, also what is still on its way to the runtime. */
  async clear(): Promise<void> {
    const path = this.#layer();
    await Promise.allSettled(this.#drawing);
    await this.#send("DELETE", path);
  }

  /** JSON Schema of a shape. */
  async shapeSchema(): Promise<Readonly<Record<string, unknown>>> {
    const text = await this.#send("GET", "/v1/layers:schema");
    return Schema.decodeUnknownSync(
      Schema.fromJsonString(Schema.Record(Schema.String, Schema.Unknown)),
    )(text);
  }

  #layer(): string {
    const { layer } = this.#options;
    if (layer === undefined) {
      throw new TwinError("MODE", 'this agent only watches; it draws in mode "guide"');
    }
    return `/v1/layers/${encodeURIComponent(layer)}`;
  }

  async #ask<S extends Schema.ConstraintDecoder<unknown>>(
    path: string,
    request: object,
    answer: S,
  ): Promise<S["Type"]> {
    const text = await this.#query(path, request, "application/json");
    return Schema.decodeUnknownSync(answer)(JSON.parse(text));
  }

  #query(path: string, request: object, accept: string): Promise<string> {
    const { scope } = this.#options;
    return this.#send("POST", path, scope === undefined ? request : { ...request, scope }, accept);
  }

  async #send(method: string, path: string, body?: unknown, accept = "*/*"): Promise<string> {
    const { url, signal, fetch: send = fetch } = this.#options;
    const timeout = AbortSignal.timeout(TIMEOUT_MS);
    try {
      const reply = await send(url + path, {
        method,
        headers: { accept, "content-type": "application/json" },
        signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      const text = await reply.text();
      if (reply.ok) return text;
      const known = readFailure(text);
      throw known._tag === "Some"
        ? new TwinError(known.value.error.code, known.value.error.message)
        : new TwinError(`HTTP_${reply.status}`, text.slice(0, 300) || reply.statusText);
    } catch (cause) {
      if (cause instanceof TwinError || signal?.aborted) throw cause;
      throw new TwinError("UNREACHABLE", `${method} ${url}${path}: ${String(cause)}`, { cause });
    }
  }
}
