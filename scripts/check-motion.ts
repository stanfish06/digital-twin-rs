// Checks the motion reports of a motion-check run (DIR/<view>-motion.json from dt-viewer --shots)
// against crates/dt-runtime/documents/factory.json and the signals signal-gen writes.
//
//   deno run --allow-read scripts/check-motion.ts DIR [--first aisle] [--second closeup]
//
// - Parts without steps of their own (bolts on a robot link, a door handle) keep their rest
//   offset to their parent: pose = parent pose * parent rest^-1 * rest.
// - Robot joints and doors turn by their signal: a robot link about its Y axis by
//   robot/<robot>/j<depth> degrees, a base about Z by robot/<n>/j0, a door about Z by
//   -100 * line/cabinet/<cabinet>/door. Values are smoothed, so a few may lag.
// - Rollers and robot links moved between the two shots.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, { string: ["first", "second"], default: { first: "aisle", second: "closeup" } });
const dir = String(args._[0] ?? "");
if (!dir) throw new Error("usage: check-motion.ts DIR");

// Degrees a smoothed signal may trail its latest sample (0.15 s smoothing on a 10 s cycle).
const JOINT_TOL = 10;
// Share of joints and doors that must match; the rest may be mid-swing.
const MATCH_SHARE = 0.9;

type Rows = number[][];
type Part = { instance: number; part: number; mesh: string; family: string; n: number; parent: number | null; own: boolean; rest: Rows; pose: Rows };
type Report = { parts: Part[]; signals: Record<string, number> };

const read = (view: string): Report => JSON.parse(Deno.readTextFileSync(`${dir}/${view}-motion.json`));

// 3x4 row matrices.
const mul = (a: Rows, b: Rows): Rows =>
  a.map((r) => [0, 1, 2, 3].map((j) => r[0] * b[0][j] + r[1] * b[1][j] + r[2] * b[2][j] + (j === 3 ? r[3] : 0)));
const inv = (a: Rows): Rows => {
  const t = [0, 1, 2].map((i) => [0, 1, 2].map((j) => a[j][i]));
  return t.map((r) => [...r, -(r[0] * a[0][3] + r[1] * a[1][3] + r[2] * a[2][3])]);
};
const diff = (a: Rows, b: Rows) => Math.max(...a.flatMap((r, i) => r.map((v, j) => Math.abs(v - b[i][j]))));
const deg = (r: number) => (r * 180) / Math.PI;
const wrap = (d: number) => ((((d + 180) % 360) + 360) % 360) - 180;

const failures: string[] = [];
const check = (ok: boolean, what: string) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

const a = read(args.first);
const b = read(args.second);
const byInstance = new Map(a.parts.map((p) => [p.instance, p]));

// Where a part would be if only its ancestors moved.
const carried = (p: Part): Rows => {
  const q = p.parent === null ? undefined : byInstance.get(p.parent);
  return q ? mul(mul(q.pose, inv(q.rest)), p.rest) : p.rest;
};

const passengers = a.parts.filter((p) => !p.own);
const offRest = passengers.filter((p) => diff(p.pose, carried(p)) > 1e-3);
check(passengers.length > 0 && offRest.length === 0, `${passengers.length} carried parts follow their parents (${offRest.length} off)`);

// Own rotation of a part relative to where its parent carries it.
const local = (p: Part) => mul(inv(carried(p)), p.pose);
const root = (p: Part): Part => {
  let r = p;
  while (r.parent !== null && byInstance.has(r.parent)) r = byInstance.get(r.parent)!;
  return r;
};
const depth = (p: Part) => {
  let d = 0;
  for (let r = p; r.parent !== null && byInstance.has(r.parent); r = byInstance.get(r.parent)!) d++;
  return d;
};

const matched = (name: string, rows: [number, number | undefined][]) => {
  const known = rows.filter(([, want]) => want !== undefined) as [number, number][];
  const good = known.filter(([got, want]) => Math.abs(wrap(got - want)) <= JOINT_TOL).length;
  check(known.length > 0 && good >= MATCH_SHARE * known.length, `${name}: ${good}/${known.length} within ${JOINT_TOL} deg of their signal`);
};

// Link joints turn about local Y: the angle in the XZ plane of the local X axis.
const links = a.parts.filter((p) => p.own && p.family === "robot");
matched(
  "robot joints",
  links.map((p) => {
    const m = local(p);
    const got = deg(Math.atan2(-m[2][0], m[0][0]));
    return [got, a.signals[`robot/${root(p).n}/j${depth(p)}`]];
  }),
);
const bases = a.parts.filter((p) => p.own && p.family === "robotbase");
matched(
  "robot bases",
  bases.map((p) => {
    const m = local(p);
    return [deg(Math.atan2(m[1][0], m[0][0])), a.signals[`robot/${p.n}/j0`]];
  }),
);
const doors = a.parts.filter((p) => p.own && p.family === "door");
matched(
  "doors",
  doors.map((p) => {
    const m = local(p);
    const cabinet = p.parent === null ? undefined : a.signals[`line/cabinet/${cabinetN(p.parent)}/door`];
    return [deg(Math.atan2(m[1][0], m[0][0])), cabinet === undefined ? undefined : -100 * cabinet];
  }),
);
// Cabinets do not move, so the report lacks them; their {n} is the door's cabinet order.
function cabinetN(instance: number): number {
  const cabinets = [...new Set(a.parts.filter((p) => p.family === "door").map((p) => p.parent!))].sort((x, y) => x - y);
  return cabinets.indexOf(instance);
}

const later = new Map(b.parts.map((p) => [p.instance, p]));
const moved = (family: string) => {
  const ps = a.parts.filter((p) => p.own && p.family === family);
  const n = ps.filter((p) => diff(p.pose, later.get(p.instance)!.pose) > 1e-4).length;
  check(ps.length > 0 && n >= MATCH_SHARE * ps.length, `${family}: ${n}/${ps.length} moved between ${args.first} and ${args.second}`);
};
moved("roller");
moved("robot");

if (failures.length) {
  console.error(`${failures.length} motion check(s) failed`);
  Deno.exit(1);
}
console.log("motion checks passed");
