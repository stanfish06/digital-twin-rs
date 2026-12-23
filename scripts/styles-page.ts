// Cuts the panels out of a dt-viewer --shots run and writes them as WebP for docs/design-panel-styles.html.
//
//   deno run --node-modules-dir=none --allow-read --allow-write scripts/styles-page.ts DIR SUFFIX
//     [--view closeup]
//     [--out docs/images/panel-styles] [--margin 48] [--quality 88]
//
// Writes OUT/<panel key>-SUFFIX.webp for every panel in the view, with --margin px of the scene
// around it. The dither panel is stored without loss, since its cells do not survive compression.

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { encode } from "npm:@jsquash/webp@1.5.0";
import { decodePng } from "./png.ts";

const args = parseArgs(Deno.args, {
  string: ["view", "out"],
  default: { view: "closeup", out: "docs/images/panel-styles", margin: 48, quality: 88 },
});
const [dir, suffix] = args._.map(String);
const margin = Number(args.margin);

const img = await decodePng(Deno.readFileSync(`${dir}/${args.view}.png`));
const panels: { key: string; rect: [number, number, number, number] | null }[] = JSON.parse(
  Deno.readTextFileSync(`${dir}/${args.view}-ui.json`),
);
Deno.mkdirSync(args.out, { recursive: true });
for (const { key, rect } of panels) {
  if (!rect) continue;
  const [x, y, w, h] = rect.map(Math.round);
  // The same margin on all sides, less than asked for where the panel is near the image's edge.
  const m = Math.max(0, Math.min(margin, x, y, img.w - x - w, img.h - y - h));
  const [cw, ch] = [w + 2 * m, h + 2 * m];
  const data = new Uint8ClampedArray(cw * ch * 4);
  for (let row = 0; row < ch; row++) {
    const from = ((y - m + row) * img.w + x - m) * 4;
    data.set(img.data.subarray(from, from + cw * 4), row * cw * 4);
  }
  const options = key === "dither" ? { lossless: 1 } : { quality: Number(args.quality) };
  const webp = await encode(new ImageData(data, cw, ch), options);
  const path = `${args.out}/${key}-${suffix}.webp`;
  Deno.writeFileSync(path, new Uint8Array(webp));
  console.log(`${path}: ${cw}x${ch}, ${(webp.byteLength / 1024).toFixed(0)} KB`);
}
