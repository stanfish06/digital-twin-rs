// Checks the line of a dt-runtime started with --stock, --render and documents/line.json over the
// REST API and the event stream. The line's stations run it by themselves; this script sets its
// rate, breaks the press down and watches.
//
//   deno run --allow-net --allow-write scripts/line.ts [--url http://127.0.0.1:8325]
//     [--out shots/line] [--line line/0] [--free] [--wait] [--look infeed|robot] [--viewer]
//     [--poses]
//
// --free exits 0 when nothing answers at the url; --wait returns once the physics and the renderer
// run. --look prints a dt-viewer --look value with the hood's or the robot's near side in the
// middle, for its --pick. --viewer checks what dt-viewer wrote after it clicked "Stop" on the panels
// of the infeed and of robot 1 (shots in OUT/infeed and OUT/robot). --poses prints the robots'
// `poses` for the document.
//
// Without them it checks that
//   1. crates come out of the infeed at the set interval
//   2. the press flattens each one, a robot puts it in its bin and it leaves there
//   3. a second robot, switched on, takes crates to its own bin
//   4. the press breaks down, stands for its repair and goes on, and its totals say so
//   5. the hood and the bins count what passes, and the difference is on the line
//   6. step p95 stays under STEP_P95_MS
//   7. the conveyor's speed stops every belt, and a reset puts every crate back into the stock
// It writes snapshots of each stage and OUT/line.json.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { armJoints, findArm, reachTilts } from "./robot-arm.ts";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "line", "look"],
  boolean: ["free", "wait", "viewer", "poses"],
  default: { url: "http://127.0.0.1:8325", out: "shots/line", line: "line/0" },
});
const base = args.url.replace(/\/$/, "");

// Seconds between crates: slow enough that no belt backs up to the infeed.
const EVERY = 9;
// Allowed error of the interval in s: two steps.
const EVERY_TOL = 0.04;
// Crates that have to leave from each bin before the run goes on.
const LEAVE = 2;
// Busy seconds between the press's breakdowns and the length of a repair, on average, once the
// script turns them on, and the longest it waits for one.
const [MTBF, REPAIR, BREAK_S] = [5, 4, 150];
const STEP_P95_MS = 8;
const WAIT_S = 240;
// Eye and target of the views, m from the origin of the hood (on the belt), of the press's ram and of
// the base of robot 1. The viewer clicks the target, on a side towards the eye: a panel opens where
// the click lands, and inside the hood its roof would be in front of the panel (record D24).
const VIEW = {
  infeed: { eye: [4.2, -3.4, 2.2], target: [0, -0.6, 0.45] },
  press: { eye: [-2.6, -3.2, 1.2], target: [0, 0, -0.5] },
  robot: { eye: [2.8, -1.4, 1.9], target: [0.15, -0.08, 0.25] },
};
// Robots of the line that move crates to a bin, and for their `--poses`: the crate's size before and
// its height after the press, how much wider its bulge makes it, the gap to the gripper and the
// height it is lifted, m.
const ROBOTS = [1, 2];
const [SIZE, PRESSED, BAND, GAP, LIFT] = [0.4, 0.3, 1.02, 0.01, 0.45];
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

