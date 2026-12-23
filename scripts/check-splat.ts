// Checks a splat run of dt-viewer --shots --frames --probe against documents/splat.json: every splat
// of the files loaded, pixels show what a CPU rendering of all splats gives, splats and CAD hide each
// other, a click names the splat that adds the most to its pixel, particles go around the splats, and
// frame times stay in budget.
//
//   deno run --allow-read scripts/check-splat.ts DIR --document FILE
//     [--views front,close,beside,sunk] [--frame-p95 33]
//
// DIR/events.jsonl holds the dt.splat.click event that reached the runtime.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["views", "document"],
  default: { views: "front,close,beside,sunk", document: "crates/dt-runtime/documents/splat.json", "frame-p95": 33 },
});
const dir = String(args._[0] ?? "");
const views = args.views.split(",").filter(Boolean);
/** Allowed difference of a pixel from the CPU rendering, of 255: 16-bit floats blended hundreds of times. */
const COLOR_SLACK = 6;
/** Allowed difference between the shown depth and the CPU rendering's, in meters. */
const depthSlack = (d: number) => 0.02 + 0.01 * d;
/** Share of the pixels with splats in them that may break a rule: one on an edge can go either way. */
const EDGE_SHARE = 0.03;

/** Probed pixels with splats in them that a view needs to prove anything. */
const MIN_COVERED = 8;

type Stats = { p50: number; p95: number; max: number };
type SplatState = { id: string; state: string; splats: number; source_splats: number; degree: number };
type SplatReport = { splats: SplatState[]; drawn_splats: number; drawn_chunks: number; chunks: number };
type Probe = {
  pixel: [number, number];
  shown: "splat" | "scan" | "part" | "none";
  rgb: number[];
  /** The pixel in a frame without splats, and the depth of the scene there. */
  rgb_without: number[];
  depth_without: number | null;
  depth: number | null;
  /** From the CPU rendering. */
  expected_alpha: number;
  expected_rgb: number[];
  expected_depth: number;
  /** What the splat that the pick names adds to the pixel, and the most that any adds. */
  named_weight: number | null;
  best_weight: number;
  layers: number;
  /** Splats over the pixel that the scene hides. */
  hidden_layers: number;
};
type Solver = {
  scan_cells: number;
  sample_metrics: { finite_ratio: number; in_domain_ratio: number; clipped_ratio: number; mean_speed: number } | null;
};
type Click = { data: { splats: string; splat: number; source_position: number[]; position: number[]; hit: number[] } };
type Entry = { id: string; at?: number[]; pivot?: number[]; yaw?: number; up?: string; scale?: number };

