// Checks the rigid-body simulation of a running dt-runtime started with --parts, --render and
// documents/physics.json (record D35), the way an external program uses it: the physics routes,
// the contact events on the event stream, the signals the runtime writes and snapshots of the
// result.
//
//   deno run --allow-net --allow-write scripts/check-physics.ts [--url http://127.0.0.1:8323]
//     [--out shots/physics] [--robot line/0/robot/0] [--storage line/0/storage] [--free] [--wait]
//
// --free exits 1 when something already answers at --url. --wait only waits until the
// simulation runs and the renderer is ready, then exits. Otherwise it checks:
// - crates settle: every dynamic body sleeps within SETTLE_S and each crate touches a pallet
// - a robot arm levelled and swung across the safety fence at 60 degrees/s, held for HOLD_MS
//   while it points at the fence: the held links stay in contact, dt.contact.begin events
//   between robot links and fence panels each have a later dt.contact.end; the
//   document's rule latches safety/fence/<part>/hit to 1 and physics/<part>/contacts goes back
//   to 0
// - an impulse that pushes the top crate of the storage rack out at 2 m/s: the crate leaves its
//   pallet and lands on the floor (a begin with the floor faster than LAND_SPEED), sleeps there,
//   and its pose signals and the model walk's live pose agree; a reset puts it back on its pallet
// - errors: an impulse on a static body (422), on a part that is no body (404), a bad body (422)
// - step time p95 under STEP_P95_MS (half the 60 Hz period)
// It writes snapshots (robot at the fence, storage before, after the fall and after the reset)
// and OUT/physics.json with the events and step times.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "robot", "storage"],
  boolean: ["wait", "free"],
  default: {
    url: "http://127.0.0.1:8323",
    out: "shots/physics",
    robot: "line/0/robot/0",
    storage: "line/0/storage",
  },
});
const base = args.url.replace(/\/$/, "");

// Every dynamic body must sleep within this after the start or a reset.
const SETTLE_S = 15;
// A crate falling from the top level (about 3 m) lands faster than this, m/s.
const LAND_SPEED = 3;
// Swing: start this many degrees before pointing at the fence, sweep to as many after.
const SWING_DEG = 70;
const SWING_DEG_PER_S = 60;
// Signal writes per second during the swing.
const WRITE_HZ = 30;
// Hold at the fence before checking contacts and taking the snapshot, ms.
const HOLD_MS = 1000;
// Step time budget: half the 16.7 ms period at 60 Hz, so the loop keeps its rate.
const STEP_P95_MS = 8;
const SHOT = { width: 1280, height: 720 };
const WAIT_S = 240;