async function signals(): Promise<Map<string, number>> {
  const list = (await getJson("/v1/signals")) as { path: string; value: number }[];
  return new Map(list.map((s) => [s.path, s.value]));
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

async function parts(station: string): Promise<{ id: number; family: string; rest: number[] }[]> {
  const root = encodeURIComponent(`${args.line}/${station}`);
  const { nodes } = await getJson(`/v1/model/nodes?root=${root}&fields=rest&limit=5000`).catch(() => {
    throw new Error(`no ${args.line}/${station} in the model: start dt-runtime with --stock`);
  });
  return (nodes as Json[])
    .filter((n) => n.part_id !== undefined)
    .map((n) => ({ id: n.part_id, family: n.family, rest: [3, 7, 11].map((k) => n.rest[k]) }));
}
const one = async (station: string, family: string) => (await parts(station)).find((p) => p.family === family)!;
const infeed = await one("infeed", "infeed");
const at = { infeed, press: await one("press", "ram"), robot: await one("robot/1", "robotbase") };
type View = keyof typeof VIEW;
const look = (v: View) => [VIEW[v].eye, VIEW[v].target].map((d) => d.map((x, k) => at[v].rest[k] + x));
if (args.look) {
  if (!(args.look in VIEW)) throw new Error(`--look takes ${Object.keys(VIEW).join(" or ")}`);
  console.log(look(args.look as View).flat().map((v) => v.toFixed(3)).join(","));
  Deno.exit(0);
}
if (args.poses) {
  const walk = async (r: number) =>
    (await getJson(`/v1/model/nodes?root=${encodeURIComponent(`${args.line}/robot/${r}`)}&fields=rest&limit=5000`)).nodes;
  const poses: Record<string, Record<string, number>> = {};
  for (const r of ROBOTS) {
    const arm = findArm(await walk(r));
    const bin = (await parts(`bin/${r}`))[0].rest;
    const belt = infeed.rest[2];
    // Tip of the gripper against the side of a crate in the middle of the belt or the bin.
    const touch = infeed.rest[1] - arm.shoulder[1] - (SIZE * BAND) / 2 - GAP;
    const [out, side] = [[0, 1, 0], [-1, 0, 0]];
    // The pallet's boards end 0.122 m above its origin.
    const on = bin[2] + 0.122 + PRESSED / 2 + 0.005;
    const ways: Record<string, [number[], number, number]> = {
      home: [out, touch - 0.5, belt + PRESSED / 2 + LIFT],
      pick: [out, touch, belt + PRESSED / 2],
      lift: [out, touch, belt + PRESSED / 2 + LIFT],
      over: [side, touch, belt + PRESSED / 2 + LIFT],
      place: [side, touch, on],
      back: [side, touch - 0.4, on + 0.2],
    };
    let turned = 0;
    for (const [name, [dir, reach, z]] of Object.entries(ways)) {
      const j = armJoints(arm, dir, reachTilts(arm, reach, z));
      // The base turns the short way from the pose before.
      j[0] = turned + ((((j[0] - turned + 180) % 360) + 360) % 360) - 180;
      turned = j[0];
      poses[`robot-${r}/${name}`] = Object.fromEntries(j.map((v, k) => [`robot/${arm.n}/j${k}`, Math.round(v * 1000) / 1000]));
    }
  }
  console.log(JSON.stringify(poses, null, 2));
  Deno.exit(0);
}
const bins = await Promise.all(ROBOTS.map(async (r) => (await one(`bin/${r}`, "pallet")).id));
if (args.viewer) {
  const now = await signals();
  for (const [panel, label, signal] of [["infeed", "Crates in", "infeed/on"], ["robot", "Crates moved", "robot/1/on"]]) {
    const ui = JSON.parse(await Deno.readTextFile(`${args.out}/${panel}/look-picked-ui.json`)) as Json[];
    const row = ui.find((p) => p.key.split("@")[0] === panel)?.body.find((f: Json) => f.label === label);
    check(row?.value.value > 0, `the ${panel}'s panel shows "${label}"`, row);
    check(now.get(signal) === 0, `its "Stop" sets ${signal} to 0`, now.get(signal));
  }
  Deno.exit(failures ? 1 : 0);
}

await Deno.mkdir(args.out, { recursive: true });
async function shoot(name: string, from: number[], target: number[]) {
  const { fov_y_deg, ...size } = SHOT;
  const r = await post("/v1/snapshots", { ...size, camera: { eye: from, target, fov_y_deg } });
  await Deno.writeFile(`${args.out}/${name}.png`, new Uint8Array(await r.arrayBuffer()));
}
const seen: { type: string; data: Json }[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
await new Promise<void>((ok, fail) => {
  ws.onopen = () => {
    const events = ["dt.flow.*", "dt.shape.*", "dt.station.*"];
    ws.send(JSON.stringify({ type: "hello", role: "monitor", events, max_rate_hz: 10 }));
    ok();
  };
  ws.onerror = (e) => fail(new Error(`websocket: ${(e as ErrorEvent).message}`));
});
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") seen.push({ type: msg.event.type, data: msg.event.data });
};
const of = (type: string) => seen.filter((e) => e.type === type).map((e) => e.data);
const outOf = (bin: number) => of("dt.flow.out").filter((d) => d.at.part_id === bin);
const until = async (done: () => boolean, seconds: number, what: string) => {
  for (const t0 = Date.now(); !done(); await sleep(50)) {
    if (Date.now() - t0 > seconds * 1000) throw new Error(what);
  }
};
const reset = async () => await (await post("/v1/physics:reset", {})).body?.cancel();
const view = (name: string, v: View) => shoot(name, ...(look(v) as [number[], number[]]));
const from = (d: number[]) => d.map((v, k) => infeed.rest[k] + v);

const stock = (await parts("stock")).filter((p) => p.family === "crate");
await writeSignals({ "infeed/on": 0, "infeed/every": EVERY, "press/0/mtbf": 0, "robot/mtbf": 0, "robot/2/on": 0 });
await reset();
await sleep(500);
seen.length = 0;
await shoot("1-stock", from([-3.6, -4.6, 2.6]), from([-1.2, 0.3, 0]));
await writeSignals({ "infeed/on": 1 });
await until(() => of("dt.flow.in").length >= 3, 3 * EVERY + 5, "no crate came in");
await until(() => of("dt.shape.change").length >= 1, 60, "the press flattened nothing");
await view("2-press", "press");
await until(() => outOf(bins[0]).length >= LEAVE, 120, "robot 1 filled no bin");
check(outOf(bins[1]).length === 0, "robot 2 is off and moves nothing", outOf(bins[1]));
await view("3-robot", "robot");
await writeSignals({ "robot/2/on": 1, "infeed/every": EVERY / 2 });
const slow = of("dt.flow.in").length;
await until(() => outOf(bins[1]).length >= LEAVE, 180, "robot 2 filled no bin");
check(true, "robot 2, switched on, takes crates to its own bin");
const times = of("dt.flow.in").slice(0, slow).map((d) => d.sim_time);
const gaps = times.slice(1).map((t, k) => t - times[k]);
check(gaps.every((g) => Math.abs(g - EVERY) < EVERY_TOL), `a crate comes in every ${EVERY} s`, gaps);
const pressed = new Set(of("dt.shape.change").map((d) => d.body.part_id));
const whole = of("dt.flow.out").filter((d) => !pressed.has(d.body.part_id));
check(whole.length === 0, "each crate that left was pressed", whole);

await writeSignals({ "press/0/mtbf": MTBF, "press/0/repair": REPAIR });
const ups = () => of("dt.station.up").filter((d) => d.station === "press");
await until(() => ups().length >= 1, BREAK_S, "the press broke down and came back never");
await writeSignals({ "press/0/mtbf": 0 });
const down = of("dt.station.down").find((d) => d.station === "press");
const stood = ups()[0].sim_time - down.sim_time;
check(Math.abs(stood - down.repair) < EVERY_TOL, `the press broke down and stood for its repair, ${stood.toFixed(1)} s`, down);
const cycles = async () => (await signals()).get("station/press/cycles") ?? 0;
const before = await cycles();
await sleep(20_000);
check((await cycles()) > before, "and then went on", before);

const status = await getJson("/v1/physics");
check(status.step_ms.p95 < STEP_P95_MS, `step p95 under ${STEP_P95_MS} ms on the running line`, status.step_ms);
check(status.problems.length === 0, "the document fits the scene", status.problems);

await writeSignals({ "infeed/on": 0, "belt/speed": 0 });
await sleep(1000);
const belts = [...(await signals())].filter(([p]) => p.startsWith("belt/"));
check(belts.every(([, v]) => v === 0), "the conveyor's speed stops every belt", belts);
// The robots finish what they hold.
await sleep(12_000);
const count = async (id: number) => (await signals()).get(`physics/${id}/count`) ?? -1;
const [came, ...left] = await Promise.all([infeed.id, ...bins].map(count));
const outs = left.reduce((a, b) => a + b, 0);
check(came === of("dt.flow.in").length && outs === of("dt.flow.out").length, "the hood and the bins count what passes", [came, left]);
// Crates on the line are those away from their place in the stock.
const now = await signals();
const away = stock.filter((c) => Math.abs((now.get(`physics/${c.id}/x`) ?? c.rest[0]) - c.rest[0]) > 0.5).length;
check(away === came - outs, `${came - outs} crates are on the line`, away);
await reset();
await sleep(500);
const after = await signals();
const back = stock.filter((c) => c.rest.every((v, k) => Math.abs((after.get(`physics/${c.id}/${"xyz"[k]}`) ?? v) - v) < 1e-3));
check(back.length === stock.length, "a reset puts every crate back into the stock", back.length);
const zero = await Promise.all([count(infeed.id), count(bins[0]), cycles()]);
check(zero.every((n) => n === 0), "and starts the counts at 0", zero);

await Deno.writeTextFile(`${args.out}/line.json`, JSON.stringify({ gaps, stood, step_ms: status.step_ms }, null, 2));
// For the viewer: a line that runs, with crates moved by robot 1.
await writeSignals({ "belt/speed": 0.5, "infeed/every": 5, "infeed/on": 1, "robot/2/on": 0 });
seen.length = 0;
await until(() => outOf(bins[0]).length >= 1, 120, "the line did not start again");
if (failures) {
  console.error(`${failures} line checks failed`);
  Deno.exit(1);
}
console.log("step times in ms:", JSON.stringify(status.step_ms));
console.log("line checks passed");
Deno.exit(0);
