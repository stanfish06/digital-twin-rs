// Checks a scan run of dt-viewer --shots --frames --probe against documents/scan.json: scans
// loaded, CAD and scan hide each other, scans show the colors of their file, a click names the right
// point of the source file and its place in the scene, particles go around the scan, and frame times
// stay in budget.
//
//   deno run --allow-read scripts/check-scan.ts DIR --document FILE --point '[x,y,z]'
//     [--views room,inside,site] [--frame-p95 33] [--budget 3000000]
//
// DIR/events.jsonl holds the dt.scan.click event that reached the runtime. --point is the clicked
// point as `scan-convert --point` reads it from the source file.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["views", "point", "document"],
  default: { views: "room,inside,site", point: "", document: "crates/dt-runtime/documents/scan.json", "frame-p95": 33, budget: 3_000_000 },
});
const dir = String(args._[0] ?? "");
const views = args.views.split(",").filter(Boolean);
/** Allowed error of a distance: disks up to a few cm wide stand for points in and behind them. */
const slack = (d: number) => 0.05 + 0.01 * d;
/** Share of the pixels with a scan in them that may break a rule: one on an edge can go either way. */
const EDGE_SHARE = 0.05;
/** Allowed median difference, of 255, between a pixel and the color of the point it names. */
const COLOR_SLACK = 16;

type Stats = { p50: number; p95: number; max: number };
type ScanState = { id: string; state: string; disks: number; source_points: number; obstacle: boolean };
type ScanReport = { scans: ScanState[]; drawn_disks: number; drawn_chunks: number; chunks: number };
type Probe = {
  pixel: [number, number];
  shown: "scan" | "part" | "none";
  distance: number | null;
  /** How far the point that the renderer names lies from the surface in the pixel. */
  point_off: number | null;
  /** The scan of that point and its color in the file. */
  scan: string | null;
  rgb: number[] | null;
  /** Color of the pixel in the shot. */
  pixel_rgb: number[];
  /** What the pixel shows without scans. */
  part_distance: number | null;
  /** Nearest scan point in the pixel, found on the CPU. */
  nearest_point: number | null;
};
type Solver = {
  id: string;
  scan_cells: number;
  solid_voxels: number;
  total_voxels: number;
  sample_metrics: { finite_ratio: number; in_domain_ratio: number; clipped_ratio: number; mean_speed: number } | null;
};
type Click = {
  data: { scan: string; point: number; source_position: number[]; position: number[]; normal: number[] };
};

