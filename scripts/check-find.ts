// Checks the agent endpoints of a running dt-runtime started with --parts (record D43) and
// measures what a call costs in time and characters.
//
//   deno run --allow-net --allow-write scripts/check-find.ts [--url http://127.0.0.1:8324]
//     [--motors 200] [--cabinets 120] [--out shots/find]
//
// The script writes fixed signal values itself, so every answer has one right value. It computes
// that value from a full walk of /v1/model/nodes and compares:
// - filters by family, place, words, signal limits, marks and distance return the same nodes, in
//   the same order where the order is defined
// - distances and headings of model:read match the boxes of the walk
// - trends hold the first, smallest and largest value written
// - the overview counts parts, groups, families and alarms as the walk does, in at most
//   OVERVIEW_CHARS characters
// - /mcp answers a tool call with the same text as the HTTP route, and ships its skill
// It writes OUT/find.json (timings and sizes) and OUT/overview.txt.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out"],
  default: { url: "http://127.0.0.1:8324", out: "shots/find", motors: 200, cabinets: 120 },
});
const base = args.url.replace(/\/$/, "");
const motorCount = Number(args.motors);
const cabinetCount = Number(args.cabinets);

// An agent reads the overview first; about 2000 tokens at 3 characters each.
const OVERVIEW_CHARS = 6000;
// Slowest accepted median of any search.
const FIND_P50_MS = 250;
// Timed repeats of each search.
const REPEATS = 15;
const LIMIT = 200;
// Distances come from f32 boxes.
const EPS = 1e-2;
const WALK_PAGE = 20000;

type Signal = { path: string; value: number | null };
type Node = {
  key: string;
  kind: "part" | "group";
  name: string;
  containers: string[];
  family?: string;
  n?: number;
  bounds?: number[];
  extent: number[] | null;
  state?: { highlight: boolean; outline: string | null };
  signals?: Signal[];
};
type Found = { total: number; note?: string; nodes: { key: string; distance_m?: number; signal?: [string, number] }[] };

const failures: string[] = [];
const check = (ok: boolean, what: string) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

async function post(path: string, body: unknown, accept = "application/json") {
  const r = await fetch(base + path, { method: "POST", headers: { "content-type": "application/json", accept }, body: JSON.stringify(body) });
  const text = await r.text();
  if (!r.ok) throw new Error(`${path} ${JSON.stringify(body)}: ${r.status} ${text}`);
  return text;
}

// Fixed signals: temperatures spread over 25 to 95 with all values different, every eighth
// cabinet in alarm, and a rise from 30 on motor 0.
const temp = (n: number) => 25 + ((n * 37) % motorCount) * (70 / motorCount);
const now = Date.now() * 1e6;
const samples: { path: string; value: number; time_ns?: number }[] = [
  { path: "line/motor/0/temp", value: 30, time_ns: now - 40e9 },
  { path: "line/motor/0/temp", value: 99, time_ns: now - 20e9 },
];
for (let n = 0; n < motorCount; n++) samples.push({ path: `line/motor/${n}/temp`, value: temp(n) });
for (let n = 0; n < cabinetCount; n++) samples.push({ path: `line/cabinet/${n}/alarm`, value: n % 8 === 0 ? 1 : 0 });
await post("/v1/signals:write", { samples });

// The walk that the answers are compared with.
const t0 = performance.now();
const nodes: Node[] = [];
let walkChars = 0;
for (let path: string | null = `/v1/model/nodes?fields=state,signals&limit=${WALK_PAGE}`; path; ) {
  const r = await fetch(base + path);
  const text = await r.text();
  if (!r.ok) throw new Error(`${path}: ${r.status} ${text}`);
  walkChars += text.length;
  const p = JSON.parse(text);
  nodes.push(...p.nodes);
  path = p.next ? `/v1/model/nodes?cursor=${p.next}` : null;
}
const walkMs = performance.now() - t0;
const byKey = new Map(nodes.map((n) => [n.key, n]));
const parts = nodes.filter((n) => n.kind === "part");
const members = new Map<string, string[]>();
for (const n of nodes) for (const c of n.containers) (members.get(c) ?? members.set(c, []).get(c)!).push(n.key);
const below = (root: string) => {
  const seen = new Set<string>();
  const queue = [root];
  for (const u of queue) {
    for (const v of members.get(u) ?? []) {
      if (!seen.has(v)) {
        seen.add(v);
        queue.push(v);
      }
    }
  }
  return seen;
};
const box = (n: Node) => (n.bounds ?? n.extent)!;
const gap = (a: number[], b: number[]) => Math.hypot(...[0, 1, 2].map((k) => Math.max(b[k] - a[k + 3], a[k] - b[k + 3], 0)));
const center = (b: number[]) => [0, 1, 2].map((k) => (b[k] + b[k + 3]) / 2);
const tempOf = (n: Node) => n.signals?.find((s) => /^line\/motor\/\d+\/temp$/.test(s.path))?.value ?? null;
const marked = (n: Node) => n.state!.highlight || (n.state!.outline !== null && !n.state!.outline.endsWith("00"));

