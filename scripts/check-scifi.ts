// Checks a sci-fi factory command-deck run of dt-viewer --shots --frames: curved cockpit HUD,
// time-of-day clock, live gauges/charts/timeline/tape/bars, 3D holographic world panels, operating
// marks, and frame/UI paint timing budgets.
//
//   deno run --allow-read scripts/check-scifi.ts DIR [--views closeup,aisle,mezzanine,overview]
//     [--frame-p95 33] [--paint-p95 12] [--paint-max 60] [--chart-points 20]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["views"],
  default: {
    views: "closeup,aisle,mezzanine,overview",
    "frame-p95": 33,
    "paint-p95": 12,
    "paint-max": 60,
    "chart-points": 20,
  },
});
const dir = String(args._[0] ?? "");
const views = String(args.views).split(",").filter(Boolean);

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
type Mark = { points: number };

const readJson = <T>(view: string, file: string): T =>
  JSON.parse(Deno.readTextFileSync(`${dir}/${view}-${file}`));
const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);

function* nodes(list: UiNode[]): Generator<UiNode> {
  for (const n of list) {
    yield n;
    yield* nodes(n.children ?? []);
  }
}

for (const view of views) {
  const pngPath = `${dir}/${view}.png`;
  try {
    const stat = Deno.statSync(pngPath);
    check(stat.size > 10_000, `${view}.png is too small (${stat.size} bytes)`);
  } catch {
    errors.push(`missing screenshot ${pngPath}`);
  }

  const ui = readJson<Panel[]>(view, "ui.json");
  const keys = new Set(ui.map((p) => p.key));
  const required = ["command-deck", "telemetry-deck", "ops-deck", "holo-cell-02"];
  if (view !== "closeup") required.push("holo-line-gantry");
  for (const req of required) {
    check(keys.has(req), `${view}: missing panel ${req}`);
  }

  const all = ui.flatMap((p) => [...nodes(p.body)]);
  const kinds = (k: string) => all.filter((n) => n.kind === k);
  const gauges = kinds("gauge");
  check(
    gauges.length >= 5 && gauges.every((g) => typeof g.value === "number"),
    `${view}: expected >=5 gauges with values, got ${gauges.length}`,
  );
  const clock = kinds("readout").find(
    (r) => (r.value as { format?: { time_of_day?: boolean } })?.format?.time_of_day,
  );
  check(
    typeof (clock?.value as { value?: number })?.value === "number",
    `${view}: time_of_day clock readout has no value`,
  );
  const timeline = kinds("timeline")[0];
  check(typeof timeline?.now === "number", `${view}: timeline has no current time`);
  const charts = kinds("chart");
  const minPoints = Math.min(...charts.flatMap((c) => c.series ?? []).map((s) => s.points));
  check(
    charts.length >= 2 && minPoints >= Number(args["chart-points"]),
    `${view}: chart series points min ${minPoints} < ${args["chart-points"]}`,
  );
  check(
    kinds("tape").length > 0 && kinds("bar").length >= 3 && kinds("status").length >= 4,
    `${view}: tape, bar, or status missing`,
  );
  check(kinds("button").length >= 3, `${view}: expected >=3 command-deck mode buttons`);

  const marks = readJson<Mark[]>(view, "scene.json");
  check(marks.length >= 16, `${view}: expected >=16 scene marks (brackets, leaders, AGV paths/trails/rings), got ${marks.length}`);

  const t = readJson<{ frames: number; frame_ms: Stats; ui_paint_ms: Stats }>(view, "timing.json");
  check(t.frame_ms.p95 <= Number(args["frame-p95"]), `${view}: frame p95 ${t.frame_ms.p95.toFixed(1)} ms > ${args["frame-p95"]}`);
  check(t.ui_paint_ms.p95 <= Number(args["paint-p95"]), `${view}: UI paint p95 ${t.ui_paint_ms.p95.toFixed(1)} ms > ${args["paint-p95"]}`);
  check(t.ui_paint_ms.max <= Number(args["paint-max"]), `${view}: UI paint max ${t.ui_paint_ms.max.toFixed(1)} ms > ${args["paint-max"]}`);

  const f = (s: Stats) => `p50 ${s.p50.toFixed(1)}, p95 ${s.p95.toFixed(1)}, max ${s.max.toFixed(1)} ms`;
  console.log(
    `${view}: ${ui.length} panels (${gauges.length} gauges, ${charts.length} charts min ${minPoints} pts, ${marks.length} marks); ${t.frames} frames: frame ${f(t.frame_ms)}; UI paint ${f(t.ui_paint_ms)}`,
  );
}

if (errors.length) {
  for (const e of errors) console.error(`check-scifi: ${e}`);
  Deno.exit(1);
}
