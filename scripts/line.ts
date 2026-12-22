// Checks the line of a dt-runtime started with --stock, --render and documents/line.json over the
// REST API and the event stream. The runtime runs the line by itself; this script only sets its rate
// and watches.
//
//   deno run --allow-net --allow-write scripts/line.ts [--url http://127.0.0.1:8325]
//     [--out shots/line] [--line line/0] [--free] [--wait] [--look infeed|outfeed] [--viewer]
//
// --free exits 0 when nothing answers at the url; --wait returns once the physics and the renderer
// run. --look prints a dt-viewer --look value with the hood's near side in the middle, for its --pick. --viewer
// checks what dt-viewer wrote after it clicked "Stop" on the infeed's panel (shots in OUT/infeed and
// OUT/outfeed).
//
// Without them it checks that
//   1. crates come out of the infeed at the set interval and ride the belt at its speed
//   2. they leave in the outfeed after the time their way takes, and both hoods count them
//   3. what went in and did not come out is on the line
//   4. a closed infeed lets no crate in, and a reset puts every crate back into the stock
//   5. step p95 stays under STEP_P95_MS
// It writes snapshots of each stage and OUT/line.json.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "line", "look"],
  boolean: ["free", "wait", "viewer"],
  default: { url: "http://127.0.0.1:8325", out: "shots/line", line: "line/0" },
});
const base = args.url.replace(/\/$/, "");

// Seconds between crates, and the belt's speed in m/s.
const EVERY = 8;
const BELT = 0.5;
// Allowed error of the interval in s: two steps.
const EVERY_TOL = 0.04;
// Allowed error of the belt's speed over the whole way.
const SPEED_TOL = 0.02;
// Crates that have to leave before the run ends.
const LEAVE = 3;
const STEP_P95_MS = 8;
const WAIT_S = 240;
// Eyes of the views, m from the hood's origin on the belt.
const EYE = { infeed: [4.2, -3.4, 2.2], outfeed: [-4.2, -3.4, 2.2] };
const SHOT = { width: 1280, height: 720, fov_y_deg: 46 };

// deno-lint-ignore no-explicit-any
type Json = any;
type Hood = keyof typeof EYE;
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
const [infeed, outfeed] = (await Promise.all(["infeed", "outfeed"].map(parts))).map((p) => p[0]);
const hood = { infeed, outfeed };
const eye = (h: Hood) => EYE[h].map((v, k) => hood[h].rest[k] + v);
const middle = (h: Hood) => hood[h].rest.map((v, k) => v + [0, 0, 0.45][k]);
// The hood's side towards the eye, for a click: a panel opens where the click lands, and inside the
// hood its roof would be in front of the panel (record D24).
const side = (h: Hood) => hood[h].rest.map((v, k) => v + [0, -0.6, 0.45][k]);
if (args.look) {
  if (!(args.look in EYE)) throw new Error(`--look takes ${Object.keys(EYE).join(" or ")}`);
  const h = args.look as Hood;
  console.log([...eye(h), ...side(h)].map((v) => v.toFixed(3)).join(","));
  Deno.exit(0);
}
const counts = async () => {
  const s = await signals();
  return [infeed, outfeed].map((h) => s.get(`physics/${h.id}/count`) ?? -1);
};
if (args.viewer) {
  const on = (await signals()).get("infeed/on");
  const ui = JSON.parse(await Deno.readTextFile(`${args.out}/infeed/look-picked-ui.json`)) as Json[];
  const row = ui.find((p) => p.key.split("@")[0] === "infeed")?.body.find((f: Json) => f.label === "Crates in");
  check(row?.value.value > 0, "the infeed's panel shows the crates it let in", row);
  check(on === 0, `"Stop" closed the infeed`, on);
  const end = JSON.parse(await Deno.readTextFile(`${args.out}/outfeed/look-picked-ui.json`)) as Json[];
  check(end.some((p) => p.key.split("@")[0] === "outfeed"), "a click on the outfeed opens its panel", end);
  Deno.exit(failures ? 1 : 0);
}