const timings: Record<string, { p50_ms: number; max_ms: number; chars: number }> = {};
async function find(name: string, q: Record<string, unknown>): Promise<Found> {
  const body = { limit: LIMIT, ...q };
  const ms: number[] = [];
  let chars = 0;
  for (let i = 0; i < REPEATS; i++) {
    const t = performance.now();
    chars = (await post("/v1/model:find", body, "text/plain")).length;
    ms.push(performance.now() - t);
  }
  ms.sort((a, b) => a - b);
  timings[name] = { p50_ms: ms[REPEATS >> 1], max_ms: ms[REPEATS - 1], chars };
  return JSON.parse(await post("/v1/model:find", body));
}
const sameSet = (f: Found, want: Node[]) => {
  const keys = new Set(want.map((n) => n.key));
  const got = new Set(f.nodes.map((n) => n.key));
  return f.total === want.length && f.nodes.length === got.size && got.size === Math.min(LIMIT, want.length) && [...got].every((k) => keys.has(k));
};

const motors = parts.filter((n) => n.family === "motor");
const line = below("line/0");
{
  const f = await find("family under line/0", { family: "motor", under: "line/0" });
  const want = motors.filter((n) => line.has(n.key));
  check(want.length > 0 && sameSet(f, want), `family and place: ${f.total} motors under line/0`);
}
{
  const n = motors[Math.min(7, motors.length - 1)].n!;
  const f = await find("words", { text: `motor ${n}`, kind: "part", limit: 5 });
  const hit = byKey.get(f.nodes[0]?.key);
  check(hit?.family === "motor" && hit.n === n, `words: "motor ${n}" finds ${hit?.key} first of ${f.total}`);
}
{
  const f = await find("robot group by words", { text: "line 1 robot 0", kind: "group", limit: 5 });
  check(f.nodes[0]?.key === "line/1/robot/0", `words: "line 1 robot 0" finds ${f.nodes[0]?.key} first of ${f.total}`);
}
{
  const f = await find("signal above 80", { family: "motor", signal: { path: "temp", above: 80 }, sort: "highest" });
  const want = motors.filter((n) => (tempOf(n) ?? 0) > 80).sort((a, b) => tempOf(b)! - tempOf(a)!);
  const ordered = f.nodes.every((n, i) => n.key === want[i].key && n.signal![1] === tempOf(want[i]));
  check(want.length > 0 && sameSet(f, want) && ordered, `signal: ${f.total} motors above 80, hottest ${f.nodes[0]?.signal?.[1]}`);
}
{
  const f = await find("marked", { marked: true });
  const want = parts.filter(marked);
  check(want.length > 0 && sameSet(f, want), `marked: ${f.total} parts`);
}
const robot = byKey.get("line/0/robot/0")!;
{
  const own = below(robot.key);
  const holds = new Set([robot.key]);
  for (const k of holds) for (const c of byKey.get(k)!.containers) holds.add(c);
  const want = parts
    .filter((n) => !own.has(n.key) && !holds.has(n.key))
    .map((n) => ({ n, d: gap(box(robot), box(n)) }))
    .filter((x) => x.d <= 5);
  const f = await find("within 5 m of a robot", { kind: "part", near: robot.key, within_m: 5 });
  const dist = new Map(want.map((x) => [x.n.key, x.d]));
  // The answer holds the nearest parts, each once: none that it leaves out is nearer than its last.
  const got = new Set(f.nodes.map((n) => n.key));
  const last = f.nodes.at(-1)?.distance_m ?? 0;
  const complete = f.nodes.length === Math.min(LIMIT, f.total) && got.size === f.nodes.length && want.every((x) => got.has(x.n.key) || x.d >= last - EPS);
  const right = complete && f.nodes.every((n, i) => Math.abs((dist.get(n.key) ?? 5) - n.distance_m!) < EPS && (i === 0 || n.distance_m! >= f.nodes[i - 1].distance_m!));
  // Parts on the 5 m line can fall on either side in f32 and f64.
  check(want.length > 0 && Math.abs(f.total - want.length) <= 1 && right, `near: ${f.total} parts within 5 m of ${robot.key}, nearest first`);
}
{
  const f = await find("nothing", { family: "motor", signal: { path: "temp", above: 500 } });
  const all = motors.map(tempOf).filter((v): v is number => v !== null);
  check(f.total === 0 && f.note!.includes(`to ${Number(Math.max(...all).toFixed(2))}`), `nothing found: "${f.note}"`);
}

