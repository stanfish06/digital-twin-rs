// Runs the handling cell of a dt-runtime started with --cell, --render and documents/physics.json
// (record D47) over the API, as a line controller would: it starts and stops the belt, moves the
// robot through its joint signals and switches the gripper. The runtime decides what the belt
// carries, what the gripper holds and what it drops.
//
//   deno run --allow-net --allow-write scripts/cell.ts [--url http://127.0.0.1:8324]
//     [--out shots/cell] [--line line/0] [--free] [--wait] [--look robot|belt] [--viewer] [--play]
//
// --free exits 1 when something already answers at --url. --wait only waits until the simulation
// runs and the renderer is ready. --look prints a camera with the robot's base or a roller in the
// middle, as dt-viewer's --look takes it. --viewer (needs --allow-read) checks what dt-viewer wrote
// to OUT/robot and OUT/belt after a click there and on "Let go" and "0.5 m/s". --play repeats the cycle until stopped: the small crate goes to the pallet, then the large
// one is lifted with whatever limit the robot's panel is set to. Otherwise it runs one cycle and
// checks:
// - the belt carries a crate at its speed and stops it in front of the robot
// - the gripper's load is the crate's weight, and the crate rests on the pallet afterwards
// - a crate heavier than the gripper's limit stays on the belt; with a higher limit it is lifted;
//   when the limit falls below its weight in the air, it drops
// - each hold has its dt.hold.begin and dt.hold.end with the reason
// - step time p95 under STEP_P95_MS
// It writes snapshots of each stage and OUT/cell.json, and ends with the small crate in the gripper
// for the viewer.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { armJoints, col, findArm, reachTilts } from "./robot-arm.ts";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "line", "look"],
  boolean: ["free", "wait", "viewer", "play"],
  default: { url: "http://127.0.0.1:8324", out: "shots/cell", line: "line/0" },
});
const base = args.url.replace(/\/$/, "");

// Belt speed, m/s.
const BELT = 0.5;
// Weight of the small crate, N.
const SMALL_N = 162;
// Gripper limits in N: under and over the large crate's 547 N, both over the small one's.
const LIMIT_LOW = 300;
const LIMIT_HIGH = 800;
// Joint signals written per second; the document smooths them over 0.1 s.
const WRITE_HZ = 60;
// Seconds after a move until the smoothed arm is there.
const REST_S = 0.7;
// Gap between the gripper's plates and the crate, and how far a crate is lifted, m.
const GAP = 0.01;
const LIFT = 0.3;
// Bands around a crate make its hull this much wider than its size.
const BAND = 1.02;
// Seconds of the moves.
const MOVE = { reach: 1.5, lift: 1.5, swing: 3, lower: 2.5 };
// The crate has to arrive within this, s.
const ARRIVE_S = 30;
const FORCE_TOL = 0.05;
const STEP_P95_MS = 8;
const G = 9.81;
const WAIT_S = 240;
// Eye of the snapshots and of --look, m from the robot's base: inside the fence, which would dim a
// panel behind it (record D24), with the pallet in front.
const EYE = [-5.2, -1.3, 3.4];
// What the snapshots look at, m from the base: between the pallet and the belt.
const AIM = [-0.7, 0.8, 0.7];
const SHOT = { width: 1280, height: 720, fov_y_deg: 46 };

