// Checks a map run of dt-viewer --shots --frames --pick against the map's own .glb file: the map loaded,
// each line on it has the color of its state, a click names the line under it and sends the main camera
// there, the map marks where the camera is, and the map is drawn again only when something changed.
//
//   deno run --allow-read scripts/check-map.ts DIR --map FILE.glb --pick X,Y
//     [--view closeup] [--turned DIR of a run with --turn-maps] [--frame-p95 33] [--draws 8]
//
// DIR/events.jsonl holds the dt.map.click event that reached the runtime.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { decodePng } from "./png.ts";

const args = parseArgs(Deno.args, {
  string: ["map", "pick", "view", "turned"],
  // Drawings that a map which nobody moves may need: file, panel size and changing line states.
  default: { view: "closeup", turned: "", "frame-p95": 33, draws: 8 },
});
const dir = String(args._[0] ?? "");
/** Share of the sampled floor of a line that shows its color; machines, tags and the marker cover the rest. */
const COLORED = 0.55;
/** Samples along and across each line. */
const GRID = [40, 7];

type Vec3 = [number, number, number];
type Box = { min: Vec3; max: Vec3 };
type Place = { name: string; color: number[] | null; min: Vec3 | null; max: Vec3 | null };
type MapReport = {
  state: string;
  triangles: number;
  size: [number, number];
  draws: number;
  clip: number[];
  origin: Vec3;
  places: Place[];
};
type Panel = {
  key: string;
  body: { children: { camera?: { at: number[]; sees?: number[][] } }[] }[];
  map_rects: { rect: number[] }[];
};
type Timing = { frames: number; frame_ms: { p50: number; p95: number; max: number } };
type Gltf = {
  nodes: { name?: string; mesh?: number; children?: number[] }[];
  meshes: { primitives: { attributes: { POSITION: number } }[] }[];
  accessors: { min: Vec3; max: Vec3 }[];
};

const read = <T>(file: string, from = dir): T => JSON.parse(Deno.readTextFileSync(`${from}/${file}`));
const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);

/** The floors of the lines from the file itself, in world meters: `scene-map` writes them unturned. */
function floors(path: string): Map<string, Box> {
  const bytes = Deno.readFileSync(path);
  const size = new DataView(bytes.buffer).getUint32(12, true);
  const gltf = JSON.parse(new TextDecoder().decode(bytes.subarray(20, 20 + size))) as Gltf;
  const out = new Map<string, Box>();
  for (const n of gltf.nodes) {
    const floor = n.children?.map((c) => gltf.nodes[c]).find((c) => c.name === "Floor");
    if (!n.name || floor?.mesh === undefined) continue;
    const { min, max } = gltf.accessors[gltf.meshes[floor.mesh].primitives[0].attributes.POSITION];
    out.set(n.name, { min, max });
  }
  return out;
}

const lines = floors(args.map);
const middle = (b: Box): Vec3 => [0, 1, 2].map((i) => (b.min[i] + b.max[i]) / 2) as Vec3;

/** World meters to pixels of the shot. */
function toPixel(m: MapReport, panel: Panel, p: Vec3): [number, number] {
  const q = [...p.map((v, i) => v - m.origin[i]), 1];
  const [x, y, , w] = [0, 1, 2, 3].map((r) => q.reduce((s, v, c) => s + v * m.clip[4 * c + r], 0));
  const [x0, y0, x1, y1] = panel.map_rects[0].rect;
  return [x0 + (0.5 + (0.5 * x) / w) * (x1 - x0), y0 + (0.5 - (0.5 * y) / w) * (y1 - y0)];
}

/** Below this a color counts as gray. */
const GRAY = 0.15;
/** Direction of a color away from gray, and how far it goes. A tint covers part of what lies below, so
 * the shown color is paler than the state's but goes the same way. */
function hue(c: number[]): { way: number[]; much: number } {
  const mean = Math.max((c[0] + c[1] + c[2]) / 3, 1);
  const away = c.slice(0, 3).map((v) => v / mean - 1);
  const much = Math.hypot(...away);
  return { way: away.map((v) => v / Math.max(much, 1e-6)), much };
}
/** 0 for the same hue or two grays, up to 2. */
function apart(a: number[], b: number[]): number {
  const [p, q] = [hue(a), hue(b)];
  if (p.much < GRAY || q.much < GRAY) return p.much < GRAY && q.much < GRAY ? 0 : 1;
  return 1 - p.way.reduce((s, v, i) => s + v * q.way[i], 0);
}

const seen = (view: string) => {
  const report = read<MapReport[]>(`${view}-map.json`)[0];
  const panels = read<Panel[]>(`${view}-ui.json`);
  return { report, panels, panel: panels.find((p) => p.map_rects.length > 0)! };
};

check(lines.size > 1, `${args.map} has ${lines.size} lines`);
const { report, panel } = seen(args.view);
check(report.state === "ready" && report.triangles > 0, `the map is ${report.state}`);
check(report.places.length === lines.size, `${report.places.length} places for ${lines.size} lines`);
const states = new Set(report.places.map((p) => String(p.color)));
check(states.size > 1, "every line has the same state, so colors prove nothing");

