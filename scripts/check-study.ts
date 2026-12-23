// Checks the results of `make line-study`: output rises only when the change is at the station that
// limits the line, and the report names that station.
//
//   deno run --allow-read scripts/check-study.ts [--dir shots/line-study]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, { string: ["dir"], default: { dir: "shots/line-study" } });

// Smallest rise of the mean output that counts as more.
const MORE = 0.15;
// How far the draws of another scenario may move the mean output by themselves.
const CHANCE = 0.01;

async function rows(name: string): Promise<Record<string, string>[]> {
  const [head, ...lines] = (await Deno.readTextFile(`${args.dir}/${name}`)).trim().split("\n");
  // The study's scenario names have no commas or quotes inside.
  const cells = (line: string) => line.split(",").map((c) => c.replace(/^"|"$/g, ""));
  const keys = cells(head);
  return lines.map((l) => Object.fromEntries(cells(l).map((c, k) => [keys[k], c])));
}
let failures = 0;
function check(ok: boolean, what: string) {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures++;
}

const runs = await rows("runs.csv");
const stations = await rows("stations.csv");
const rate = (scenario: string) => {
  const own = runs.filter((r) => r.scenario === scenario).map((r) => +r.left_per_hour);
  if (!own.length) throw new Error(`no scenario ${scenario}`);
  return own.reduce((a, b) => a + b, 0) / own.length;
};
const [base, press, robot] = ["Baseline", "Faster press", "Second robot"].map(rate);
const seconds = (s: Record<string, string>) => +s.waiting_s + +s.busy_s + +s.blocked_s + +s.down_s + +s.off_s;
const used = (s: Record<string, string>) => (+s.busy_s + +s.down_s) / seconds(s);
const pct = (v: number) => `${v >= 0 ? "+" : ""}${(v * 100).toFixed(1)}%`;

// The station busy or down longest, in every run of a scenario.
function limits(scenario: string, station: string) {
  const own = stations.filter((s) => s.scenario === scenario);
  const tops = [...new Set(own.map((s) => s.seed))].map((seed) =>
    own.filter((s) => s.seed === seed).reduce((a, b) => (used(b) > used(a) ? b : a))
  );
  const seen = tops.map((s) => `${s.station} ${(used(s) * 100).toFixed(1)}%`).join(", ");
  check(tops.length > 0 && tops.every((s) => s.station === station), `${scenario}: ${station} is busy or down longest (${seen})`);
}
limits("Baseline", "robot-1");
limits("Faster press", "robot-1");
limits("Second robot", "press");

// A faster press can give robot 1 no more than the time it waited for crates.
const waits = stations.filter((s) => s.scenario === "Baseline" && s.station === "robot-1");
const spare = waits.reduce((a, s) => a + +s.waiting_s, 0) / waits.reduce((a, s) => a + used(s) * seconds(s), 0);
check(
  Math.abs(press / base - 1) <= spare + CHANCE,
  `a faster press gives ${pct(press / base - 1)}, robot 1 had ${pct(spare)} to spare`,
);
check(robot / base - 1 >= MORE, `a second robot gives ${pct(robot / base - 1)}`);
if (failures) Deno.exit(1);
console.log("line study checks passed");