const read = <T>(file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${file}`));
const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);

/** The occlusion rule that a pixel breaks, if any. */
function broken(p: Probe): string | null {
  const { distance: d, part_distance: part, nearest_point: near } = p;
  if (p.shown === "scan" && d !== null) {
    if (part !== null && d > part + slack(part)) return "scan shown in front of a nearer part";
    if (near !== null && d > near + slack(near)) return "a nearer scan point is not shown";
    if (p.point_off === null || p.point_off > slack(d)) return "named point is not at the surface";
    return null;
  }
  if (p.shown === "part" && part !== null && d !== null) {
    if (Math.abs(d - part) > 0.001) return "part differs from the view without scans";
    if (near !== null && near < part - slack(part)) return "part shown in front of a nearer scan point";
    return null;
  }
  return near === null && part === null ? null : "nothing shown where there is a surface";
}

const median = (v: number[]) => v.toSorted((a, b) => a - b)[Math.floor(v.length / 2)];

type Entry = {
  id: string;
  at?: number[];
  pivot?: number[];
  yaw?: number;
  up?: string;
  scale?: number;
  color?: string;
};
const entries: Entry[] = JSON.parse(Deno.readTextFileSync(args.document)).scans;
/** Largest channel difference at each pixel that shows a scan in the colors of its file. */
const colorOff: number[] = [];
let scanPixels = 0;
let contested = 0;
for (const view of views) {
  const png = Deno.statSync(`${dir}/${view}.png`);
  check(png.size > 10_000, `${view}.png is too small (${png.size} bytes)`);

  const scan = read<ScanReport>(`${view}-scan.json`);
  check(scan.scans.length >= 2, `${view}: expected 2 scans, got ${scan.scans.length}`);
  for (const s of scan.scans) {
    check(s.state === "ready", `${view}: scan ${s.id}: ${s.state}`);
    check(s.disks > 0.99 * s.source_points, `${view}: scan ${s.id} kept ${s.disks} of ${s.source_points} points`);
  }
  check(
    scan.drawn_disks > 1000 && scan.drawn_disks <= Number(args.budget),
    `${view}: ${scan.drawn_disks} disks drawn, budget ${args.budget}`,
  );

  const probe = read<Probe[]>(`${view}-probe.json`);
  const bad = probe.map((p) => ({ p, why: broken(p) })).filter((x) => x.why !== null);
  for (const { p, why } of bad) console.log(`  ${view} ${p.pixel}: ${why} ${JSON.stringify(p)}`);
  const involved = probe.filter((p) => p.shown === "scan" || p.nearest_point !== null).length;
  check(
    bad.length <= EDGE_SHARE * involved,
    `${view}: ${bad.length} of ${involved} pixels with a scan in them break an occlusion rule`,
  );
  for (const p of probe) {
    const { rgb } = p;
    if (rgb === null || (entries.find((e) => e.id === p.scan)?.color ?? "rgb") !== "rgb") continue;
    colorOff.push(Math.max(...rgb.map((c, i) => Math.abs(c - p.pixel_rgb[i]))));
  }
  scanPixels += probe.filter((p) => p.shown === "scan").length;
  // Pixels that hold a part and a scan point, where one has to hide the other.
  contested += probe.filter((p) => p.part_distance !== null && p.nearest_point !== null).length;

  const sim = read<{ solvers: Solver[] }>(`${view}-sim.json`).solvers[0];
  const m = sim?.sample_metrics;
  check((sim?.scan_cells ?? 0) > 500, `${view}: scans fill ${sim?.scan_cells} cells of the airflow grid`);
  check((sim?.solid_voxels ?? 0) >= (sim?.scan_cells ?? 0), `${view}: scan cells missing from the distance field`);
  check(Boolean(m && m.finite_ratio === 1 && m.in_domain_ratio > 0.98), `${view}: particles left the domain`);
  check((m?.clipped_ratio ?? 1) < 0.02, `${view}: ${m?.clipped_ratio} of the particles are inside obstacles`);
  check((m?.mean_speed ?? 0) > 0.3, `${view}: particles stand still (${m?.mean_speed} m/s)`);

  const t = read<{ frames: number; frame_ms: Stats }>(`${view}-timing.json`);
  check(t.frame_ms.p95 <= Number(args["frame-p95"]), `${view}: frame p95 ${t.frame_ms.p95} ms`);
  console.log(
    `${view}: ${scan.drawn_disks} disks in ${scan.drawn_chunks} of ${scan.chunks} chunks; ` +
      `${bad.length} of ${involved} scan pixels wrong; ` +
      `frame p50 ${t.frame_ms.p50.toFixed(1)}, p95 ${t.frame_ms.p95.toFixed(1)} ms; ` +
      `${sim?.scan_cells} scan cells, clipped ${((m?.clipped_ratio ?? 0) * 100).toFixed(1)}%`,
  );
}
check(scanPixels >= 40, `only ${scanPixels} probed pixels show a scan`);
check(colorOff.length >= 40, `only ${colorOff.length} probed pixels show a scan in its own colors`);
if (colorOff.length > 0) {
  const off = median(colorOff);
  check(off <= COLOR_SLACK, `scan colors are off by ${off} of 255 (median of ${colorOff.length} pixels)`);
  console.log(`color: pixels differ from the named points by ${off} of 255 (median of ${colorOff.length})`);
}
check(contested >= 20, `only ${contested} probed pixels hold both a part and a scan point`);

const line = Deno.readTextFileSync(`${dir}/events.jsonl`).split("\n").find((l) => l.includes("dt.scan.click"));
if (!line) {
  errors.push("no dt.scan.click event reached the runtime");
} else {
  const { data } = JSON.parse(line) as Click;
  const source = JSON.parse(args.point) as number[];
  const off = Math.hypot(...source.map((v, i) => v - data.source_position[i]));
  console.log(
    `click: ${data.scan} point ${data.point} at ${data.source_position.map((v) => v.toFixed(4))}, ` +
      `in the source file ${source.map((v) => v.toFixed(4))}`,
  );
  // Positions are stored to 1/65535 of a chunk, under 0.1 mm here.
  check(off < 0.001, `the clicked point is ${off} m from point ${data.point} of the source file`);
  // The placement worked out here again, for entries with Z up.
  const e = entries.find((e) => e.id === data.scan);
  if (e && (e.up ?? "z") === "z") {
    const { at = [0, 0, 0], pivot = [0, 0, 0], yaw = 0, scale = 1 } = e;
    const [x, y, z] = source.map((v, i) => (v - pivot[i]) * scale);
    const [c, s] = [Math.cos((yaw * Math.PI) / 180), Math.sin((yaw * Math.PI) / 180)];
    const world = [at[0] + c * x - s * y, at[1] + s * x + c * y, at[2] + z];
    const gap = Math.hypot(...world.map((v, i) => v - data.position[i]));
    check(gap < 0.001, `the clicked point is ${gap} m from its place in the scene, ${world}`);
  } else {
    errors.push(`cannot check the place of a click on ${data.scan}`);
  }
}

if (errors.length) {
  for (const e of errors) console.error(`check-scan: ${e}`);
  Deno.exit(1);
}