// Descriptions.
{
  const target = motors.find((n) => n.n === 0)!;
  const r = JSON.parse(await post("/v1/model:read", { keys: [target.key], relative_to: robot.key, window_s: 60 })).nodes[0];
  const [a, b] = [center(box(robot)), center(box(target))];
  const heading = ((Math.atan2(b[1] - a[1], b[0] - a[0]) * 180) / Math.PI + 360) % 360;
  check(
    Math.abs(r.relation.distance_m - gap(box(robot), box(target))) < EPS && Math.abs(r.relation.heading_deg - heading) < 0.1,
    `relation: ${r.relation.distance_m.toFixed(2)} m at ${r.relation.heading_deg.toFixed(1)} deg from ${robot.key}`,
  );
  const s = r.signals.find((x: Signal) => x.path === "line/motor/0/temp");
  check(s.trend.first === 30 && s.trend.max === 99 && s.trend.min === temp(0) && s.value === temp(0), `trend: first ${s.trend.first}, max ${s.trend.max}, now ${s.value}`);
}

// The overview.
const readMs: number[] = [];
let overview = "";
for (let i = 0; i < REPEATS; i++) {
  const t = performance.now();
  overview = await post("/v1/model:read", {}, "text/plain");
  readMs.push(performance.now() - t);
}
readMs.sort((a, b) => a - b);
timings.overview = { p50_ms: readMs[REPEATS >> 1], max_ms: readMs[REPEATS - 1], chars: overview.length };
const o = JSON.parse(await post("/v1/model:read", {})).overview;
check(
  o.parts === parts.length && o.groups === nodes.length - parts.length && o.marked === parts.filter(marked).length &&
    o.families.reduce((s: number, f: [string, number]) => s + f[1], 0) === parts.length,
  `overview: ${o.parts} parts, ${o.groups} groups, ${o.marked} marked, ${o.families.length} families`,
);
check(overview.length <= OVERVIEW_CHARS, `overview is ${overview.length} characters (limit ${OVERVIEW_CHARS}); the full walk is ${walkChars}`);
const slow = Object.entries(timings).filter(([, t]) => t.p50_ms > FIND_P50_MS);
check(slow.length === 0, `every call's median is under ${FIND_P50_MS} ms${slow.length ? `: ${slow.map(([k, t]) => `${k} ${t.p50_ms.toFixed(0)}`).join(", ")}` : ""}`);

// MCP.
async function rpc(method: string, params: unknown) {
  const r = await fetch(base + "/mcp", {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json, text/event-stream", "mcp-protocol-version": "2025-06-18" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  return (await r.json()).result;
}
{
  const q = { family: "motor", signal: { path: "temp", above: 80 }, sort: "highest", limit: 5 };
  const viaMcp = (await rpc("tools/call", { name: "twin_find", arguments: q })).content[0].text;
  check(viaMcp === (await post("/v1/model:find", q, "text/plain")), "the MCP tool and the HTTP route answer the same");
  const skill = (await rpc("skills/list", {})).skills[0];
  check(skill.frontmatter.name === "twin-use" && skill.resources.length > 1, `the skill ${skill.frontmatter.name} ships ${skill.resources.length} files`);
}

await Deno.mkdir(args.out, { recursive: true });
await Deno.writeTextFile(`${args.out}/overview.txt`, overview);
await Deno.writeTextFile(`${args.out}/find.json`, JSON.stringify({ parts: parts.length, walk: { ms: walkMs, chars: walkChars }, timings, failures }, null, 2));
console.log(`walk ${walkMs.toFixed(0)} ms, ${walkChars} characters`);
for (const [k, t] of Object.entries(timings)) console.log(`${k}: p50 ${t.p50_ms.toFixed(1)} ms, max ${t.max_ms.toFixed(1)} ms, ${t.chars} characters`);
if (failures.length) {
  console.error(`${failures.length} checks failed`);
  Deno.exit(1);
}
