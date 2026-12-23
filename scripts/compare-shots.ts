// Compares two directories of viewer shots of the same views, e.g. one rendered with WebGPU and one
// with WebGL2. Every view must be in both, the same size, and nearly the same picture.
//
//   deno run --allow-read scripts/compare-shots.ts DIR_A DIR_B [--tolerance 8] [--changed 0.05]
//     [--mean 0.05]
//
// --tolerance: a pixel counts as changed when a channel differs by more than this (of 255).
// --changed: most changed pixels allowed, in percent. --mean: largest mean channel difference.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { decodePng } from "./png.ts";

const args = parseArgs(Deno.args, { default: { tolerance: 8, changed: 0.05, mean: 0.05 } });
const [a, b] = args._.map(String);
if (!a || !b) {
  console.error("usage: compare-shots.ts DIR_A DIR_B");
  Deno.exit(2);
}

const shots = (dir: string) =>
  [...Deno.readDirSync(dir)].map((e) => e.name).filter((n) => n.endsWith(".png")).sort();
const names = shots(a);
const errors: string[] = [];
if (names.length === 0) errors.push(`no shots in ${a}`);
if (names.join() !== shots(b).join()) errors.push(`${a} and ${b} hold different views`);

for (const name of names.filter((n) => shots(b).includes(n))) {
  const [p, q] = await Promise.all([a, b].map(async (d) => decodePng(await Deno.readFile(`${d}/${name}`))));
  if (p.w !== q.w || p.h !== q.h) {
    errors.push(`${name}: ${p.w}x${p.h} against ${q.w}x${q.h}`);
    continue;
  }
  let sum = 0;
  let changed = 0;
  let most = 0;
  for (let i = 0; i < p.data.length; i += 4) {
    let d = 0;
    for (let c = 0; c < 3; c++) {
      const e = Math.abs(p.data[i + c] - q.data[i + c]);
      sum += e;
      d = Math.max(d, e);
    }
    if (d > Number(args.tolerance)) changed++;
    most = Math.max(most, d);
  }
  const pixels = p.w * p.h;
  const percent = (changed / pixels) * 100;
  const mean = sum / (pixels * 3);
  console.log(`${name}: ${changed} of ${pixels} pixels changed (${percent.toFixed(4)}%), mean ${mean.toFixed(4)}, max ${most}`);
  if (percent > Number(args.changed)) errors.push(`${name}: ${percent.toFixed(3)}% of pixels changed, over ${args.changed}%`);
  if (mean > Number(args.mean)) errors.push(`${name}: mean difference ${mean.toFixed(3)}, over ${args.mean}`);
}

if (errors.length) {
  for (const e of errors) console.error(`compare-shots: ${e}`);
  Deno.exit(1);
}
