// Checks the model API of a running dt-runtime started with --parts (record D33), the way an
// external catalog would use it, and measures walk speed.
//
//   deno run --allow-net --allow-write scripts/check-model.ts [--url http://127.0.0.1:8320]
//     [--parts 100000] [--limit 5000] [--robots 40] [--motors 200] [--out shots/model] [--free] [--wait]
//
// --free exits 1 when something already answers at --url, so a check never runs against another
// runtime. --wait only waits until /v1/model answers, then exits. Otherwise the run needs signal-gen
// writing factory signals and checks:
// - a walk of the whole twin lists every node once, containers before members, and matches the
//   summary's totals; every part sits in a group; extents hold their members' extents
// - a subsystem walk (line/0) reaches exactly what the containers lists say it should, with
//   shortest depths; a depth cut keeps the root and its direct members; a shared station
//   appears in the walks of both its containers
// - live fields: robot joints turn by the signal the walk reports for them (within
//   JOINT_TOL, MATCH_SHARE of them), parts without motion of their own follow their mount,
//   and bound motors carry a color once their temperature arrived
// - meshes: the list matches the walk's mesh names and one GLB parses with matching counts
// - a document with a new group makes a new generation and sends dt.model.changed; a walk
//   started before it finishes on its old generation; a cycle is refused with 422 and changes
//   nothing; the original document is restored
// It writes OUT/model.json (counts, timings, sizes) and OUT/page.json (the first page).

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out"],
  boolean: ["wait", "free"],
  default: { url: "http://127.0.0.1:8320", out: "shots/model", parts: 100000, limit: 5000, robots: 40, motors: 200 },
});
const base = args.url.replace(/\/$/, "");
const parts = Number(args.parts);
const limit = Number(args.limit);
// Robots and motors signal-gen writes signals for.
const robots = Number(args.robots);
const motorCount = Number(args.motors);

// Degrees a smoothed joint may trail the latest sample (0.15 s smoothing on a 10 s cycle).
const JOINT_TOL = 10;
// Share of joints that must match; the rest may be mid-swing.
const MATCH_SHARE = 0.9;
// Robots and motors sampled for the live fields.
const SAMPLE = 20;
// Extent comparisons allow for f32 rounding.
const EPS = 1e-3;
const WAIT_S = 60;

type Box = number[];
type Signal = { path: string; via: string; value: number | null };
type Node = {
  key: string;
  kind: "part" | "group";
  name: string;
  depth?: number;
  containers: string[];
  members: number;
  properties?: Record<string, unknown>;
  extent: Box | null;
  part_id?: number;
  family?: string;
  n?: number;
  mesh?: string;
  mount?: string | null;
  bounds?: Box;
  rest?: number[];
  pose?: number[];
  state?: { color: string | null; hidden: boolean };
  signals?: Signal[];
};
type Page = { generation: string; epoch: number; totals: Totals; nodes: Node[]; next: string | null };
type Totals = { nodes: number; parts: number; groups: number; triangles: number };

const failures: string[] = [];
const check = (ok: boolean, what: string) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

async function get(path: string): Promise<{ status: number; body: any; bytes: number }> {
  const r = await fetch(base + path);
  const text = await r.text();
  let body: unknown = null;
  try {
    body = JSON.parse(text);
  } catch {
    body = text;
  }
  return { status: r.status, body, bytes: text.length };
}

