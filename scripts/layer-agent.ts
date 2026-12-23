// Plays an AI agent that draws in the running twin through the live layer API (record D41), so the
// loop can be tried and tested without a model: it draws a scene, keeps a shape moving, and answers
// each click on a shape by marking the place.
//
//   deno run --allow-net --allow-write scripts/layer-agent.ts [--api http://127.0.0.1:8320]
//     [--hz 30] [--seconds 0 (run until stopped)] [--log FILE] [--extra 0]
//
// --log writes each click and answer as a JSON line. --extra adds that many spheres, for load tests.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["api", "log"],
  default: { api: "http://127.0.0.1:8320", hz: 30, seconds: 0, extra: 0 },
});
const hz = Number(args.hz);

type Vec = [number, number, number];
/** A shape as `GET /v1/layers:schema` describes it. */
type Shape = { id: string; form: Record<string, unknown> } & Record<string, unknown>;

/** Middle of the scene, on the free floor of the generated factory. */
const AT: Vec = [102.5, 68, 0];
const at = (x: number, y: number, z: number): Vec => [AT[0] + x, AT[1] + y, AT[2] + z];
const PIPE = ["agent/pipe/inlet", "agent/pipe/middle", "agent/pipe/outlet"];
const LEVEL = "agent/tank/level";

/** A cable wound around a column of the hall. */
const COLUMN: Vec = [96.08, 71.94, 0.5];
const winding = Array.from({ length: 33 }, (_, k): Vec => {
  const angle = (k * Math.PI) / 4;
  return [0.38 * Math.cos(angle), 0.38 * Math.sin(angle), k * 0.055];
});

const COLUMNS = 24;
const ROWS = 16;
/** A heat map of the floor: warm around two machines. */
const heat = Array.from({ length: ROWS * COLUMNS }, (_, k) => {
  const [x, y] = [(k % COLUMNS) / (COLUMNS - 1), Math.floor(k / COLUMNS) / (ROWS - 1)];
  const near = (u: number, v: number, r: number) => Math.exp(-((x - u) ** 2 + (y - v) ** 2) / r);
  return 20 + 50 * near(0.25, 0.4, 0.03) + 35 * near(0.75, 0.7, 0.05);
});

const scene: Shape[] = [
  {
    id: "floor heat",
    form: { sheet: { size: [4.5, 3], heights: Array.from({ length: ROWS }, () => Array(COLUMNS).fill(0)) } },
    at: at(0, 0, 0.03),
    values: { of: heat, range: [20, 70] },
    shade: 0,
  },
  { id: "motor", form: { sphere: { radius: 0.35 } }, at: at(-1.1, -0.3, 0.6), color: "#D95319" },
  { id: "cabinet", form: { box: { size: [0.6, 0.5, 1.2] } }, at: at(1.2, 0.6, 0.65), turn: [0, 0, 25], color: "#0072BD" },
  {
    id: "tank",
    form: { cylinder: { radius: 0.3, height: 1 } },
    at: at(0.1, 0.9, 0.55),
    values: { of: [{ signal: LEVEL }], range: [0, 100], ramp: ["#FFFFFF", "#77AC30"] },
    shade: 0,
  },
  { id: "cone", form: { cylinder: { radius: 0.25, height: 0.6, top_radius: 0 } }, at: at(0.6, -0.8, 0.34), color: "#EDB120" },
  {
    id: "pipe",
    form: { tube: { points: [[-1.1, -0.3, 1.2], [-1.1, 0.9, 1.2], [0.1, 0.9, 1.5], [0.1, 0.9, 1]], radius: 0.07 } },
    at: at(0, 0, 0),
    values: { of: PIPE.map((signal) => ({ signal })), range: [20, 90], ramp: ["#0072BD", "#EDB120", "#D95319"] },
  },
  {
    id: "air flow",
    form: {
      tube: {
        points: [[-2, -1.2, 0.5], [-0.8, -1.3, 0.8], [0.3, -1.1, 0.5], [1.5, -0.6, 0.9]],
        radius: 0.035,
        smooth: true,
        arrow: true,
      },
    },
    at: at(0, 0, 0),
    color: "#00A3A3",
  },
  { id: "cable", form: { tube: { points: winding, radius: 0.08, smooth: true } }, at: COLUMN, color: "#CB845D" },
  {
    id: "roof",
    form: {
      mesh: {
        vertices: [[-0.4, -0.35, 0], [0.4, -0.35, 0], [0.4, 0.35, 0], [-0.4, 0.35, 0], [0, 0, 0.35]],
        triangles: [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4], [0, 2, 1], [0, 3, 2]],
      },
    },
    at: at(1.2, 0.6, 1.3),
    turn: [0, 0, 25],
    color: "#A2142F",
  },
  { id: "keep out", form: { box: { size: [1, 1, 1.3] } }, at: at(-1.1, -0.3, 0.7), color: "#FF453A", opacity: 0.2, shade: 0 },
  { id: "steam", form: { cloud: { size: [0.9, 0.9, 0.8] } }, at: at(0.1, 0.9, 2), color: "#E8EEF2", opacity: 0.5 },
  {
    id: "sensors",
    form: { points: { points: [[-1.9, 1.1, 0.4], [-1.6, 1.2, 0.7], [-1.3, 1.3, 1]], size: 0.26 } },
    at: at(0, 0, 0),
    values: { of: [10, 50, 90], range: [0, 100] },
  },
];