const image = await decodePng(Deno.readFileSync(`${dir}/${args.view}.png`));
const palette = [...states].map((s) => s.split(",").map(Number));
for (const p of report.places) {
  const floor = lines.get(p.name);
  if (!floor || !p.color || !p.min || !p.max) {
    errors.push(`${p.name} is not on the map or has no color`);
    continue;
  }
  const gap = Math.max(...[0, 1].flatMap((i) => [Math.abs(p.min![i] - floor.min[i]), Math.abs(p.max![i] - floor.max[i])]));
  check(gap < 0.05, `${p.name} is ${gap.toFixed(2)} m from where the file has it`);
  let own = 0;
  for (let i = 0; i < GRID[0]; i++) {
    for (let j = 0; j < GRID[1]; j++) {
      const at = [i, j].map((v, k) => floor.min[k] + ((v + 0.5) / GRID[k]) * (floor.max[k] - floor.min[k]));
      const [x, y] = toPixel(report, panel, [at[0], at[1], floor.max[2]]).map(Math.floor);
      const o = 4 * (y * image.w + x);
      const shown = [...image.data.subarray(o, o + 3)];
      const nearest = palette.reduce((a, b) => (apart(shown, b) < apart(shown, a) ? b : a));
      own += Number(String(nearest) === String(p.color));
    }
  }
  const share = own / (GRID[0] * GRID[1]);
  console.log(`${p.name}: ${(share * 100).toFixed(0)}% of its floor shows its state`);
  check(share >= COLORED, `${p.name} shows its color on ${(share * 100).toFixed(0)}% of its floor`);
}

const line = Deno.readTextFileSync(`${dir}/events.jsonl`).split("\n").find((l) => l.includes("dt.map.click"));
if (!line) {
  errors.push("no dt.map.click event reached the runtime");
} else {
  const { data } = JSON.parse(line) as { data: { place: string | null; position: Vec3 } };
  const pick = args.pick.split(",").map(Number);
  const [x, y] = toPixel(report, panel, data.position);
  const off = Math.hypot(x - pick[0] - 0.5, y - pick[1] - 0.5);
  console.log(`click: ${data.place} at ${data.position.map((v) => v.toFixed(2))}, ${off.toFixed(2)} px from the pointer`);
  check(off < 1.5, `the clicked point is ${off.toFixed(1)} px from the pointer`);
  const floor = data.place ? lines.get(data.place) : undefined;
  if (!floor) {
    errors.push("the click names no line");
  } else {
    const inside = [0, 1].every((i) => data.position[i] >= floor.min[i] && data.position[i] <= floor.max[i]);
    check(inside, `the click is not on ${data.place}`);
    const after = seen(`${args.view}-picked`);
    const face = after.panel.body[0].children[0];
    const [x0, y0, x1, y1] = after.panel.map_rects[0].rect;
    const on = (p: number[]) => [x0 + p[0] * (x1 - x0), y0 + p[1] * (y1 - y0)];
    // The clicked line is in the middle of what the marked camera sees.
    if (!face.camera?.sees) {
      errors.push("the map does not mark the camera after the click");
    } else {
      const [eye, left, right] = [face.camera.at, ...face.camera.sees].map(on);
      const goal = toPixel(after.report, after.panel, middle(floor));
      const turn = (a: number[], b: number[], c: number[]) =>
        Math.sign((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]));
      check(turn(eye, left, goal) !== turn(eye, right, goal), `the camera does not look at ${data.place}`);
    }
    check(after.panels.some((p) => p.key === "line"), "the click did not run the actions of the line");
  }
}

const budget = Number(args["frame-p95"]);
const t = read<Timing>(`${args.view}-timing.json`);
console.log(`still: ${report.draws} drawings in ${t.frames} frames, frame p50 ${t.frame_ms.p50.toFixed(1)}, p95 ${t.frame_ms.p95.toFixed(1)} ms`);
check(report.draws <= Number(args.draws), `the map was drawn ${report.draws} times while nobody moved it`);
check(t.frame_ms.p95 <= budget, `frame p95 ${t.frame_ms.p95} ms`);
if (args.turned) {
  const m = read<MapReport[]>(`${args.view}-map.json`, args.turned)[0];
  const t = read<Timing>(`${args.view}-timing.json`, args.turned);
  console.log(`turning: ${m.draws} drawings in ${t.frames} frames, frame p50 ${t.frame_ms.p50.toFixed(1)}, p95 ${t.frame_ms.p95.toFixed(1)}, max ${t.frame_ms.max.toFixed(1)} ms`);
  check(m.draws >= 0.9 * t.frames, `the turning map was drawn ${m.draws} times in ${t.frames} frames`);
  check(t.frame_ms.p95 <= budget, `frame p95 ${t.frame_ms.p95} ms while the map turns`);
}

if (errors.length) {
  for (const e of errors) console.error(`check-map: ${e}`);
  Deno.exit(1);
}