async function put(path: string, body: unknown) {
  const r = await fetch(base + path, { method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  const text = await r.text();
  return { status: r.status, body: text ? JSON.parse(text) : null };
}

if (args.free) {
  try {
    await fetch(base + "/v1/model").then((r) => r.body?.cancel());
    console.error(`something already serves ${base}; stop it or pick another MODEL_API`);
    Deno.exit(1);
  } catch {
    Deno.exit(0);
  }
}

if (args.wait) {
  const end = Date.now() + WAIT_S * 1000;
  for (;;) {
    try {
      if ((await get("/v1/model")).status === 200) Deno.exit(0);
    } catch {
      // not listening yet
    }
    if (Date.now() > end) {
      console.error(`no model at ${base} after ${WAIT_S}s`);
      Deno.exit(1);
    }
    await new Promise((r) => setTimeout(r, 200));
  }
}

/** Every page of a walk; each page's cursor carries the root, depth, generation, limit and fields. */
async function walk(first: string) {
  const t0 = performance.now();
  const pageMs: number[] = [];
  const nodes: Node[] = [];
  const generations = new Set<string>();
  let bytes = 0;
  let firstPage: Page | undefined;
  let totals: Totals | undefined;
  let path = first;
  for (;;) {
    const t = performance.now();
    const r = await get(path);
    pageMs.push(performance.now() - t);
    if (r.status !== 200) throw new Error(`${path}: ${r.status} ${JSON.stringify(r.body)}`);
    const p = r.body as Page;
    firstPage ??= p;
    totals ??= p.totals;
    bytes += r.bytes;
    generations.add(p.generation);
    nodes.push(...p.nodes);
    if (!p.next) break;
    path = `/v1/model/nodes?cursor=${p.next}`;
  }
  const ms = performance.now() - t0;
  pageMs.sort((a, b) => a - b);
  return { nodes, generations, bytes, pages: pageMs.length, ms, pageP50: pageMs[pageMs.length >> 1], totals: totals!, firstPage: firstPage! };
}

const inside = (a: Box, b: Box) => [0, 1, 2].every((k) => a[k] >= b[k] - EPS && a[k + 3] <= b[k + 3] + EPS);

// Wait for robot joint signals, so live fields have values.
{
  const end = Date.now() + WAIT_S * 1000;
  for (;;) {
    const r = await get("/v1/signals");
    if (r.status === 200 && (r.body as { path: string }[]).some((s) => s.path === "robot/0/j1")) break;
    if (Date.now() > end) throw new Error("no robot signals; is signal-gen running?");
    await new Promise((r) => setTimeout(r, 200));
  }
  await new Promise((r) => setTimeout(r, 500));
}

// Summary.
const summary = (await get("/v1/model")).body;
check(summary.totals.parts === parts, `summary: ${summary.totals.parts} parts, ${summary.totals.groups} groups, ${summary.edges} edges, ${summary.meshes} meshes`);
check(JSON.stringify(summary.roots) === '["hall"]' && summary.loose_parts === 0, `one root group (${summary.roots}), ${summary.loose_parts} loose parts`);
const generation: string = summary.generation;

// The whole twin.
const full = await walk(`/v1/model/nodes?limit=${limit}`);
const byKey = new Map<string, Node>();
let repeated = 0;
let lateContainers = 0;
for (const n of full.nodes) {
  for (const c of n.containers) if (!byKey.has(c)) lateContainers++;
  if (byKey.has(n.key)) repeated++;
  byKey.set(n.key, n);
}
const fullMs = full.ms;
check(
  full.nodes.length === summary.totals.nodes && repeated === 0 && full.generations.size === 1,
  `full walk: ${full.nodes.length} nodes in ${full.pages} pages, ${repeated} repeated, one generation`,
);
check(lateContainers === 0, `containers come before members (${lateContainers} late)`);
const allParts = full.nodes.filter((n) => n.kind === "part");
const orphans = allParts.filter((n) => n.containers.length === 0).length;
const unnamed = full.nodes.filter((n) => !n.name).length;
const untyped = allParts.filter((n) => typeof n.properties?.type !== "string").length;
check(orphans === 0 && unnamed === 0 && untyped === 0, `every part has a container, a name and a type (${orphans}, ${unnamed}, ${untyped} missing)`);
let outside = 0;
for (const n of full.nodes) {
  if (n.bounds && (!n.extent || !inside(n.bounds, n.extent))) outside++;
  for (const c of n.containers) {
    const e = byKey.get(c)!.extent;
    if (n.extent && (!e || !inside(n.extent, e))) outside++;
  }
}
check(outside === 0, `extents hold their members' extents (${outside} outside)`);

// Members from the containers lists, to recompute subsystems here.
const members = new Map<string, string[]>();
for (const n of full.nodes) for (const c of n.containers) (members.get(c) ?? members.set(c, []).get(c)!).push(n.key);
const reach = (root: string, depth = Infinity) => {
  const d = new Map([[root, 0]]);
  const queue = [root];
  for (let i = 0; i < queue.length; i++) {
    const u = queue[i];
    if (d.get(u)! >= depth) continue;
    for (const v of members.get(u) ?? []) {
      if (!d.has(v)) {
        d.set(v, d.get(u)! + 1);
        queue.push(v);
      }
    }
  }
  return d;
};
const sameDepths = (nodes: Node[], want: Map<string, number>) =>
  nodes.length === want.size && nodes.every((n) => want.get(n.key) === n.depth);

const sub = await walk(`/v1/model/nodes?root=line/0&limit=${limit}`);
const subWant = reach("line/0");
check(
  sameDepths(sub.nodes, subWant) && sub.totals.nodes === sub.nodes.length,
  `line/0: ${sub.nodes.length} nodes (${sub.totals.parts} parts, ${sub.totals.triangles} triangles) at their shortest depths`,
);
const cut = await walk(`/v1/model/nodes?root=line/0&depth=1&limit=${limit}`);
check(
  cut.nodes.length === 1 + byKey.get("line/0")!.members && sameDepths(cut.nodes, reach("line/0", 1)),
  `line/0 at depth 1: the root and its ${byKey.get("line/0")!.members} members`,
);
const shared = full.nodes.filter((n) => n.kind === "group" && n.containers.length > 1);
const station = shared.find((n) => n.containers.some((c) => c.startsWith("zone/")));
if (!station) {
  check(false, "a station shared by a line and a zone");
} else {
  const inBoth = [];
  for (const c of station.containers) {
    const w = await walk(`/v1/model/nodes?root=${encodeURIComponent(c)}&limit=${limit}`);
    inBoth.push(w.nodes.filter((n) => n.key === station.key).length === 1);
  }
  check(inBoth.every(Boolean), `${shared.length} shared groups; ${station.key} appears once in each of ${station.containers.join(", ")}`);
}

// Live fields. 3x4 row matrices from the flat rows the API sends.
type Rows = number[][];
const rows = (a: number[]): Rows => [a.slice(0, 4), a.slice(4, 8), a.slice(8, 12)];
const mul = (a: Rows, b: Rows): Rows =>
  a.map((r) => [0, 1, 2, 3].map((j) => r[0] * b[0][j] + r[1] * b[1][j] + r[2] * b[2][j] + (j === 3 ? r[3] : 0)));
const inv = (a: Rows): Rows => {
  const t = [0, 1, 2].map((i) => [0, 1, 2].map((j) => a[j][i]));
  return t.map((r) => [...r, -(r[0] * a[0][3] + r[1] * a[1][3] + r[2] * a[2][3])]);
};
const diff = (a: Rows, b: Rows) => Math.max(...a.flatMap((r, i) => r.map((v, j) => Math.abs(v - b[i][j]))));
const deg = (r: number) => (r * 180) / Math.PI;
const wrap = (d: number) => ((((d + 180) % 360) + 360) % 360) - 180;

const bases = allParts.filter((n) => n.family === "robotbase" && n.n! < robots).slice(0, SAMPLE);
const joints: [number, number][] = [];
let carried = 0;
let offMount = 0;
for (const b of bases) {
  const w = await walk(`/v1/model/nodes?root=${b.key}&fields=rest,pose,signals&limit=${limit}`);
  const at = new Map(w.nodes.map((n) => [n.key, n]));
  // Where a part would be if only its mount moved it.
  const follow = (n: Node): Rows => {
    const m = n.mount ? at.get(n.mount) : undefined;
    return m ? mul(mul(rows(m.pose!), inv(rows(m.rest!))), rows(n.rest!)) : rows(n.rest!);
  };
  for (const n of w.nodes) {
    const own = n.signals!.find((s) => s.via.startsWith("motion:") && /^robot\/\d+\/j\d$/.test(s.path));
    const local = mul(inv(follow(n)), rows(n.pose!));
    if (!own) {
      if (n.signals!.some((s) => s.via.startsWith("motion:"))) continue;
      carried++;
      if (diff(local, rows([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0])) > 1e-3) offMount++;
      continue;
    }
    if (own.value === null) continue;
    // j0 turns the base about Z; the other joints turn links about their Y axis.
    const angle = own.path.endsWith("/j0") ? deg(Math.atan2(local[1][0], local[0][0])) : deg(Math.atan2(-local[2][0], local[0][0]));
    joints.push([angle, own.value]);
  }
}
const good = joints.filter(([got, want]) => Math.abs(wrap(got - want)) <= JOINT_TOL).length;
check(joints.length > 0 && good >= MATCH_SHARE * joints.length, `${bases.length} robots: ${good}/${joints.length} joints within ${JOINT_TOL} deg of their signal`);
check(carried > 0 && offMount === 0, `${carried} parts without motion of their own follow their mount (${offMount} off)`);

const motors = allParts.filter((n) => n.family === "motor" && n.n! < motorCount).slice(0, SAMPLE);
let bound = 0;
let colored = 0;
for (const m of motors) {
  const r = (await get(`/v1/model/nodes?root=${m.key}&depth=0&fields=state,signals`)).body as Page;
  const n = r.nodes[0];
  if (n.signals!.some((s) => s.via.startsWith("binding:") && s.value !== null)) {
    bound++;
    if (n.state!.color) colored++;
  }
}
check(bound > 0 && colored === bound, `${colored}/${bound} motors with a temperature carry a color`);

// Meshes.
const meshList = (await get("/v1/model/meshes")).body.meshes as { name: string; vertices: number; triangles: number; parts: number }[];
const walkMeshes = new Set(allParts.map((n) => n.mesh));
const listed = new Set(meshList.filter((m) => m.parts > 0).map((m) => m.name));
check(walkMeshes.size === listed.size && [...walkMeshes].every((m) => listed.has(m!)), `${meshList.length} meshes, ${listed.size} in use, match the walk`);
const big = meshList.reduce((a, b) => (b.parts > a.parts ? b : a));
const glbResp = await fetch(`${base}/v1/model/meshes/${encodeURIComponent(big.name)}`);
const glb = new Uint8Array(await glbResp.arrayBuffer());
const dv = new DataView(glb.buffer);
const jsonLen = dv.getUint32(12, true);
const gltf = JSON.parse(new TextDecoder().decode(glb.subarray(20, 20 + jsonLen)));
const idx = gltf.accessors[gltf.meshes[0].primitives[0].indices];
check(
  new TextDecoder().decode(glb.subarray(0, 4)) === "glTF" && dv.getUint32(8, true) === glb.length &&
    gltf.accessors[0].count === big.vertices && idx.count === big.triangles * 3,
  `${big.name}: GLB of ${glb.length} bytes with ${big.vertices} vertices and ${big.triangles} triangles`,
);

// Errors.
const errs = await Promise.all(
  [["/v1/model/nodes?root=nowhere", 404, "NO_NODE"], ["/v1/model/nodes?limit=0", 422, "BAD_LIMIT"], ["/v1/model/nodes?fields=colour", 422, "BAD_FIELDS"]].map(
    async ([p, s, c]) => {
      const r = await get(p as string);
      return r.status === s && r.body?.error?.code === c;
    },
  ),
);
check(errs.every(Boolean), "unknown root, bad limit and bad field give their error codes");

// Generations: a new group mid-walk. The runtime gets its original document back even when a
// step throws, and the error still ends the run.
const original = (await get("/v1/document")).body;
const events: { type: string; data: { previous: string; generation: string } }[] = [];
const ws = new WebSocket(base.replace(/^http/, "ws") + "/v1/stream");
let changedDocument = false;
try {
  await new Promise<void>((ok, fail) => {
    ws.onopen = () => {
      ws.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.model.*"] }));
      ok();
    };
    ws.onerror = () => fail(new Error("websocket"));
  });
  ws.onmessage = (m) => {
    if (typeof m.data !== "string") return;
    const msg = JSON.parse(m.data);
    if (msg.type === "event") events.push(msg.event);
  };
  await new Promise((r) => setTimeout(r, 200));
  const first = await get(`/v1/model/nodes?limit=${limit}`);
  if (first.status !== 200) throw new Error(`first page: ${first.status} ${JSON.stringify(first.body)}`);
  const started = first.body as Page;
  const grouped = { ...original, groups: [{ id: "check/maintenance", name: "Maintenance round", contains: [{ node: "line/0" }, { family: "motor" }] }] };
  changedDocument = true;
  const putNew = await put("/v1/document", grouped);
  const until = Date.now() + 5000;
  while (!events.length && Date.now() < until) await new Promise((r) => setTimeout(r, 20));
  const changed = events.find((e) => e.type === "dt.model.changed");
  const after = (await get("/v1/model")).body;
  check(
    putNew.status === 204 && changed?.data.previous === generation && changed.data.generation === after.generation && after.generation !== generation,
    `a new group makes generation ${after.generation} and sends dt.model.changed`,
  );
  check(after.totals.groups === summary.totals.groups + 1, `the summary counts the new group (${after.totals.groups})`);
  // The rest of the walk started before the change; its pages follow the cursor alone.
  let rest = 0;
  const oldGens = new Set<string>([started.generation]);
  for (let next = started.next; next; ) {
    const r = await get(`/v1/model/nodes?cursor=${next}`);
    if (r.status !== 200) throw new Error(`old walk: ${r.status} ${JSON.stringify(r.body)}`);
    const p = r.body as Page;
    rest += p.nodes.length;
    oldGens.add(p.generation);
    next = p.next;
  }
  check(
    started.nodes.length + rest === summary.totals.nodes && oldGens.size === 1 && oldGens.has(generation),
    "the walk started before the change finishes on its generation",
  );
  const cyclic = { ...original, groups: [{ id: "a", contains: [{ node: "b" }] }, { id: "b", contains: [{ node: "a" }] }] };
  const putCycle = await put("/v1/document", cyclic);
  const still = (await get("/v1/model")).body;
  check(
    putCycle.status === 422 && putCycle.body?.error?.code === "BAD_GROUPS" && still.generation === after.generation,
    `a cycle is refused: ${putCycle.body?.error?.message}`,
  );
  const putBack = await put("/v1/document", original);
  changedDocument = putBack.status !== 204;
  const restored = (await get("/v1/model")).body;
  check(putBack.status === 204 && restored.generation === generation, "the original document brings back the original generation");
} finally {
  if (changedDocument) await put("/v1/document", original).catch((e) => console.error("could not restore the document:", e));
  ws.close();
}

// Report.
const mb = (b: number) => b / 1e6;
const report = {
  url: base,
  generation,
  totals: summary.totals,
  edges: summary.edges,
  limit,
  full_walk: {
    nodes: full.nodes.length,
    pages: full.pages,
    ms: Math.round(fullMs),
    nodes_per_s: Math.round(full.nodes.length / (fullMs / 1000)),
    page_p50_ms: Math.round(full.pageP50),
    mb: +mb(full.bytes).toFixed(2),
  },
  subsystem_walk: { root: "line/0", nodes: sub.nodes.length, ms: Math.round(sub.ms), mb: +mb(sub.bytes).toFixed(2) },
  live: { robots: bases.length, joints: joints.length, joints_matched: good, carried },
  failures,
};
Deno.mkdirSync(args.out, { recursive: true });
Deno.writeTextFileSync(`${args.out}/model.json`, JSON.stringify(report, null, 2) + "\n");
Deno.writeTextFileSync(`${args.out}/page.json`, JSON.stringify({ ...full.firstPage, nodes: full.firstPage.nodes.slice(0, 50) }, null, 2) + "\n");
console.log(
  `full walk: ${report.full_walk.nodes} nodes in ${report.full_walk.ms} ms (${report.full_walk.nodes_per_s} nodes/s, ${report.full_walk.pages} pages, p50 ${report.full_walk.page_p50_ms} ms a page, ${report.full_walk.mb} MB)`,
);
console.log(`line/0: ${report.subsystem_walk.nodes} nodes in ${report.subsystem_walk.ms} ms`);
console.log(`report: ${args.out}/model.json, first page: ${args.out}/page.json`);
if (failures.length) {
  console.log(`${failures.length} failed`);
  Deno.exit(1);
}