async function send(method: string, layer: string, body?: unknown): Promise<void> {
  const r = await fetch(`${args.api}/v1/layers/${layer}`, { method, body: JSON.stringify(body) });
  const text = await r.text();
  if (!r.ok) throw new Error(`${method} ${layer}: ${r.status} ${text}`);
}

const log = args.log ? await Deno.open(args.log, { create: true, write: true, truncate: true }) : null;
async function note(entry: unknown): Promise<void> {
  console.log(JSON.stringify(entry));
  await log?.write(new TextEncoder().encode(JSON.stringify(entry) + "\n"));
}

// The schema tells an agent what it may send. This script knows it, so it only looks for the forms.
const schema = await (await fetch(`${args.api}/v1/layers:schema`)).json();
const known: string[] = schema.properties.form.oneOf.map((f: { required: string[] }) => f.required[0]);
const missing = known.filter((f) => !scene.some((s) => f in s.form));
if (missing.length > 0) console.error(`the scene does not show ${missing.join(", ")}`);

await send("PUT", "scene", { shapes: scene });
await send("DELETE", "answer");
if (args.extra > 0) {
  const side = Math.ceil(Math.sqrt(Number(args.extra)));
  const shapes = Array.from({ length: Number(args.extra) }, (_, i) => ({
    id: `extra ${i}`,
    form: { sphere: { radius: 0.12 } },
    at: at((i % side) * 0.3 - 3, Math.floor(i / side) * 0.3 + 2, 0.3),
    color: "#4DBEEE",
  }));
  await send("PUT", "extra", { shapes });
}

const ws = new WebSocket(`${args.api.replace(/^http/, "ws")}/v1/stream`);
const start = Date.now();
let answers = 0;

/** Marks the clicked place, points an arrow at it, and paints the clicked shape. */
async function answer(click: { layer: string; shape: string; position: Vec }): Promise<void> {
  const [x, y, z] = click.position;
  const set: Shape[] = [
    { id: "mark", form: { sphere: { radius: 0.06 } }, at: [x, y, z], color: "#FFD60A", shade: 0 },
    {
      id: "pointer",
      form: { tube: { points: [[0, 0, 0.9], [0, 0, 0.1]], radius: 0.025, arrow: true } },
      at: [x, y, z],
      color: "#FFD60A",
    },
  ];
  await send("PUT", "answer", { shapes: set });
  const clicked = scene.find((s) => click.layer === "scene" && s.id === click.shape);
  if (clicked) {
    const { values: _, ...rest } = clicked;
    // The zone around the motor goes away, and the clicked shape changes its color.
    await send("PATCH", "scene", { set: [{ ...rest, color: "#7E2F8E", shade: 0 }], remove: ["keep out"] });
  }
  answers += 1;
  await note({ answer: answers, to: click });
}

ws.onopen = () => {
  ws.send(JSON.stringify({ type: "hello", role: "producer", events: ["dt.layer.click"] }));
  console.error(`drawing on ${args.api}`);
  setInterval(() => {
    if (ws.readyState !== WebSocket.OPEN) return;
    const t = (Date.now() - start) / 1000;
    const angle = t * 1.2;
    const shape: Shape = {
      id: "cart",
      form: { box: { size: [0.4, 0.25, 0.2] } },
      at: at(1.9 * Math.cos(angle), 1.2 * Math.sin(angle), 1.9),
      turn: [0, 0, (Math.atan2(1.2 * Math.cos(angle), -1.9 * Math.sin(angle)) * 180) / Math.PI],
      color: "#6582FD",
    };
    ws.send(JSON.stringify({ type: "layer", change: { layer: "moving", set: [shape] } }));
    const temperature = (k: number) => 55 + 30 * Math.sin(t * 0.8 + k);
    const samples = PIPE.map((path, k) => ({ path, value: temperature(k) }));
    ws.send(JSON.stringify({ type: "write", samples: [...samples, { path: LEVEL, value: 60 }] }));
  }, 1000 / hz);
};
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") {
    answer(msg.event.data).catch((e) => {
      console.error(`${e}`);
      Deno.exit(1);
    });
  } else if (msg.type === "error") {
    console.error("server:", msg.message);
    Deno.exit(1);
  }
};
ws.onclose = () => {
  console.error("runtime closed the connection");
  Deno.exit(1);
};
if (Number(args.seconds) > 0) setTimeout(() => Deno.exit(answers > 0 ? 0 : 1), Number(args.seconds) * 1000);