const read = <T>(file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${file}`));
const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);
const furthest = (a: number[], b: number[]) => Math.max(...a.map((v, i) => Math.abs(v - b[i])));

/** The rule that a pixel breaks, if any. */
function broken(p: Probe): string | null {
  const off = furthest(p.rgb, p.expected_rgb);
  if (p.expected_alpha === 0) {
    if (furthest(p.rgb, p.rgb_without) > 1) return "splats change a pixel that they do not cover";
    return p.shown === "splat" ? "a splat is named where none is" : null;
  }
  if (off > COLOR_SLACK) return `color is off by ${off.toFixed(1)}`;
  // Splats own a pixel when they hide more than half of what is behind them.
  if (Math.abs(p.expected_alpha - 0.5) < 0.02) return null;
  if (p.shown === "splat" !== p.expected_alpha > 0.5) return `shows ${p.shown} with splats at ${p.expected_alpha.toFixed(2)}`;
  if (p.shown !== "splat") return null;
  if (p.depth === null) return "a splat without a depth";
  if (Math.abs(p.depth - p.expected_depth) > depthSlack(p.expected_depth)) return "depth is off";
  if ((p.named_weight ?? 0) < 0.1 * p.best_weight) return "the named splat hardly adds to the pixel";
  return null;
}

const entries: Entry[] = JSON.parse(Deno.readTextFileSync(args.document)).splats;
let contested = 0;
let named = 0;
let best = 0;
for (const view of views) {
  const png = Deno.statSync(`${dir}/${view}.png`);
  check(png.size > 10_000, `${view}.png is too small (${png.size} bytes)`);

  const report = read<SplatReport>(`${view}-splat.json`);
  check(report.splats.length === entries.length, `${view}: ${report.splats.length} of ${entries.length} entries`);
  for (const s of report.splats) {
    check(s.state === "ready", `${view}: splats ${s.id}: ${s.state}`);
    check(s.splats > 0 && s.splats === s.source_splats, `${view}: ${s.id} kept ${s.splats} of ${s.source_splats} splats`);
  }
  check(report.drawn_splats > 0, `${view}: no splats drawn`);

  const probe = read<Probe[]>(`${view}-splat-probe.json`);
  const bad = probe.map((p) => ({ p, why: broken(p) })).filter((x) => x.why !== null);
  for (const { p, why } of bad) console.log(`  ${view} ${p.pixel}: ${why} ${JSON.stringify(p)}`);
  const over = probe.filter((p) => p.expected_alpha > 0);
  check(bad.length <= EDGE_SHARE * over.length, `${view}: ${bad.length} pixels are wrong, ${over.length} have splats in them`);
  check(over.length >= MIN_COVERED, `${view}: only ${over.length} probed pixels have splats in them`);
  contested += probe.filter((p) => p.hidden_layers > 0).length;
  const picks = probe.filter((p) => p.shown === "splat" && p.named_weight !== null);
  named += picks.length;
  best += picks.filter((p) => p.named_weight! > 0.999 * p.best_weight).length;

  const sim = read<{ solvers: Solver[] }>(`${view}-sim.json`).solvers[0];
  const m = sim?.sample_metrics;
  check((sim?.scan_cells ?? 0) > 100, `${view}: splats fill ${sim?.scan_cells} cells of the airflow grid`);
  check(Boolean(m && m.finite_ratio === 1 && m.in_domain_ratio > 0.98), `${view}: particles left the domain`);
  check((m?.clipped_ratio ?? 1) < 0.02, `${view}: ${m?.clipped_ratio} of the particles are inside obstacles`);
  check((m?.mean_speed ?? 0) > 0.3, `${view}: particles stand still (${m?.mean_speed} m/s)`);

  const t = read<{ frame_ms: Stats }>(`${view}-timing.json`);
  check(t.frame_ms.p95 <= Number(args["frame-p95"]), `${view}: frame p95 ${t.frame_ms.p95} ms`);
  const worst = Math.max(0, ...over.map((p) => furthest(p.rgb, p.expected_rgb)));
  console.log(
    `${view}: ${report.drawn_splats} splats in ${report.drawn_chunks} of ${report.chunks} chunks; ` +
      `${bad.length} pixels wrong, ${over.length} with splats, colors within ${worst.toFixed(1)} of 255; ` +
      `frame p50 ${t.frame_ms.p50.toFixed(1)}, p95 ${t.frame_ms.p95.toFixed(1)} ms; ` +
      `${sim?.scan_cells} obstacle cells, clipped ${((m?.clipped_ratio ?? 0) * 100).toFixed(1)}%`,
  );
}
check(contested >= 20, `only ${contested} probed pixels have splats hidden by the scene`);
check(best >= 0.8 * named, `${best} of ${named} picks name the splat that adds the most`);
console.log(`picks: ${best} of ${named} name the splat that adds the most; the scene hides splats in ${contested} pixels`);

const line = Deno.readTextFileSync(`${dir}/events.jsonl`).split("\n").find((l) => l.includes("dt.splat.click"));
if (!line) {
  errors.push("no dt.splat.click event reached the runtime");
} else {
  const { data } = JSON.parse(line) as Click;
  console.log(`click: ${data.splats} splat ${data.splat} at ${data.source_position.map((v) => v.toFixed(4))} in the file`);
  // The placement worked out here again.
  const e = entries.find((e) => e.id === data.splats);
  const toZ: Record<string, (p: number[]) => number[]> = {
    z: (p) => p,
    y: ([x, y, z]) => [x, -z, y],
    "-y": ([x, y, z]) => [x, z, -y],
  };
  if (e) {
    const { at = [0, 0, 0], pivot = [0, 0, 0], yaw = 0, scale = 1, up = "z" } = e;
    const [x, y, z] = toZ[up](data.source_position.map((v, i) => (v - pivot[i]) * scale));
    const [c, s] = [Math.cos((yaw * Math.PI) / 180), Math.sin((yaw * Math.PI) / 180)];
    const world = [at[0] + c * x - s * y, at[1] + s * x + c * y, at[2] + z];
    const gap = Math.hypot(...world.map((v, i) => v - data.position[i]));
    check(gap < 0.001, `the clicked splat is ${gap} m from its place in the scene, ${world}`);
    const reach = Math.hypot(...data.hit.map((v, i) => v - data.position[i]));
    check(reach < 0.2, `the clicked splat is ${reach} m from the clicked place`);
  } else {
    errors.push(`the click names unknown splats ${data.splats}`);
  }
}

if (errors.length) {
  for (const e of errors) console.error(`check-splat: ${e}`);
  Deno.exit(1);
}
