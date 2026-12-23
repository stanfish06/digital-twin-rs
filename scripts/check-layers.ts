// Checks a live layer run of dt-viewer --shots --probe while scripts/layer-agent.ts draws (record D41).
// It casts a ray through each probed pixel against the shapes as the layers describe them, without
// the viewer's splats, and compares what it meets with what the viewer shows: the shape, its
// distance, its color, and which of CAD and shapes hides the other. It also checks that a click
// reached the agent and that the answer is in the next picture, and that a snapshot shows the shapes.
//
//   deno run --allow-read --allow-net --allow-write scripts/check-layers.ts DIR --pick X,Y
//     [--views scene,low,behind] [--api http://127.0.0.1:8320] [--signals path=value,...]
//     [--frame-p95 33]
//
// The first view is the one with the click. DIR/agent.jsonl is the log of the agent. The snapshot is
// written to DIR/snapshot.png.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { decodePng } from "./png.ts";

const args = parseArgs(Deno.args, {
  string: ["views", "api", "signals", "pick"],
  default: { views: "scene,low,behind", api: "http://127.0.0.1:8320", signals: "agent/tank/level=60", "frame-p95": 33 },
});
const dir = String(args._[0] ?? "");
const views = args.views.split(",").filter(Boolean);
const signals = new Map(args.signals.split(",").map((s) => [s.split("=")[0], Number(s.split("=")[1])]));

/** Rays this many pixels away must meet the same shape, or the pixel is on an edge and not judged. */
const EDGE = 3;
/** Share of the judged pixels that may be wrong: corners of tubes are not modelled exactly. */
const WRONG_SHARE = 0.02;
/** Allowed difference of a color channel, of 255. */
const COLOR_SLACK = 14;
/** Allowed difference of a distance, in meters. */
const distanceSlack = (d: number) => 0.02 + 0.01 * d;
/** Least judged pixels with a shape in them per view, and least pixels where CAD hides a shape. */
const MIN_SHOWN = 40;
const MIN_HIDDEN = 8;
/** Length and radius of an arrowhead, in tube radii. */
const HEAD = [6, 2.6];
const VIRIDIS = ["#440154", "#46327E", "#365C8D", "#277F8E", "#1FA187", "#4AC16D", "#A0DA39", "#FDE725"];

type Vec = [number, number, number];
type Value = number | { signal: string; default?: number; scale?: number; offset?: number };
type Form = {
  sphere?: { radius: number };
  box?: { size: Vec };
  cylinder?: { radius: number; height: number; top_radius?: number };
  tube?: { points: Vec[]; radius: number; smooth: boolean; arrow: boolean };
  sheet?: { size: [number, number]; heights: number[][] };
  mesh?: { vertices: Vec[]; triangles: Vec[] };
  cloud?: { size: Vec };
  points?: { points: Vec[]; size: number };
};
type Shape = {
  id: string;
  form: Form;
  at: Vec;
  turn: Vec;
  color?: string;
  values?: { of: Value[]; range: [number, number]; ramp?: string[] };
  opacity: number;
  shade: number;
};
type Named = { layer: string; shape: string; position: Vec };
type Camera = { eye: Vec; target: Vec; fov_y_deg: number };
type Pixel = { pixel: [number, number]; shown: Named | null; rgb: Vec; scene_distance: number | null };
type Report = {
  layers: Record<string, { shapes: Shape[] }>;
  splats: number;
  probe: { size: [number, number]; camera: Camera; pixels: Pixel[] };
};
/** A surface on a ray. `level` is the place on the color ramp, where this script works it out. */
type Hit = { t: number; key: string; shape: Shape; level?: number };