await Deno.mkdir(args.out, { recursive: true });
async function shoot(name: string, from: number[], target: number[]) {
  const { fov_y_deg, ...size } = SHOT;
  const r = await post("/v1/snapshots", { ...size, camera: { eye: from, target, fov_y_deg } });
  await Deno.writeFile(`${args.out}/${name}.png`, new Uint8Array(await r.arrayBuffer()));
}
const moves: { way: string; data: Json }[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
await new Promise<void>((ok, fail) => {
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.flow.*"], max_rate_hz: 10 }));
    ok();
  };
  ws.onerror = (e) => fail(new Error(`websocket: ${(e as ErrorEvent).message}`));
});
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") moves.push({ way: msg.event.type.replace("dt.flow.", ""), data: msg.event.data });
};
const of = (way: string) => moves.filter((m) => m.way === way).map((m) => m.data);
const until = async (done: () => boolean, seconds: number, what: string) => {
  for (const t0 = Date.now(); !done(); await sleep(50)) {
    if (Date.now() - t0 > seconds * 1000) throw new Error(what);
  }
};

const stock = (await parts("stock")).filter((p) => p.family === "crate");
await writeSignals({ "infeed/on": 0, "infeed/every": EVERY, "belt/speed": BELT });
await (await post("/v1/physics:reset", {})).body?.cancel();
moves.length = 0;
await sleep(500);
await shoot("1-stock", [-3.6, -4.6, 2.6].map((v, k) => infeed.rest[k] + v), [-1.2, 0.3, 0].map((v, k) => infeed.rest[k] + v));
await writeSignals({ "infeed/on": 1 });
await until(() => of("in").length >= 3, 3 * EVERY + 5, "no crate came in");
await sleep(2500);
await shoot("2-infeed", eye("infeed"), middle("infeed"));
const way = outfeed.rest[0] - infeed.rest[0];
await until(() => of("out").length >= 1, way / BELT + 20, "no crate left");
await until(() => of("out").length >= LEAVE, LEAVE * EVERY + 10, "the crates stopped leaving");
await sleep(5500);
await shoot("3-outfeed", eye("outfeed"), middle("outfeed"));

const times = of("in").map((d) => d.sim_time);
const gaps = times.slice(1).map((t, k) => t - times[k]);
check(gaps.every((g) => Math.abs(g - EVERY) < EVERY_TOL), `a crate comes in every ${EVERY} s`, gaps);
const stays = of("out").map((d) => d.stay);
// The outfeed takes a crate a little before the hood's middle.
const speeds = stays.map((s) => (way - 0.1) / s);
check(
  speeds.every((v) => Math.abs(v / BELT - 1) < SPEED_TOL),
  `each rides ${way.toFixed(0)} m at the belt's ${BELT} m/s and leaves`,
  speeds,
);
await writeSignals({ "infeed/on": 0 });
await sleep(500);
const [came, left] = await counts();
check(came === of("in").length && left === of("out").length, "the hoods count what passes", [came, left]);
// Crates on the belt are those away from their place in the stock.
const now = await signals();
const away = stock.filter((c) => Math.abs((now.get(`physics/${c.id}/x`) ?? c.rest[0]) - c.rest[0]) > 0.5).length;
check(away === came - left, `${came - left} crates are on the line`, away);
await sleep(EVERY * 1000 + 1000);
check((await counts())[0] === came, "a closed infeed lets no crate in", await counts());
await (await post("/v1/physics:reset", {})).body?.cancel();
await sleep(500);
const after = await signals();
const back = stock.filter((c) => c.rest.every((v, k) => Math.abs((after.get(`physics/${c.id}/${"xyz"[k]}`) ?? v) - v) < 1e-3));
check(back.length === stock.length, "a reset puts every crate back into the stock", back.length);
check((await counts()).every((n) => n === 0), "and starts the counts at 0", await counts());

const status = await getJson("/v1/physics");
check(status.step_ms.p95 < STEP_P95_MS, `step p95 under ${STEP_P95_MS} ms`, status.step_ms);
check(status.problems.length === 0, "the document fits the scene", status.problems);
await Deno.writeTextFile(`${args.out}/line.json`, JSON.stringify({ gaps, stays, step_ms: status.step_ms }, null, 2));
// For the viewer: crates on the belt.
await writeSignals({ "infeed/on": 1 });
await sleep(2 * EVERY * 1000);
if (failures) {
  console.error(`${failures} line checks failed`);
  Deno.exit(1);
}
console.log("step times in ms:", JSON.stringify(status.step_ms));
console.log("line checks passed");
Deno.exit(0);
