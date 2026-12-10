// Checks a particle-simulation run of dt-viewer --shots --frames against documents/particles.json:
// verifies WebGPU particle advection, obstacle SDF baking and deflection, GPU probe readbacks,
// provenance/units UI chrome, particle motion between views, and frame/UI paint timing budgets.
//
//   deno run --allow-read scripts/check-particles.ts DIR [--views closeup,aisle,mezzanine,overview]
//     [--frame-p95 33] [--paint-p95 12] [--paint-max 60]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["views"],
  default: {
    views: "closeup,aisle,mezzanine,overview",
    "frame-p95": 33,
    "paint-p95": 12,
    "paint-max": 60,
  },
});
const dir = String(args._[0] ?? "");
const views = String(args.views).split(",").filter(Boolean);

type UiNode = {
  kind: string;
  label?: string;
  text?: string;
  value?: unknown;
  series?: { points: number }[];
  children?: UiNode[];
};
type Panel = { key: string; title: string; body: UiNode[] };
type Stats = { p50: number; p95: number; max: number };
type Probe = { name: string; speed: number; temperature: number };
type SampleMetrics = {
  sampled: number;
  finite_ratio: number;
  in_domain_ratio: number;
  clipped_ratio: number;
  mean_speed: number;
  max_speed: number;
  min_temp: number;
  max_temp: number;
  mean_sdf: number;
  pos_checksum: number;
};
type SolverReport = {
  id: string;
  provenance: string;
  unit: string;
  particle_count: number;
  solid_voxels: number;
  total_voxels: number;
  steps_run: number;
  sim_time: number;
  paused: boolean;
  probes: Probe[];
  sample_metrics: SampleMetrics | null;
};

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

const checksums: number[] = [];

for (const view of views) {
  const pngPath = `${dir}/${view}.png`;
  try {
    const stat = Deno.statSync(pngPath);
    check(stat.size > 10_000, `${view}.png is too small (${stat.size} bytes)`);
  } catch {
    errors.push(`missing screenshot ${pngPath}`);
  }

  const sim = readJson<{ solvers: SolverReport[] }>(view, "sim.json");
  check(sim.solvers.length >= 1, `${view}: expected >=1 solver in sim.json`);
  const s = sim.solvers[0];
  if (s) {
    check(s.id === "airflow", `${view}: expected solver id 'airflow', got '${s.id}'`);
    check(s.provenance === "Solver", `${view}: expected provenance 'Solver', got '${s.provenance}'`);
    check(s.particle_count >= 65536, `${view}: expected >=65536 particles, got ${s.particle_count}`);
    check(s.solid_voxels > 200, `${view}: expected >200 solid SDF voxels from factory obstacles, got ${s.solid_voxels}`);
    check(s.steps_run >= 60, `${view}: expected >=60 fixed steps run, got ${s.steps_run}`);
    check(s.sim_time > 0.5, `${view}: expected sim_time > 0.5s, got ${s.sim_time}`);

    const aisle = s.probes.find((p) => p.name === "aisle");
    const exhaust = s.probes.find((p) => p.name === "exhaust");
    check(Boolean(aisle && aisle.speed > 0.5), `${view}: aisle probe speed too low (${aisle?.speed})`);
    check(
      Boolean(exhaust && exhaust.temperature > 35.0),
      `${view}: exhaust probe temp should show hot plume (>35 degC), got ${exhaust?.temperature}`,
    );

    const m = s.sample_metrics;
    check(Boolean(m && m.sampled >= 512), `${view}: expected >=512 sampled GPU particles`);
    if (m) {
      check(m.finite_ratio === 1.0, `${view}: non-finite GPU particles (${m.finite_ratio})`);
      check(m.in_domain_ratio >= 0.98, `${view}: particles escaped domain (${m.in_domain_ratio})`);
      check(m.clipped_ratio <= 0.05, `${view}: too many particles inside solid obstacles (${m.clipped_ratio})`);
      check(m.mean_speed >= 0.8, `${view}: mean particle speed too low (${m.mean_speed.toFixed(2)} m/s)`);
      check(
        m.max_temp - m.min_temp >= 25.0,
        `${view}: expected thermal contrast >=25 degC between cool HVAC and hot plumes (${m.min_temp.toFixed(1)}..${m.max_temp.toFixed(1)})`,
      );
      checksums.push(m.pos_checksum);
    }
  }

  const ui = readJson<Panel[]>(view, "ui.json");
  const keys = new Set(ui.map((p) => p.key));
  check(keys.has("sim-status"), `${view}: missing sim-status panel`);
  check(keys.has("sim-probes"), `${view}: missing sim-probes panel`);

  const all = ui.flatMap((p) => [...nodes(p.body)]);
  const gauges = all.filter((n) => n.kind === "gauge");
  check(
    gauges.length >= 2 && gauges.every((g) => typeof g.value === "number"),
    `${view}: expected >=2 live probe gauges, got ${gauges.length}`,
  );
  const charts = all.filter((n) => n.kind === "chart");
  const minPoints = Math.min(...charts.flatMap((c) => c.series ?? []).map((sr) => sr.points));
  check(
    charts.length >= 2 && minPoints >= 10,
    `${view}: expected >=2 probe charts with >=10 points, got ${charts.length} (min ${minPoints})`,
  );
  const provenanceRow = all.find((n) => n.label === "Provenance");
  check(Boolean(provenanceRow), `${view}: missing D17 Provenance row in HUD`);
  const unitRow = all.find((n) => n.label === "Units");
  check(Boolean(unitRow), `${view}: missing D17 Units row in HUD`);

  const t = readJson<{ frames: number; frame_ms: Stats; ui_paint_ms: Stats }>(view, "timing.json");
  check(t.frame_ms.p95 <= Number(args["frame-p95"]), `${view}: frame p95 ${t.frame_ms.p95.toFixed(1)} ms > ${args["frame-p95"]}`);
  check(t.ui_paint_ms.p95 <= Number(args["paint-p95"]), `${view}: UI paint p95 ${t.ui_paint_ms.p95.toFixed(1)} ms > ${args["paint-p95"]}`);
  check(t.ui_paint_ms.max <= Number(args["paint-max"]), `${view}: UI paint max ${t.ui_paint_ms.max.toFixed(1)} ms > ${args["paint-max"]}`);

  const f = (st: Stats) => `p50 ${st.p50.toFixed(1)}, p95 ${st.p95.toFixed(1)}, max ${st.max.toFixed(1)} ms`;
  const m = s?.sample_metrics;
  console.log(
    `${view}: ${s?.particle_count} particles (${s?.solid_voxels} solid SDF voxels, ${s?.steps_run} steps, mean ${m?.mean_speed.toFixed(2)} m/s, ${m?.min_temp.toFixed(0)}..${m?.max_temp.toFixed(0)}°C, clipped ${((m?.clipped_ratio ?? 0) * 100).toFixed(1)}%); ${t.frames} frames: frame ${f(t.frame_ms)}; UI paint ${f(t.ui_paint_ms)}`,
  );
}

if (checksums.length >= 2) {
  const moved = checksums.some((c, i) => i > 0 && Math.abs(c - checksums[0]) > 1e-2);
  check(moved, "particles did not move between views (identical GPU position checksums)");
}

if (errors.length) {
  for (const e of errors) console.error(`check-particles: ${e}`);
  Deno.exit(1);
}