const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);
const read = <T>(file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${file}`));

const add = (a: Vec, b: Vec, s = 1): Vec => [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s];
const sub = (a: Vec, b: Vec) => add(a, b, -1);
const dot = (a: number[], b: number[]) => a.reduce((s, v, i) => s + v * b[i], 0);
const cross = (a: Vec, b: Vec): Vec => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];
const length = (a: Vec) => Math.hypot(...a);
const unit = (a: Vec): Vec => add([0, 0, 0], a, 1 / length(a));
const rgb = (hex: string): Vec => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as Vec;

/** Direction through a pixel; Z is up. */
function ray(cam: Camera, [w, h]: number[], x: number, y: number): Vec {
  const ahead = unit(sub(cam.target, cam.eye));
  const right = unit(cross(ahead, [0, 0, 1]));
  const up = cross(right, ahead);
  const tan = Math.tan((cam.fov_y_deg * Math.PI) / 360);
  const [u, v] = [(((x + 0.5) * 2) / w - 1) * tan * (w / h), (1 - ((y + 0.5) * 2) / h) * tan];
  return unit(add(add(ahead, right, u), up, v));
}

/** Undoes the turn of a shape: about X, then Y, then Z, in degrees. */
function unturn(v: Vec, turn: Vec): Vec {
  let [x, y, z] = v;
  const [a, b, c] = turn.map((d) => (-d * Math.PI) / 180);
  [x, y] = [x * Math.cos(c) - y * Math.sin(c), x * Math.sin(c) + y * Math.cos(c)];
  [x, z] = [x * Math.cos(b) + z * Math.sin(b), z * Math.cos(b) - x * Math.sin(b)];
  [y, z] = [y * Math.cos(a) - z * Math.sin(a), y * Math.sin(a) + z * Math.cos(a)];
  return [x, y, z];
}

function ball(o: Vec, d: Vec, center: Vec, radius: number): number[] {
  const p = sub(o, center);
  const b = dot(p, d);
  const root = b * b - dot(p, p) + radius * radius;
  return root > 0 ? [-b - Math.sqrt(root), -b + Math.sqrt(root)] : [];
}

/** The side of a cone from radius `low` at `base` to `high` at `base + axis * height`, with its ends. */
function cone(o: Vec, d: Vec, base: Vec, axis: Vec, height: number, low: number, high: number): number[] {
  const p = sub(o, base);
  const [pz, dz] = [dot(p, axis), dot(d, axis)];
  const [q, e] = [add(p, axis, -pz), add(d, axis, -dz)];
  const slope = (high - low) / height;
  const r = low + slope * pz;
  const [a, b, c] = [dot(e, e) - (slope * dz) ** 2, dot(q, e) - r * slope * dz, dot(q, q) - r * r];
  const root = Math.sqrt(b * b - a * c);
  const side = [(-b - root) / a, (-b + root) / a].filter((t) => pz + dz * t >= 0 && pz + dz * t <= height);
  const ends = [[0, low], [height, high]].flatMap(([z, radius]) => {
    const t = (z - pz) / dz;
    return length(add(q, e, t)) < radius ? [t] : [];
  });
  return [...side, ...ends].filter(Number.isFinite);
}

function triangle(o: Vec, d: Vec, a: Vec, b: Vec, c: Vec): number[] {
  const [u, v] = [sub(b, a), sub(c, a)];
  const n = cross(d, v);
  const det = dot(u, n);
  const s = sub(o, a);
  const m = cross(s, u);
  const [x, y] = [dot(s, n) / det, dot(d, m) / det];
  return x >= 0 && y >= 0 && x + y <= 1 ? [dot(v, m) / det] : [];
}

/** Points of a tube, with a curve through them when it is smooth. */
function path({ points, smooth }: { points: Vec[]; smooth: boolean }): Vec[] {
  if (!smooth) return [...points];
  const at = (i: number) => points[Math.min(Math.max(i, 0), points.length - 1)];
  const out = [points[0]];
  for (let i = 0; i + 1 < points.length; i++) {
    // Hermite form of a Catmull-Rom curve.
    const [from, to] = [sub(at(i + 1), at(i - 1)), sub(at(i + 2), at(i))];
    for (let k = 1; k <= 16; k++) {
      const f = k / 16;
      const [a, b] = [2 * f ** 3 - 3 * f ** 2 + 1, 3 * f ** 2 - 2 * f ** 3];
      const [c, e] = [(f ** 3 - 2 * f ** 2 + f) / 2, (f ** 3 - f ** 2) / 2];
      out.push(add(add(add(add([0, 0, 0], at(i), a), at(i + 1), b), from, c), to, e));
    }
  }
  return out;
}

function tube(o: Vec, d: Vec, form: { points: Vec[]; radius: number; smooth: boolean; arrow: boolean }): number[] {
  const line = path(form);
  const r = form.radius;
  const hits: number[] = [];
  if (form.arrow) {
    const tip = line[line.length - 1];
    let left = HEAD[0] * r;
    while (line.length > 1 && length(sub(tip, line[line.length - 1])) < left) line.pop();
    const inside = unit(sub(line[line.length - 1], tip));
    left = Math.min(left, length(sub(line[line.length - 1], tip)));
    const base = add(tip, inside, left);
    line.push(base);
    hits.push(...cone(o, d, base, unit(sub(tip, base)), left, HEAD[1] * r, 0));
  }
  // The outside of the tube: pieces and balls at the joints.
  const inner = line.slice(1).flatMap((b, i) => {
    const l = length(sub(b, line[i]));
    return l > 1e-6 ? cone(o, d, line[i], unit(sub(b, line[i])), l, r, r) : [];
  });
  inner.push(...line.slice(0, form.arrow ? -1 : undefined).flatMap((p) => ball(o, d, p, r)));
  if (inner.length > 0) hits.push(Math.min(...inner), Math.max(...inner));
  return hits;
}

/** Surfaces of a shape on a ray, with `o` and `d` in the axes of the shape. */
function surfaces(shape: Shape, o: Vec, d: Vec): { t: number; level?: number }[] {
  const { form } = shape;
  const plain = (ts: number[]) => ts.map((t) => ({ t }));
  const levels = shape.values?.of.map((v) => {
    const x = typeof v === "number" ? v : (signals.get(v.signal) ?? NaN) * (v.scale ?? 1) + (v.offset ?? 0);
    const [a, b] = shape.values!.range;
    return Math.min(Math.max((x - a) / (b - a), 0), 1);
  });
  if (form.sphere) return plain(ball(o, d, [0, 0, 0], form.sphere.radius));
  if (form.box) {
    const sides = form.box.size.map((s, i) => [(-s / 2 - o[i]) / d[i], (s / 2 - o[i]) / d[i]].sort((a, b) => a - b));
    const [from, to] = [Math.max(...sides.map((s) => s[0])), Math.min(...sides.map((s) => s[1]))];
    return from < to ? plain([from, to]) : [];
  }
  if (form.cylinder) {
    const { radius, height, top_radius } = form.cylinder;
    const ts = cone(o, d, [0, 0, -height / 2], [0, 0, 1], height, radius, top_radius ?? radius);
    // One value colors the whole cylinder.
    return ts.map((t) => ({ t, level: levels?.length === 1 ? levels[0] : undefined }));
  }
  if (form.tube) return plain(tube(o, d, form.tube));
  if (form.sheet) {
    const { size, heights } = form.sheet;
    const [rows, columns] = [heights.length, heights[0].length];
    const at = (i: number, j: number): Vec => [
      (i / (columns - 1) - 0.5) * size[0],
      (j / (rows - 1) - 0.5) * size[1],
      heights[j][i],
    ];
    const out: { t: number; level?: number }[] = [];
    for (let j = 0; j + 1 < rows; j++) {
      for (let i = 0; i + 1 < columns; i++) {
        const [a, b, c, e] = [at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)];
        for (const t of [...triangle(o, d, a, b, c), ...triangle(o, d, b, e, c)]) {
          const p = add(o, d, t);
          const [u, v] = [(p[0] - a[0]) / (b[0] - a[0]), (p[1] - a[1]) / (c[1] - a[1])];
          const l = (x: number, y: number) => levels![(j + y) * columns + i + x];
          const level = levels && (l(0, 0) * (1 - u) + l(1, 0) * u) * (1 - v) + (l(0, 1) * (1 - u) + l(1, 1) * u) * v;
          out.push({ t, level });
        }
      }
    }
    return out;
  }
  if (form.mesh) {
    const { vertices, triangles } = form.mesh;
    return plain(triangles.flatMap((t) => triangle(o, d, vertices[t[0]], vertices[t[1]], vertices[t[2]])));
  }
  if (form.points) {
    const { points, size } = form.points;
    // A dot is one soft disc, so it counts once.
    return points.flatMap((p, i) => {
      const [t] = ball(o, d, p, size / 2);
      return t === undefined ? [] : [{ t: t + size / 2, level: levels?.[i] }];
    });
  }
  return [];
}

/** Whether a ray passes the haze of a cloud, which this script does not model. */
const hazy = (shapes: Shape[], eye: Vec, dir: Vec) =>
  shapes.some((s) => {
    if (!s.form.cloud) return false;
    const size = s.form.cloud.size.map((v) => v * 0.65) as Vec;
    const [o, d] = [unturn(sub(eye, s.at), s.turn), unturn(dir, s.turn)];
    const scaled = (v: Vec) => v.map((x, i) => x / size[i]) as Vec;
    return ball(scaled(o), unit(scaled(d)), [0, 0, 0], 1).length > 0;
  });

type Expected = {
  /** Shape that adds the most to the pixel, or null where the shapes hide less than half. */
  key: string | null;
  distance: number;
  /** Color, where the shapes hide all behind them and none is shaded. */
  color: Vec | null;
  /** The surface in front, if it hides all behind it. */
  only: Hit | null;
  /** Too close to call. */
  open: boolean;
  /** A shape is behind the CAD here. */
  hidden: boolean;
};

function expect(all: [string, Shape][], eye: Vec, dir: Vec, scene: number): Expected {
  const hits = all
    .flatMap(([key, shape]) => {
      const local = surfaces(shape, unturn(sub(eye, shape.at), shape.turn), unturn(dir, shape.turn));
      return local.filter((h) => h.t > 0).map((h): Hit => ({ ...h, key, shape }));
    })
    .sort((a, b) => a.t - b.t);
  const front = hits.filter((h) => h.t < scene);
  let through = 1;
  let far = 0;
  const share = new Map<string, number>();
  let open = false;
  for (const h of front) {
    const w = through * h.shape.opacity;
    // A surface that touches the CAD can end up on either side of it.
    if (w > 0.05 && Math.abs(h.t - scene) < 0.01) open = true;
    share.set(h.key, Math.max(share.get(h.key) ?? 0, w));
    far += w * h.t;
    through *= 1 - h.shape.opacity;
  }
  const total = 1 - through;
  const ranked = [...share].sort((a, b) => b[1] - a[1]);
  open ||= Math.abs(total - 0.5) < 0.08 || (ranked.length > 1 && ranked[0][1] - ranked[1][1] < 0.1);
  return {
    key: total > 0.5 ? ranked[0][0] : null,
    distance: far / total,
    color: mix(front),
    only: front[0]?.shape.opacity === 1 ? front[0] : null,
    open,
    hidden: hits.some((h) => h.t > scene + 0.05 && h.shape.opacity === 1) && total < 0.5,
  };
}

/** Color of a surface before shading, or null if this script does not know its value. */
function paint({ shape, level }: Hit): Vec | null {
  if (!shape.values) return rgb(shape.color ?? "#C8C8C8");
  if (level === undefined || Number.isNaN(level)) return null;
  const ramp = (shape.values.ramp?.length ? shape.values.ramp : VIRIDIS).map(rgb);
  const x = level * (ramp.length - 1);
  const i = Math.min(Math.floor(x), ramp.length - 2);
  return add(add([0, 0, 0], ramp[i], 1 - (x - i)), ramp[i + 1], x - i);
}

function mix(front: Hit[]): Vec | null {
  let sum: Vec = [0, 0, 0];
  let through = 1;
  for (const h of front) {
    const color = paint(h);
    if (!color || h.shape.shade > 0) return null;
    sum = add(sum, color, through * h.shape.opacity);
    through *= 1 - h.shape.opacity;
    if (through === 0) return sum;
  }
  return null;
}

/** What is wrong with the color of a pixel where `hit` hides all behind it, if this script can tell. */
function wrongColor(hit: Hit, shown: Vec): string | null {
  const { shape } = hit;
  const base = paint(hit);
  if (!base) return null;
  // Shading only darkens, by 45 % of `shade` at most.
  const light = Math.min(Math.max(dot(shown, base) / dot(base, base), 1 - 0.45 * shape.shade), 1);
  const off = Math.max(...base.map((v, i) => Math.abs(v * light - shown[i])));
  return off > COLOR_SLACK ? `color ${shown} is ${off.toFixed(0)} off ${base.map((v) => Math.round(v * light))}` : null;
}

const keyed = (r: Report) => Object.entries(r.layers).flatMap(([l, { shapes }]) => shapes.map((s): [string, Shape] => [`${l}/${s.id}`, s]));
const seen = new Set<string>();
const wanted = new Set<string>();
/** Pixels with a static shape alone in them, for the snapshot. */
let certain: { pixel: [number, number]; hit: Hit }[] = [];
let camera: Camera | null = null;
let hiddenTotal = 0;
for (const view of [...views, `${views[0]}-picked`]) {
  const report = read<Report>(`${view}-layers.json`);
  const { size, camera: cam, pixels } = report.probe;
  const all = keyed(report);
  all.filter(([k, s]) => !s.form.cloud && s.opacity > 0.5 && !k.startsWith("answer/")).forEach(([k]) => wanted.add(k));
  const wrong: string[] = [];
  const count = { judged: 0, shown: 0, colors: 0, hidden: 0 };
  const alone: typeof certain = [];
  for (const p of pixels) {
    const scene = p.scene_distance ?? Infinity;
    const [x, y] = p.pixel;
    const at = (dx: number, dy: number) => expect(all, cam.eye, ray(cam, size, x + dx, y + dy), scene);
    const e = at(0, 0);
    const around = [-1, 0, 1].flatMap((i) => [-1, 0, 1].map((j) => at(i * EDGE, j * EDGE)));
    const shapes = all.map(([, s]) => s);
    if (e.open || around.some((a) => a.key !== e.key) || hazy(shapes, cam.eye, ray(cam, size, x, y))) continue;
    count.judged += 1;
    if (e.hidden) count.hidden += 1;
    const shown = p.shown && `${p.shown.layer}/${p.shown.shape}`;
    const name = `${view} (${x}, ${y})`;
    if (shown !== e.key) {
      wrong.push(`${name} shows ${shown}, not ${e.key}`);
      continue;
    }
    if (!p.shown || !shown) continue;
    count.shown += 1;
    seen.add(shown);
    const distance = length(sub(p.shown.position, cam.eye));
    const spread = Math.max(...around.map((a) => Math.abs(a.distance - e.distance)));
    if (Math.abs(distance - e.distance) > distanceSlack(e.distance) + spread) {
      wrong.push(`${name} ${shown} is ${distance.toFixed(3)} m away, not ${e.distance.toFixed(3)}`);
    }
    if (e.color && !e.only && around.every((a) => a.color)) {
      const off = Math.max(...e.color.map((v, i) => Math.abs(v - p.rgb[i])));
      const edge = Math.max(...around.flatMap((a) => a.color!.map((v, i) => Math.abs(v - e.color![i]))));
      count.colors += 1;
      if (off > COLOR_SLACK + edge) wrong.push(`${name} is ${p.rgb}, not ${e.color.map(Math.round)}`);
    }
    if (e.only && around.every((a) => a.only?.key === e.only?.key)) {
      const color = wrongColor(e.only, p.rgb);
      count.colors += 1;
      if (color) wrong.push(`${name} ${shown}: ${color}`);
      else if (!shown.startsWith("moving/")) alone.push({ pixel: p.pixel, hit: e.only });
    }
  }
  if (view === `${views[0]}-picked`) [certain, camera] = [alone, cam];
  hiddenTotal += count.hidden;
  check(count.shown >= MIN_SHOWN, `${view}: only ${count.shown} judged pixels show a shape`);
  check(
    wrong.length <= WRONG_SHARE * count.shown,
    `${view}: ${wrong.length} of ${count.judged} pixels are wrong, such as\n    ${wrong.slice(0, 6).join("\n    ")}`,
  );
  if (wrong.length > 0) console.log(`  ${wrong.slice(0, 6).join("\n  ")}`);
  const { frame_ms } = read<{ frame_ms: { p50: number; p95: number } }>(`${view}-timing.json`);
  check(frame_ms.p95 <= Number(args["frame-p95"]), `${view}: p95 frame time ${frame_ms.p95.toFixed(1)} ms`);
  console.log(
    `${view}: ${all.length} shapes, ${report.splats} splats; ${count.shown} of ${count.judged} judged pixels show a shape, ` +
      `${count.colors} colors, ${count.hidden} hidden by CAD, ${wrong.length} wrong; frame p50 ${frame_ms.p50.toFixed(1)} p95 ${frame_ms.p95.toFixed(1)} ms`,
  );
}
const unseen = [...wanted].filter((k) => !seen.has(k));
check(unseen.length === 0, `no judged pixel shows ${unseen.join(", ")}`);
check(hiddenTotal >= MIN_HIDDEN, `only ${hiddenTotal} pixels where CAD hides a shape`);

// The click: the agent got the shape and place that the ray meets, and its answer is in the picture.
const before = read<Report>(`${views[0]}-layers.json`);
const after = read<Report>(`${views[0]}-picked-layers.json`);
const lines = Deno.readTextFileSync(`${dir}/agent.jsonl`).split("\n").filter(Boolean);
check(lines.length === 1, `the agent answered ${lines.length} clicks, not 1`);
if (lines.length > 0) {
  const to: Named = JSON.parse(lines[0]).to;
  const { size, camera: cam } = before.probe;
  const [x, y] = String(args.pick).split(",").map(Number);
  const e = expect(keyed(before), cam.eye, ray(cam, size, x, y), Infinity);
  check(`${to.layer}/${to.shape}` === e.key, `the agent heard of ${to.layer}/${to.shape}, but ${e.key} was clicked`);
  const off = Math.abs(length(sub(to.position, cam.eye)) - e.distance);
  check(off <= distanceSlack(e.distance), `the clicked place is ${off.toFixed(3)} m off`);
  const [old, now] = [before, after].map((r) => r.layers[to.layer].shapes);
  check(old.some((s) => s.id === "keep out") && !now.some((s) => s.id === "keep out"), "the zone is not removed");
  check(now.find((s) => s.id === to.shape)?.color === "#7E2F8E", "the clicked shape has its old color");
  check(after.layers.answer?.shapes.length === 2, "the answer is not in the twin");
  const png = await decodePng(Deno.readFileSync(`${dir}/${views[0]}-picked.png`));
  const mark = [...png.data.subarray((y * png.w + x) * 4, (y * png.w + x) * 4 + 3)];
  const apart = Math.max(...rgb("#FFD60A").map((v, i) => Math.abs(v - mark[i])));
  check(apart <= COLOR_SLACK, `the clicked pixel is ${mark}, not the yellow of the mark`);
  console.log(`click: ${to.layer}/${to.shape}, ${(off * 1000).toFixed(0)} mm off, marked in the next picture`);
}
const cart = [before, after].map((r) => r.layers.moving.shapes[0].at);
check(length(sub(cart[0], cart[1])) > 0.01, "the cart did not move");

// A snapshot from the same camera, with and without what the document and the layers add.
async function snapshot(overlays: boolean) {
  const [width, height] = after.probe.size;
  const r = await fetch(`${args.api}/v1/snapshots`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ camera, width, height, overlays }),
  });
  if (!r.ok) throw new Error(`snapshot: ${r.status} ${await r.text()}`);
  return new Uint8Array(await r.arrayBuffer());
}
const shot = await snapshot(true);
Deno.writeFileSync(`${dir}/snapshot.png`, shot);
const [withLayers, without] = [await decodePng(shot), await decodePng(await snapshot(false))];
const matches = (img: typeof withLayers) =>
  certain.filter(({ pixel: [x, y], hit }) => {
    const i = (y * img.w + x) * 4;
    return wrongColor(hit, [...img.data.subarray(i, i + 3)] as Vec) === null;
  }).length;
const [on, off] = [matches(withLayers), matches(without)];
check(on >= 0.95 * certain.length, `the snapshot shows the shapes in ${on} of ${certain.length} pixels`);
check(off <= 0.2 * certain.length, `the snapshot without overlays has the colors of the shapes in ${off} pixels`);
console.log(`snapshot: ${on} of ${certain.length} pixels show the shapes, ${off} without overlays`);

if (errors.length > 0) {
  console.error(errors.map((e) => `FAIL ${e}`).join("\n"));
  Deno.exit(1);
}
console.log("layers check passed");
