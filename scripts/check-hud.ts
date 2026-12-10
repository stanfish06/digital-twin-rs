// Checks a launch-HUD run of dt-viewer --shots --frames: the widgets show live values, the
// charts hold history, and the frame and UI paint times stay in budget.
//
//   deno run --allow-read scripts/check-hud.ts DIR [--view closeup] [--frame-p95 33]
//     [--paint-p95 8] [--paint-max 50] [--chart-points 30]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["view"],
  default: { view: "closeup", "frame-p95": 33, "paint-p95": 8, "paint-max": 50, "chart-points": 30 },
});
const dir = String(args._[0] ?? "");
type UiNode = {
  kind: string;
  label?: string;
  value?: unknown;
  now?: number | null;
  series?: { points: number }[];
  children?: UiNode[];
};
type Panel = { key: string; title: string; body: UiNode[] };
type Stats = { p50: number; p95: number; max: number };
const readJson = <T>(file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${args.view}-${file}`));
const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);

function* nodes(list: UiNode[]): Generator<UiNode> {
  for (const n of list) {
    yield n;
    yield* nodes(n.children ?? []);
  }
}

const ui = readJson<Panel[]>("ui.json");
const all = ui.flatMap((p) => [...nodes(p.body)]);
const kinds = (k: string) => all.filter((n) => n.kind === k);
const gauges = kinds("gauge");
check(gauges.length >= 4 && gauges.every((g) => typeof g.value === "number"), `gauges with values: ${gauges.length}`);
const clock = kinds("readout").find((r) => (r.value as { format?: { clock?: boolean } })?.format?.clock);
check(typeof (clock?.value as { value?: number })?.value === "number", "mission clock readout has no value");
const timeline = kinds("timeline")[0];
check(typeof timeline?.now === "number", "timeline has no current time");
const charts = kinds("chart");
const minPoints = Math.min(...charts.flatMap((c) => c.series ?? []).map((s) => s.points));
check(charts.length > 0 && minPoints >= Number(args["chart-points"]), `chart series points: min ${minPoints}`);
check(kinds("tape").length > 0 && kinds("bar").length > 0 && kinds("status").length > 0, "tape, bar or status missing");

const t = readJson<{ frames: number; frame_ms: Stats; ui_paint_ms: Stats }>("timing.json");
check(t.frame_ms.p95 <= Number(args["frame-p95"]), `frame p95 ${t.frame_ms.p95.toFixed(1)} ms > ${args["frame-p95"]}`);
check(t.ui_paint_ms.p95 <= Number(args["paint-p95"]), `UI paint p95 ${t.ui_paint_ms.p95.toFixed(1)} ms > ${args["paint-p95"]}`);
check(t.ui_paint_ms.max <= Number(args["paint-max"]), `UI paint max ${t.ui_paint_ms.max.toFixed(1)} ms > ${args["paint-max"]}`);

const f = (s: Stats) => `p50 ${s.p50.toFixed(1)}, p95 ${s.p95.toFixed(1)}, max ${s.max.toFixed(1)} ms`;
console.log(`panels: ${ui.map((p) => p.key).join(", ")}; ${gauges.length} gauges, ${charts.length} charts (min ${minPoints} points)`);
console.log(`${t.frames} frames: frame ${f(t.frame_ms)}; UI paint ${f(t.ui_paint_ms)}`);
if (errors.length) {
  for (const e of errors) console.error(`check-hud: ${e}`);
  Deno.exit(1);
}
