// Checks the rigid-body simulation of a running dt-runtime started with --parts, --render and
// documents/physics.json (records D35 and D37), the way an external program uses it: the physics routes,
// the contact events on the event stream, the signals the runtime writes and snapshots of the
// result.
//
//   deno run --allow-net --allow-write scripts/check-physics.ts [--url http://127.0.0.1:8323]
//     [--out shots/physics] [--robot line/0/robot/0] [--storage line/0/storage] [--free] [--wait]
//     [--look] [--viewer]
//
// --free exits 1 when something already answers at --url. --wait only waits until the
// simulation runs and the renderer is ready, then exits. --look prints a camera in front of the
// storage rack's top crate as dt-viewer's --look takes it. --viewer (needs --allow-read) checks
// what dt-viewer wrote to OUT/viewer after a click on that crate and on its panel's 400 N
// button: the panel reads the crate's weight, the push reached the simulation and the crate
// slid; it then resets the crate. Otherwise it checks:
// - crates settle: every dynamic body sleeps within SETTLE_S and each crate touches a pallet
// - a robot arm levelled and swung across the safety fence at 60 degrees/s, held for HOLD_MS
//   while it points at the fence: the held links stay in contact, dt.contact.begin events
//   between robot links and fence panels each have a later dt.contact.end; the
//   document's rule latches safety/fence/<part>/hit to 1 and physics/<part>/contacts goes back
//   to 0
// - an impulse that pushes the top crate of the storage rack out at 2 m/s: the crate leaves its
//   pallet and lands on the floor (a begin with the floor faster than LAND_SPEED), sleeps there,
//   and its pose signals and the model walk's live pose agree; a reset puts it back on its pallet
//   landing goes over the crates' force_limit: dt.force.over, a later dt.force.clear and the
//   rule's safety/crate/<part>/overload at 1
// - forces: resting crates read their weight; a push of 0.9 times the friction limit leaves the
//   crate in place, one of 1.25 times accelerates it by (push - friction) / mass; a button press
//   sent as a viewer sends it sets the push; with a spring and a wind PUT into the document the
//   crate hangs where the spring's pull balances weight and drag; a spring too stiff for the
//   step rate turns physics off with the reason; the first document is put back
// - errors: an impulse on a static body (422), on a part that is no body (404), a bad body (422)
// - step time p95 under STEP_P95_MS (half the 60 Hz period)
// It writes snapshots (robot at the fence, storage before, after the fall and after the reset)
// and OUT/physics.json with the events and step times.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "robot", "storage"],
  boolean: ["wait", "free", "look", "viewer"],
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
// Friction of the document's crates and the default of the pallets, averaged by the solver.
const FRICTION = (0.5 + 0.6) / 2;
const G = 9.81;
// Relative error allowed on contact forces, and on the acceleration fitted to polled poses.
const FORCE_TOL = 0.02;
const ACCEL_TOL = 0.1;
// Push of the slides over the friction limit, and how many are measured.
const SLIDE_PUSH = 1.25;
const SLIDES = 5;
// The slide is fitted while the crate moved less than this, before it leans over the pallet's edge, m.
const SLIDE_M = 0.2;
// The hoist: spring length (m), stiffness (N/m), damping (N s/m), wind (m/s) and area (m^2).
const HOIST = { length: 1, stiffness: 800, damping: 100, wind: 10, area: 1, lift: 0.3 };
const HANG_S = 60;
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

async function putDocument(d: unknown) {
  const r = await fetch(base + "/v1/document", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(d),
    signal: AbortSignal.timeout(60_000),
  });
  await r.body?.cancel();
  if (r.status !== 204) throw new Error(`PUT /v1/document answered ${r.status}`);
}

// Waits until the simulation reports `state` with a world younger than the last one.
async function waitState(state: string, ran: number): Promise<any> {
  for (let k = 0; k < 100; k++) {
    const s = (await getJson("/v1/physics")).body;
    if (s.state === state && (state === "off" || s.steps < ran)) return s;
    await sleep(100);
  }
  throw new Error(`physics did not turn ${state}`);
}