// deno-lint-ignore no-explicit-any
type Json = any;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let failures = 0;
function check(ok: boolean, what: string, detail: unknown = "") {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${ok ? "" : " " + JSON.stringify(detail)}`);
  if (!ok) failures++;
}

async function getJson(path: string): Promise<Json> {
  const r = await fetch(base + path, { signal: AbortSignal.timeout(30_000) });
  const text = await r.text();
  if (!r.ok) throw new Error(`GET ${path} answered ${r.status}: ${text}`);
  return JSON.parse(text);
}

async function post(path: string, body: unknown): Promise<Response> {
  const r = await fetch(base + path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(120_000),
  });
  if (!r.ok) throw new Error(`POST ${path} answered ${r.status}: ${await r.text()}`);
  return r;
}

async function writeSignals(values: Record<string, number>) {
  const samples = Object.entries(values).map(([path, value]) => ({ path, value }));
  await (await post("/v1/signals:write", { samples })).body?.cancel();
}

async function signal(path: string): Promise<number | null> {
  const list = (await getJson("/v1/signals")) as { path: string; value: number | null }[];
  return list.find((s) => s.path === path)?.value ?? null;
}

async function walk(root: string): Promise<Json[]> {
  return (await getJson(`/v1/model/nodes?root=${encodeURIComponent(root)}&fields=rest&limit=5000`)).nodes;
}

if (args.free) {
  try {
    await fetch(base + "/v1/physics", { signal: AbortSignal.timeout(1000) });
    console.error(`something already answers at ${base}`);
    Deno.exit(1);
  } catch {
    Deno.exit(0);
  }
}
for (const t0 = Date.now(); ; await sleep(500)) {
  const [p, s] = await Promise.all([getJson("/v1/physics"), getJson("/v1/snapshots")]).catch(() => [null, null]);
  if (p?.state === "off") throw new Error(`physics off: ${JSON.stringify(p.problems)}`);
  if (s?.status === "failed") throw new Error(`renderer failed: ${JSON.stringify(s)}`);
  if (p?.state === "running" && s?.status === "ready") break;
  if (Date.now() - t0 > WAIT_S * 1000) throw new Error("the runtime did not come up");
}
if (args.wait) Deno.exit(0);

const arm = findArm(await walk(`${args.line}/robot/0`));
const origin = col(arm.base.rest, 3);
const near = (d: number[]) => origin.map((v, i) => v + d[i]);
if (args.look) {
  // The side of the base toward the eye, which the arm does not cover.
  let target = near([-0.18, -0.17, 0.25]);
  if (args.look === "belt") {
    // The roller nearest a point between the waiting large crate and the small one.
    const p = near([-0.7, 2.2, 0.9]);
    const away = (x: Json) => Math.hypot(...col(x.rest, 3).map((v, i) => v - p[i]));
    const rollers = (await walk(args.line)).filter((x) => x.family === "roller");
    target = col(rollers.reduce((a, b) => (away(a) <= away(b) ? a : b)).rest, 3);
  }
  console.log([...near(EYE), ...target].map((v) => v.toFixed(2)).join(","));
  Deno.exit(0);
}
const cell = await walk(`${args.line}/cell`).catch(() => {
  throw new Error(`no ${args.line}/cell in the model: start dt-runtime with --cell`);
});
const [small, large] = ["crate_400", "crate_600"].map((m) => {
  const node = cell.find((x) => x.mesh === m);
  if (!node) throw new Error(`the cell has no ${m}: ${JSON.stringify(cell.map((x) => x.mesh))}`);
  const size = Number(m.slice(6)) / 1000;
  return { id: node.part_id as number, rest: node.rest as number[], size };
});
type Crate = typeof small;
const pallet = cell.find((x) => x.family === "pallet");
const grip = (what: string) => `gripper/${arm.n}/${what}`;
const pose = (c: Crate, k: "x" | "y" | "z") => signal(`physics/${c.id}/${k}`);

// The arm: `at` is where its joint signals are.
let at: number[] | null = null;
async function moveTo(to: number[], seconds: number) {
  const from: number[] = at ?? to;
  // The short way round.
  const goal = to.map((v, k) => (k ? v : from[0] + ((((v - from[0] + 180) % 360) + 360) % 360) - 180));
  const write = (s: number) =>
    writeSignals(Object.fromEntries(goal.map((v, k) => [`robot/${arm.n}/j${k}`, from[k] + (v - from[k]) * s])));
  for (const t0 = performance.now(); ; await sleep(1000 / WRITE_HZ)) {
    const s = Math.min((performance.now() - t0) / 1000 / seconds, 1);
    // Starts and ends without a jump in speed.
    await write(s * s * s * (10 - 15 * s + 6 * s * s));
    if (s === 1) break;
  }
  at = goal;
  await sleep(REST_S * 1000);
}
const BELT_SIDE = [0, 1, 0];
const PALLET_SIDE = [-1, 0, 0];
const to = (dir: number[], r: number, z: number) => armJoints(arm, dir, reachTilts(arm, r, z));
// Tip of the gripper against the side of a crate whose middle is above the belt or the pallet.
const beltOut = small.rest[7] - arm.shoulder[1];
const touch = (c: Crate) => beltOut - (c.size * BAND) / 2 - GAP;
const top = small.rest[11];
const middle = (c: Crate) => top + c.size / 2;
const waiting = to(BELT_SIDE, beltOut - 0.7, middle(small) + LIFT);

// Runs the belt until `c` is in front of the robot.
async function bring(c: Crate) {
  await writeSignals({ "belt/speed": BELT });
  for (const t0 = Date.now(); ; await sleep(20)) {
    if (((await pose(c, "x")) ?? c.rest[3]) >= arm.shoulder[0]) break;
    if (!args.play && Date.now() - t0 > ARRIVE_S * 1000) throw new Error("the belt did not bring the crate");
  }
  await writeSignals({ "belt/speed": 0 });
  await sleep(1000);
}

async function take(c: Crate) {
  await moveTo(to(BELT_SIDE, touch(c), middle(c)), MOVE.reach);
  await writeSignals({ [grip("on")]: 1 });
  await sleep(300);
}
const lift = (c: Crate) => moveTo(to(BELT_SIDE, touch(c), middle(c) + LIFT), MOVE.lift);

async function smallToPallet() {
  await moveTo(to(PALLET_SIDE, touch(small), middle(small) + LIFT), MOVE.swing);
  // The pallet's boards end 0.122 m above its origin.
  await moveTo(to(PALLET_SIDE, touch(small), pallet.rest[11] + 0.122 + small.size / 2 + 0.005), MOVE.lower);
  await writeSignals({ [grip("on")]: 0 });
  await sleep(500);
  await moveTo(to(PALLET_SIDE, touch(small) - 0.4, middle(small)), 1);
  await moveTo(waiting, MOVE.swing);
}

async function restart() {
  await writeSignals({ "belt/speed": 0, [grip("on")]: 0 });
  await moveTo(waiting, at ? MOVE.reach : 0.1);
  await (await post("/v1/physics:reset", { part_ids: [small.id, large.id] })).body?.cancel();
  await sleep(1000);
}

if (args.play) {
  if ((await signal(grip("limit"))) === null) await writeSignals({ [grip("limit")]: LIMIT_LOW });
  console.log("playing the handling cell: click the robot's base for its gripper, a roller for the belt");
  for (;;) {
    await restart();
    await bring(small);
    await take(small);
    await lift(small);
    await smallToPallet();
    await bring(large);
    await take(large);
    await lift(large);
    if ((await signal(grip("load"))) !== 0) {
      // Out over the aisle side and back onto the belt.
      await moveTo(to([-1, 1, 0].map((v) => v / Math.SQRT2), touch(large), middle(large) + LIFT), MOVE.swing);
      await moveTo(to(BELT_SIDE, touch(large), middle(large) + LIFT), MOVE.swing);
      await moveTo(to(BELT_SIDE, touch(large), middle(large) + 0.005), MOVE.lift);
    }
    await writeSignals({ [grip("on")]: 0 });
    await moveTo(waiting, MOVE.reach);
    await writeSignals({ "belt/speed": BELT });
    await sleep(4000);
  }
}

if (args.viewer) {
  // A panel as dt-viewer drew it, and the value of its row `label`.
  const reads = async (dir: string, shot: string, panel: string, label: string) => {
    const ui = JSON.parse(await Deno.readTextFile(`${args.out}/${dir}/look-${shot}-ui.json`)) as Json[];
    const row = ui.find((p) => p.key.split("@")[0] === panel)?.body.find((f: Json) => f.label === label);
    return row?.value.value ?? null;
  };
  const load = await reads("robot", "picked", "gripper", "Gripper load");
  check(Math.abs(load / SMALL_N - 1) < FORCE_TOL, "the robot's panel reads the crate's weight", load);
  const left = [await signal(grip("on")), await signal(grip("load"))];
  check(left.every((v) => v === 0), `"Let go" opened the gripper`, left);
  const shown = await reads("belt", "pressed", "belt", "Speed");
  const set = await signal("belt/speed");
  check(shown === BELT && set === BELT, `"0.5 m/s" started the belt`, [shown, set]);
  Deno.exit(failures ? 1 : 0);
}
await Deno.mkdir(args.out, { recursive: true });
async function shoot(name: string) {
  const { fov_y_deg, ...size } = SHOT;
  const r = await post("/v1/snapshots", { ...size, camera: { eye: near(EYE), target: near(AIM), fov_y_deg } });
  await Deno.writeFile(`${args.out}/${name}.png`, new Uint8Array(await r.arrayBuffer()));
}
const holds: { type: string; data: Json }[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
await new Promise<void>((ok, fail) => {
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.hold.*"], max_rate_hz: 60 }));
    ok();
  };
  ws.onerror = (e) => fail(new Error(`websocket: ${(e as ErrorEvent).message}`));
});
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") holds.push(msg.event);
};
const seen = (from: number) =>
  holds.slice(from).map((e) => [e.type, e.data.body.part_id, e.data.reason ?? ""].join(" "));
const same = (a: string[], b: string[]) => JSON.stringify(a) === JSON.stringify(b);

await restart();
await writeSignals({ "belt/speed": BELT, [grip("limit")]: LIMIT_LOW });
await sleep(1000);
const track = async () => {
  const list = (await getJson("/v1/signals")) as { path: string; value: number; time_ns: number }[];
  const s = list.find((x) => x.path === `physics/${small.id}/x`)!;
  return [s.time_ns / 1e9, s.value];
};
const a = await track();
await sleep(2000);
const b = await track();
const speed = (b[1] - a[1]) / (b[0] - a[0]);
check(Math.abs(speed / BELT - 1) < 0.03, `the belt carries the crate at ${BELT} m/s`, speed);
await shoot("1-belt");
await bring(small);
const stop = (await pose(small, "x"))!;
check(Math.abs(stop - arm.shoulder[0]) < 0.1, "it stops in front of the robot", [stop, arm.shoulder[0]]);

await take(small);
await lift(small);
const contacts = async () => (await getJson("/v1/physics/contacts")).contacts as Json[];
const load = await signal(grip("load"));
await shoot("2-lifted");
await smallToPallet();
const on = (await contacts()).find((c) => [c.a, c.b].every((x) => [small.id, pallet.part_id].includes(x.part_id)));
const mass = [on?.a, on?.b].find((x) => x?.part_id === small.id)?.mass ?? 0;
check(Math.abs((on?.force ?? 0) / (mass * G) - 1) < FORCE_TOL, "the crate rests on the pallet with its weight", on);
check(Math.abs((load ?? 0) / (mass * G) - 1) < FORCE_TOL, `the gripper carried its weight, ${(mass * G).toFixed(0)} N`, load);
check((await signal(grip("load"))) === 0, "the empty gripper carries nothing");
check(
  same(seen(0), [`dt.hold.begin ${small.id} `, `dt.hold.end ${small.id} release`]),
  "the hold began and ended with a release",
  seen(0),
);
await shoot("3-on-pallet");

await bring(large);
let from = holds.length;
await take(large);
await lift(large);
const lost = [`dt.hold.begin ${large.id} `, `dt.hold.end ${large.id} over`];
check(same(seen(from), lost), `a limit of ${LIMIT_LOW} N loses the large crate`, seen(from));
check(Math.abs(((await pose(large, "z")) ?? 0) - top) < 0.02, "it stays on the belt", await pose(large, "z"));
await shoot("4-too-heavy");
await writeSignals({ [grip("on")]: 0, [grip("limit")]: LIMIT_HIGH });
from = holds.length;
await take(large);
await lift(large);
const high = (await pose(large, "z")) ?? 0;
check(high > top + LIFT - 0.03, `with ${LIMIT_HIGH} N it is lifted`, [high, top]);
await moveTo(to([-1, 1, 0].map((v) => v / Math.SQRT2), touch(large), middle(large) + LIFT), MOVE.swing);
await shoot("5-carried");
await writeSignals({ [grip("limit")]: LIMIT_LOW });
await sleep(3000);
check(same(seen(from), lost), "it drops once the limit is below its weight", seen(from));
const low = (await pose(large, "z")) ?? top;
check(low < top - 0.3, "it fell to the floor", [low, top]);
await shoot("6-dropped");
const { step_ms } = await getJson("/v1/physics");
check(step_ms.p95 < STEP_P95_MS, `step p95 under ${STEP_P95_MS} ms`, step_ms);
console.log(`step times in ms: ${JSON.stringify(step_ms)}`);
await Deno.writeTextFile(`${args.out}/cell.json`, JSON.stringify({ speed, load, step_ms, holds }, null, 2));
ws.close();
await restart();
await bring(small);
await take(small);
await lift(small);
if (failures) {
  console.error(`${failures} check(s) failed`);
  Deno.exit(1);
}
console.log("cell checks passed");
