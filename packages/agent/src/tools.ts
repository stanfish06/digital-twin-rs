import { Schema } from "effect";
import type { Twin } from "./twin.ts";
import { FindRequest, ReadRequest } from "./twin.ts";

type JsonObject = Readonly<Record<string, unknown>>;

export interface ToolContext {
  readonly twin: Twin;
  /** Aborts when the run is over. */
  readonly signal: AbortSignal;
}

/** Something that a model can call. */
export interface Tool {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: JsonObject;
  /** Checks the input and runs. Throws with a message that the model can act on. */
  readonly call: (input: unknown, context: ToolContext) => Promise<string>;
}

const NAME = /^[a-zA-Z0-9_-]{1,64}$/;

/** JSON Schema of an input, with its definitions inside. */
function jsonSchema(schema: Schema.Constraint): JsonObject {
  const { schema: root, definitions } = Schema.toJsonSchemaDocument(schema);
  return Object.keys(definitions).length > 0 ? { ...root, $defs: definitions } : { ...root };
}

/** A function of the app for the agent, with an effect Schema that checks its input. */
export function defineTool<S extends Schema.ConstraintDecoder<unknown>>(options: {
  readonly name: string;
  readonly description: string;
  readonly input: S;
  readonly run: (input: S["Type"], context: ToolContext) => Promise<string> | string;
}): Tool {
  const { name, description, input, run } = options;
  if (!NAME.test(name)) throw new Error(`tool name ${JSON.stringify(name)} must match ${NAME}`);
  const decode = Schema.decodeUnknownSync(input, { onExcessProperty: "error" });
  return {
    name,
    description,
    inputSchema: jsonSchema(input),
    call: async (value, context) => run(decode(value), context),
  };
}

export const twinFind = defineTool({
  name: "twin_find",
  description:
    "Search the parts and groups of the twin by words, family, properties, live signal values, alarms and distance. Put every known condition in one call. Returns one line per match with its key, position and the tested signal, or says which condition ruled everything out.",
  input: FindRequest,
  run: (input, { twin }) => twin.findText(input),
});

export const twinRead = defineTool({
  name: "twin_read",
  description:
    "Describe nodes of the twin by key: position, size, properties, live signals with their recent trend, contents of a group, and distance and direction from another node. Also reads any signal by path. Without keys and signals, returns an overview: group keys, part families, signal paths and how many parts are in each value band.",
  input: ReadRequest,
  run: (input, { twin }) => twin.readText(input),
});

const Change = Schema.Struct({
  set: Schema.optional(Schema.Array(Schema.Unknown)),
  remove: Schema.optional(Schema.Array(Schema.String)),
});
const ShapeId = Schema.Struct({ id: Schema.String });
const isShape = Schema.is(ShapeId);

/** Draws in the agent's layer. The runtime's own schema describes the shapes. */
export function twinDraw(shape: JsonObject): Tool {
  const { $schema: _, $defs, ...items } = shape;
  const decode = Schema.decodeUnknownSync(Change, { onExcessProperty: "error" });
  return {
    name: "twin_draw",
    description:
      "Draw in the 3D scene that people look at, in a layer of your own: mark a part, point at it, show a route or an area. A shape stays until you remove it or draw another under its id. Clicks on a shape come back to you with its id.",
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        set: { type: "array", items, description: "Shapes to add or replace." },
        remove: {
          type: "array",
          items: { type: "string" },
          description: "Ids of shapes to remove.",
        },
      },
      ...($defs === undefined ? {} : { $defs }),
    },
    call: async (input, { twin }) => {
      const { set = [], remove = [] } = decode(input);
      if (set.length + remove.length === 0) throw new Error("give shapes to set or ids to remove");
      await twin.drawUnchecked({ set, remove });
      const ids = set.filter(isShape).map((s) => s.id);
      return [
        ids.length > 0 ? `drew ${ids.join(", ")}` : "",
        remove.length > 0 ? `removed ${remove.join(", ")}` : "",
      ]
        .filter(Boolean)
        .join("; ");
    },
  };
}