const within = (x: number | null | undefined, want: number, rel: number) => x != null && Math.abs(x / want - 1) <= rel;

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
async function topCrate(): Promise<any> {
  const list = (await walk(args.storage, "rest")).filter((x) => x.family === "crate");
  return list.reduce((a, b) => (a.rest[11] >= b.rest[11] ? a : b));
}
if (args.look) {
  const [x, y, z] = col((await topCrate()).rest, 3);
  console.log([x - 1.8, y - 2.4, z + 0.9, x, y, z].map((v) => v.toFixed(2)).join(","));
  Deno.exit(0);
}
if (args.viewer) {
  const top = await topCrate();
  const panel = async (shot: string) =>
    JSON.parse(await Deno.readTextFile(`${args.out}/viewer/look-${shot}-ui.json`)).find((p: any) => p.key === "crate");
  const [picked, pressed] = [await panel("picked"), await panel("pressed")];
  const reads = (panel: any, label: string) => panel?.body.find((f: any) => f.label === label)?.value.value;
  check(reads(pressed, "Push") === 400, "the panel shows the push after the button press", pressed);
  const push = await signal(`force/${top.part_id}/push`);
  check(push === 400, "the button's push reached the simulation", push);
  const y = await signal(`physics/${top.part_id}/y`);
  check(y !== null && y < top.rest[7] - 0.02, "the pushed crate slid", [y, top.rest[7]]);
  // Back on its pallet, its contact there names its mass.
  await writeSignals({ [`force/${top.part_id}/push`]: 0 });
  await post("/v1/physics:reset", {});
  await waitAsleep("after the viewer");
  const contact = ((await getJson("/v1/physics/contacts")).body.contacts as any[]).find((c) => c.b.part_id === top.part_id);
  const weight = contact.b.mass * G;
  check(within(reads(picked, "Contact force"), weight, FORCE_TOL), `the crate's panel read its weight, ${weight.toFixed(0)} N`, picked);
  Deno.exit(failures ? 1 : 0);
}
await Deno.mkdir(args.out, { recursive: true });

const events: Event[] = [];
const forceEvents: Event[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
await new Promise<void>((ok, fail) => {
  ws.onopen = () => {
    ws.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.contact.*", "dt.force.*"], max_rate_hz: 60 }));
    ok();
  };
  ws.onerror = (e) => fail(new Error(`websocket: ${(e as ErrorEvent).message}`));
});
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") (msg.event.type.startsWith("dt.force.") ? forceEvents : events).push(msg.event);
};
const has = (e: Event, family: string) => e.data.a.family === family || e.data.b.family === family;
const partOf = (e: Event, family: string) => (e.data.a.family === family ? e.data.a : e.data.b);

// Step times cover the last 600 steps of a world, and a new document starts a new one: each part of
// the run checks its own.
const stepMs: Record<string, unknown> = {};
async function timed(what: string) {
  const { step_ms } = (await getJson("/v1/physics")).body;
  stepMs[what] = step_ms;
  check(step_ms.p95 < STEP_P95_MS, `step p95 under ${STEP_P95_MS} ms over ${what}`, step_ms);
}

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
await timed("the swing");

// 3. The top crate pushed out of the rack falls to the floor.
const storage = await walk(args.storage, "rest");
const crates = storage.filter((x) => x.family === "crate");
const top = crates.reduce((a, b) => (a.rest[11] >= b.rest[11] ? a : b));
const onPallet = contacts0.find((c) => c.a.part_id === top.part_id || c.b.part_id === top.part_id);
const mass = (onPallet.a.part_id === top.part_id ? onPallet.a : onPallet.b).mass as number;
const fallFrom = events.length;
const overFrom = forceEvents.length;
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
const over = forceEvents.slice(overFrom).filter((e) => e.data.body.part_id === top.part_id);
const kinds = over.map((e) => e.type);
check(
  kinds[0] === "dt.force.over" && kinds.at(-1) === "dt.force.clear" && over[0].data.force > over[0].data.limit,
  "the landing goes over the crate's force limit and clears",
  over,
);
check((await signal(`safety/crate/${top.part_id}/overload`)) === 1, "the rule latched the crate's overload");
await shoot("storage-after-fall", { root: args.storage, fit: { yaw: -60, pitch: 20 } });