type Event = { type: string; time: string; data: any };
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
let failures = 0;
function check(ok: boolean, what: string, detail: unknown = "") {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${ok ? "" : " " + JSON.stringify(detail)}`);
  if (!ok) failures++;
}

async function getJson(path: string): Promise<{ status: number; body: any }> {
  const r = await fetch(base + path, { signal: AbortSignal.timeout(30_000) });
  const text = await r.text();
  return { status: r.status, body: text ? JSON.parse(text) : null };
}

async function post(path: string, body: unknown): Promise<{ status: number; body: any }> {
  const r = await fetch(base + path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: typeof body === "string" ? body : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000),
  });
  const text = await r.text();
  const isJson = r.headers.get("content-type")?.includes("json");
  return { status: r.status, body: isJson && text ? JSON.parse(text) : null };
}

async function writeSignals(values: Record<string, number>) {
  const samples = Object.entries(values).map(([path, value]) => ({ path, value }));
  const r = await post("/v1/signals:write", { samples });
  if (r.status !== 204) throw new Error(`signal write answered ${r.status}`);
}

async function signal(path: string): Promise<number | null> {
  const list = (await getJson("/v1/signals")).body as { path: string; value: number | null }[];
  return list.find((s) => s.path === path)?.value ?? null;
}

async function shoot(name: string, body: Record<string, unknown>) {
  const r = await fetch(base + "/v1/snapshots", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ ...SHOT, ...body }),
    signal: AbortSignal.timeout(120_000),
  });
  const bytes = new Uint8Array(await r.arrayBuffer());
  check(r.status === 200, `snapshot ${name}`, r.status);
  if (r.status === 200) await Deno.writeFile(`${args.out}/${name}.png`, bytes);
}

async function walk(root: string, fields: string): Promise<any[]> {
  const r = await getJson(`/v1/model/nodes?root=${encodeURIComponent(root)}&fields=${fields}&limit=5000`);
  if (r.status !== 200) throw new Error(`walk ${root}: ${r.status} ${JSON.stringify(r.body)}`);
  return r.body.nodes;
}

async function waitAsleep(what: string) {
  const t0 = Date.now();
  let s: any;
  while (Date.now() - t0 < SETTLE_S * 1000) {
    s = (await getJson("/v1/physics")).body;
    if (s.bodies.awake === 0) break;
    await sleep(250);
  }
  check(s.bodies.awake === 0, `${what}: every dynamic body sleeps within ${SETTLE_S} s`, s.bodies);
}

// Columns of a 3x4 row-major transform from the model API.
const col = (r: number[], c: number) => [r[c], r[4 + c], r[8 + c]];
const dot = (a: number[], b: number[]) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a: number[], b: number[]) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const deg = (r: number) => (r * 180) / Math.PI;

// Joint angles in degrees that level a robot's links and point them along horizontal \`dir\`.
// Every link turns about the same y axis, so a link's tilt from vertical sums the bends above.
function levelArm(nodes: any[], dir: number[]): { n: number; j: number[] } {
  const base = nodes.find((x) => x.family === "robotbase");
  const links: any[] = [];
  let at = base.key;
  for (;;) {
    const next = nodes.find((x) => x.family === "robot" && x.mount === at);
    if (!next) break;
    links.push(next);
    at = next.key;
  }
  if (links.length !== 5) throw new Error(`robot has ${links.length} links`);
  const y = col(links[0].rest, 1);
  const c = cross(y, [0, 0, 1]);
  const len = Math.hypot(...c);
  const d = c.map((v) => v / len);
  const j = [0, 0, 0, 0, 0, 0];
  let above = 0;
  links.forEach((l, k) => {
    const z = col(l.rest, 2);
    const t = deg(Math.atan2(dot(z, d), z[2]));
    j[k + 1] = k === 0 ? 90 - t : -(t - above);
    above = t;
  });
  j[0] = deg(Math.atan2(cross(d, dir)[2], dot(d, dir)));
  return { n: base.n, j };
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

{
  const t0 = Date.now();
  for (;;) {
    try {
      const p = await getJson("/v1/physics");
      const s = await getJson("/v1/snapshots");
      if (p.body?.state === "off") throw new Error(`physics off: ${JSON.stringify(p.body.problems)}`);
      if (s.body?.status === "failed") throw new Error(`renderer failed: ${JSON.stringify(s.body)}`);
      if (p.body?.state === "running" && s.body?.status === "ready") break;
    } catch (e) {
      if (e instanceof Error && /off|failed/.test(e.message)) throw e;
    }
    if (Date.now() - t0 > WAIT_S * 1000) throw new Error("the runtime did not come up");
    await sleep(500);
  }
  if (args.wait) Deno.exit(0);
}
await Deno.mkdir(args.out, { recursive: true });

const events: Event[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
await new Promise<void>((ok, fail) => {
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.contact.*"], max_rate_hz: 60 }));
    ok();
  };
  ws.onerror = (e) => fail(new Error(`websocket: ${(e as ErrorEvent).message}`));
});
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") events.push(msg.event);
};
const has = (e: Event, family: string) => e.data.a.family === family || e.data.b.family === family;
const partOf = (e: Event, family: string) => (e.data.a.family === family ? e.data.a : e.data.b);

// 1. Crates settle on their pallets.
await waitAsleep("start");
const status0 = (await getJson("/v1/physics")).body;
const contacts0 = (await getJson("/v1/physics/contacts")).body.contacts as any[];
const cratePallet = contacts0.filter((c) => has({ data: c } as Event, "crate") && has({ data: c } as Event, "pallet"));
check(cratePallet.length === status0.bodies.dynamic, "each crate rests on a pallet", {
  dynamic: status0.bodies.dynamic,
  on_pallets: cratePallet.length,
});
await shoot("storage-before", { root: args.storage, fit: { yaw: -60, pitch: 20 } });

// 2. A robot arm swung across the fence.
const robot = levelArm(await walk(args.robot, "rest"), [0, -1, 0]);
const joints = (j0: number) =>
  Object.fromEntries(robot.j.map((v, k) => [`robot/${robot.n}/j${k}`, k === 0 ? j0 : v]));
await writeSignals(joints(robot.j[0] - SWING_DEG));
await sleep(2000);
const swingFrom = events.length;
const steps = Math.round(((2 * SWING_DEG) / SWING_DEG_PER_S) * WRITE_HZ);
for (let k = 0; k <= steps; k++) {
  await writeSignals(joints(robot.j[0] - SWING_DEG + (2 * SWING_DEG * k) / steps));
  if (k === Math.round(steps / 2)) {
    // Held pointing at the fence: the links crossing it stay in contact and are highlighted.
    await sleep(HOLD_MS);
    const held = ((await getJson("/v1/physics/contacts")).body.contacts as any[]).filter(
      (c) => has({ data: c } as Event, "robot") && has({ data: c } as Event, "fence"),
    );
    check(held.length > 0, "a held arm keeps touching the fence", held.length);
    const links = held.map((c) => partOf({ data: c } as Event, "robot").part_id);
    const counts = await Promise.all(links.map((p) => signal(`physics/${p}/contacts`)));
    check(counts.every((v) => (v ?? 0) >= 1), "the touching links' contact counts are at least 1", counts);
    await shoot("robot-at-fence", { root: args.robot, fit: { yaw: 180, pitch: 35 } });
  }
  await sleep(1000 / WRITE_HZ);
}
await sleep(1500);
const swing = events.slice(swingFrom).filter((e) => has(e, "fence"));
const begins = swing.filter((e) => e.type === "dt.contact.begin");
const ends = swing.filter((e) => e.type === "dt.contact.end");
check(begins.length > 0 && begins.every((e) => has(e, "robot")), "the swing begins robot-fence contacts", swing.length);
const key = (e: Event) => `${e.data.a.part_id}-${e.data.b.part_id}`;
const ended = new Set(ends.map(key));
check(begins.every((e) => ended.has(key(e))), "every robot-fence contact ends after the swing", {
  begins: begins.length,
  ends: ends.length,
});
const panels = [...new Set(begins.map((e) => partOf(e, "fence").part_id))];
const latched = await Promise.all(panels.map((p) => signal(`safety/fence/${p}/hit`)));
check(latched.every((v) => v === 1), "the rule latched each hit panel's alarm", latched);
const counts = await Promise.all(panels.map((p) => signal(`physics/${p}/contacts`)));
check(counts.every((v) => v === 0), "hit panels touch nothing after the swing", counts);
await writeSignals(joints(robot.j[0] - SWING_DEG));

// 3. The top crate pushed out of the rack falls to the floor.
const storage = await walk(args.storage, "rest");
const crates = storage.filter((x) => x.family === "crate");
const top = crates.reduce((a, b) => (a.rest[11] >= b.rest[11] ? a : b));
const onPallet = contacts0.find((c) => c.a.part_id === top.part_id || c.b.part_id === top.part_id);
const mass = (onPallet.a.part_id === top.part_id ? onPallet.a : onPallet.b).mass as number;
const fallFrom = events.length;
const push = await post("/v1/physics:impulse", { part_id: top.part_id, impulse: [0, -2 * mass, 0] });
check(push.status === 204, "impulse accepted", push);
await sleep(1000);
await waitAsleep("after the push");
const fall = events.slice(fallFrom).filter((e) => e.data.a.part_id === top.part_id || e.data.b.part_id === top.part_id);
const land = fall.find((e) => e.type === "dt.contact.begin" && has(e, "plate"));
check(!!land && land.data.speed > LAND_SPEED, `the crate lands on the floor faster than ${LAND_SPEED} m/s`, land?.data);
check(fall.some((e) => e.type === "dt.contact.end" && has(e, "pallet")), "the crate leaves its pallet");
const z = await signal(`physics/${top.part_id}/z`);
const rests = ((await getJson("/v1/physics/contacts")).body.contacts as any[])
  .filter((c) => c.a.part_id === top.part_id || c.b.part_id === top.part_id)
  .map((c) => (c.a.part_id === top.part_id ? c.b.family : c.a.family));
check(rests.length > 0 && rests.every((f) => f === "plate"), "the crate rests on the floor and nothing else", rests);
check(z !== null && z < top.rest[11] - 1, "the crate's pose signal is more than a meter below its rest", [z, top.rest[11]]);
const live = (await walk(args.storage, "pose")).find((x) => x.part_id === top.part_id);
check(Math.abs(live.pose[11] - (z ?? 0)) < 1e-3, "the model walk's live pose follows the pose signals", [live.pose[11], z]);
await shoot("storage-after-fall", { root: args.storage, fit: { yaw: -60, pitch: 20 } });

const reset = await post("/v1/physics:reset", { part_ids: [top.part_id] });
check(reset.status === 204, "reset accepted", reset);
await sleep(500);
await waitAsleep("after the reset");
const zBack = await signal(`physics/${top.part_id}/z`);
check(zBack !== null && Math.abs(zBack - top.rest[11]) < 0.01, "reset puts the crate back on its pallet", [zBack, top.rest[11]]);
await shoot("storage-after-reset", { root: args.storage, fit: { yaw: -60, pitch: 20 } });

// 4. Errors.
const fence = begins.length ? partOf(begins[0], "fence").part_id : 0;
const bolt = storage.find((x) => x.family === "bolt") ?? (await walk(args.robot, "rest")).find((x) => x.family === "bolt");
const e1 = await post("/v1/physics:impulse", { part_id: fence, impulse: [1, 0, 0] });
const e2 = await post("/v1/physics:impulse", { part_id: bolt.part_id, impulse: [1, 0, 0] });
const e3 = await post("/v1/physics:impulse", { part_id: top.part_id });
check(e1.status === 422 && e1.body.error.code === "BAD_PHYSICS", "impulse on a static body answers 422", e1);
check(e2.status === 404 && e2.body.error.code === "UNKNOWN_BODY", "impulse on a part that is no body answers 404", e2);
check(e3.status === 422, "an impulse without a vector answers 422", e3);

// 5. Step time.
const final = (await getJson("/v1/physics")).body;
check(final.step_ms.p95 < STEP_P95_MS, `step p95 under ${STEP_P95_MS} ms`, final.step_ms);
console.log(
  `${final.bodies.static + final.bodies.kinematic + final.bodies.dynamic} bodies, ${final.steps} steps, step p50 ${final.step_ms.p50.toFixed(3)} ms p95 ${final.step_ms.p95.toFixed(3)} ms max ${final.step_ms.max.toFixed(3)} ms, ${events.length} contact events`,
);
await Deno.writeTextFile(
  `${args.out}/physics.json`,
  JSON.stringify({ status: final, robot, swing, fall, events: events.length }, null, 2),
);
ws.close();
if (failures) {
  console.error(`${failures} check(s) failed`);
  Deno.exit(1);
}
console.log("physics checks passed");