const reset = await post("/v1/physics:reset", { part_ids: [top.part_id] });
check(reset.status === 204, "reset accepted", reset);
await sleep(500);
await waitAsleep("after the reset");
const zBack = await signal(`physics/${top.part_id}/z`);
check(zBack !== null && Math.abs(zBack - top.rest[11]) < 0.01, "reset puts the crate back on its pallet", [zBack, top.rest[11]]);
await shoot("storage-after-reset", { root: args.storage, fit: { yaw: -60, pitch: 20 } });

// 4. Forces.
const weight = mass * G;
const rested = (await getJson("/v1/physics/contacts")).body.contacts as any[];
const off = rested.filter((c) => c.b.family === "crate" && !within(c.force, c.b.mass * G, FORCE_TOL));
check(off.length === 0, "every resting crate's contact force is its weight", off);
const reads = await signal(`physics/${top.part_id}/force`);
check(within(reads, weight, FORCE_TOL), "the crate's force signal is its weight", [reads, weight]);
const pushPath = `force/${top.part_id}/push`;
const yPath = `physics/${top.part_id}/y`;
const hold = FRICTION * weight;
const y0 = (await signal(yPath)) ?? top.rest[7];
await writeSignals({ [pushPath]: 0.9 * hold });
await sleep(2000);
const y1 = (await signal(yPath)) ?? top.rest[7];
check(Math.abs(y1 - y0) < 0.005, "a push under the friction limit leaves the crate in place", [y0, y1]);
// Acceleration of a slide from rest: sqrt(distance) grows by sqrt(a / 2) per second, the slope of a
// line fit. A pose carries the time it was written, up to a step late, so the median of several
// slides counts.
const mean = (v: number[]) => v.reduce((a, b) => a + b, 0) / v.length;
async function slide(): Promise<number> {
  await post("/v1/physics:reset", { part_ids: [top.part_id] });
  await waitAsleep("before a slide");
  const from = (await signal(yPath)) ?? top.rest[7];
  await writeSignals({ [pushPath]: SLIDE_PUSH * hold });
  const track: [number, number][] = [];
  for (const t0 = Date.now(); Date.now() - t0 < 5000; ) {
    const list = (await getJson("/v1/signals")).body as { path: string; value: number; time_ns: number }[];
    const s = list.find((x) => x.path === yPath);
    if (!s) continue;
    const moved = from - s.value;
    if (moved > SLIDE_M) break;
    const t = s.time_ns / 1e9;
    if (moved > 0.005 && t !== track.at(-1)?.[0]) track.push([t, moved]);
  }
  await writeSignals({ [pushPath]: 0 });
  const tm = mean(track.map((p) => p[0]));
  const rm = mean(track.map((p) => Math.sqrt(p[1])));
  const slope =
    track.reduce((a, [t, d]) => a + (t - tm) * (Math.sqrt(d) - rm), 0) / track.reduce((a, [t]) => a + (t - tm) ** 2, 0);
  return 2 * slope ** 2;
}
const accels: number[] = [];
for (let k = 0; k < SLIDES; k++) accels.push(await slide());
const accel = accels.toSorted((a, b) => a - b)[Math.floor(SLIDES / 2)];
const wantAccel = ((SLIDE_PUSH - 1) * hold) / mass;
check(
  within(accel, wantAccel, ACCEL_TOL),
  `past the limit it accelerates by (push - friction) / mass, ${wantAccel.toFixed(2)} m/s^2`,
  accels,
);
await writeSignals({ [pushPath]: 100 });
const pressButton = (node: number[]) =>
  ws.send(
    JSON.stringify({
      type: "event",
      event: {
        id: "check-0",
        source: "check",
        type: "dt.ui.button",
        time: new Date().toISOString(),
        data: { panel: "crate", node, part_id: top.part_id },
      },
    }),
  );
pressButton([2, 0]);
await sleep(300);
check((await signal(pushPath)) === 0, "the panel's 0 N button stops the push");
await post("/v1/physics:reset", { part_ids: [top.part_id] });

// The spring pulls at the center of mass: the middle of the crate's box, carried by its pose.
const box = top.extent as number[];
const arm = [0, 1, 2].map((k) => (box[k] + box[k + 3]) / 2 - top.rest[3 + 4 * k]);
const local = [0, 1, 2].map((c) => dot(col(top.rest, c), arm));
const center = (m: number[]) => [0, 1, 2].map((k) => dot(m.slice(4 * k, 4 * k + 3), local) + m[3 + 4 * k]);
const document = (await getJson("/v1/document")).body;
const withForces = (stiffness: number) => ({
  ...document,
  physics: {
    ...document.physics,
    forces: [
      {
        id: "hoist",
        select: { parts: [top.part_id] },
        spring: {
          to: { point: [...center(top.rest).slice(0, 2), { signal: "check/hook" }] },
          length: HOIST.length,
          stiffness,
          damping: HOIST.damping,
        },
      },
      {
        id: "wind",
        select: { parts: [top.part_id] },
        drag: { flow: [{ signal: "check/wind" }, 0, 0], area: HOIST.area },
      },
    ],
  },
});
await timed("the slides");
const ran = (await getJson("/v1/physics")).body.steps;
await putDocument(withForces(HOIST.stiffness));
await waitState("running", ran);
const hook = center(top.rest)[2] + HOIST.lift + HOIST.length + weight / HOIST.stiffness;
await writeSignals({ "check/hook": hook, "check/wind": HOIST.wind });
// Air of 1.2 kg/m^3 and the default drag coefficient of 1.05.
const drag = 0.5 * 1.2 * 1.05 * HOIST.area * HOIST.wind ** 2;
const pull = Math.hypot(weight, drag);
const long = HOIST.length + pull / HOIST.stiffness;
const want = [center(top.rest)[0] + (long * drag) / pull, hook - (long * weight) / pull];
let hang: number[] = [];
for (const t0 = Date.now(); Date.now() - t0 < HANG_S * 1000; await sleep(500)) {
  const [x, , z] = center((await walk(args.storage, "pose")).find((n) => n.part_id === top.part_id).pose);
  hang = [x, z];
  if ((await getJson("/v1/physics")).body.bodies.awake === 0) break;
}
check(
  hang.every((v, i) => Math.abs(v - want[i]) < 0.01),
  "a hoisted crate hangs where the spring balances weight and wind",
  { hang, want },
);
check((await signal(`physics/${top.part_id}/force`)) === 0, "nothing touches the hanging crate");
await shoot("storage-hoisted", { root: args.storage, fit: { yaw: -60, pitch: 20 } });
await timed("the hoist");
await putDocument(withForces(1e6));
const refused = await waitState("off", 0);
check(/hoist.*too stiff/.test(refused.problems.join()), "a spring too stiff for the step rate is refused", refused);
await putDocument(document);
await waitState("running", Infinity);
await waitAsleep("the first document again");

// 5. Errors.
const fence = begins.length ? partOf(begins[0], "fence").part_id : 0;
const bolt = storage.find((x) => x.family === "bolt") ?? (await walk(args.robot, "rest")).find((x) => x.family === "bolt");
const e1 = await post("/v1/physics:impulse", { part_id: fence, impulse: [1, 0, 0] });
const e2 = await post("/v1/physics:impulse", { part_id: bolt.part_id, impulse: [1, 0, 0] });
const e3 = await post("/v1/physics:impulse", { part_id: top.part_id });
check(e1.status === 422 && e1.body.error.code === "BAD_PHYSICS", "impulse on a static body answers 422", e1);
check(e2.status === 404 && e2.body.error.code === "UNKNOWN_BODY", "impulse on a part that is no body answers 404", e2);
check(e3.status === 422, "an impulse without a vector answers 422", e3);

const final = (await getJson("/v1/physics")).body;
console.log(
  `${final.bodies.static + final.bodies.kinematic + final.bodies.dynamic} bodies, ${events.length} contact events, step times in ms: ${JSON.stringify(stepMs)}`,
);
await Deno.writeTextFile(
  `${args.out}/physics.json`,
  JSON.stringify({ status: final, step_ms: stepMs, robot, swing, fall, over, accel, wantAccel, hang, want, events: events.length }, null, 2),
);
ws.close();
if (failures) {
  console.error(`${failures} check(s) failed`);
  Deno.exit(1);
}
console.log("physics checks passed");
