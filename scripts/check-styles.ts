// Checks a panel style run of dt-viewer --shots --frames --pick on documents/styles.json (record D36):
// the same panel in every look, and a clicked motor's panel.
//
//   deno run --allow-read scripts/check-styles.ts DIR [--views closeup,aisle] [--frame-p95 33]
//     [--paint-p95 16] [--paint-max 60]
//
// - every view shows the six panels with values, and the click opens the motor panel
// - a Material panel is opaque: its padding has one color, the same in every view. It is light or
//   dark as its mode says, its title has a contrast of 4.5 to it, and the selected option of the
//   choice is filled in another color than the others
// - the padding of the dither panel is made of whole square cells in a few colors, and its lower
//   half, where the background is translucent, changes with the scene behind it
// - the background and the pressed button of the gradient panel run through many colors
// - the plate of a device panel has grain, along x when brushed, and its title reads on all of it
// - frame and UI paint times stay in budget (six panels with a chart each repaint within a 60 Hz frame)

import { parseArgs } from "jsr:@std/cli@1/parse-args";
import { decodePng, type Image } from "./png.ts";

const args = parseArgs(Deno.args, {
  string: ["views"],
  default: { views: "closeup,aisle", "frame-p95": 33, "paint-p95": 16, "paint-max": 60 },
});
const dir = String(args._[0] ?? "");
const views = String(args.views).split(",").filter(Boolean);

// Dither cell side in pixels, and the most colors in the dither panel's padding: the opaque step
// of the background, and the translucent step over each of three scene tones.
const CELL = 2;
const COLORS = 4;
// Least share of the padding's lower half that differs between the first two views.
const SCENE_SHARE = 0.02;
// Least colors down the gradient panel's padding and along its pressed button.
const STEPS = 20;
// Least ratio of the change down a brushed plate to the change along it.
const GRAIN = 1.5;
// Width of the padding strip read along a panel's left edge, inside its border.
const STRIP = 10;
// WCAG AA for body text.
const CONTRAST = 4.5;

type Rect = [number, number, number, number];
type UiNode = { kind: string; value?: unknown; series?: { points: number }[]; children?: UiNode[] };
type Panel = { key: string; rect: Rect | null; body: UiNode[]; button_rects: { path: number[]; rect: Rect }[] };
type Stats = { p50: number; p95: number; max: number };

const errors: string[] = [];
const check = (ok: boolean, msg: string) => ok || errors.push(msg);
const readJson = <T>(view: string, file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${view}-${file}`));

function* nodes(list: UiNode[]): Generator<UiNode> {
  for (const n of list) {
    yield n;
    yield* nodes(n.children ?? []);
  }
}

// Pixel as 0xRRGGBB.
const px = (img: Image, x: number, y: number) => {
  const i = (Math.floor(y) * img.w + Math.floor(x)) * 4;
  return (img.data[i] << 16) | (img.data[i + 1] << 8) | img.data[i + 2];
};
const hex = (c: number) => "#" + c.toString(16).padStart(6, "0");
const luminance = (c: number) =>
  [16, 8, 0]
    .map((s) => ((c >> s) & 255) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
    .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
const contrast = (a: number, b: number) => {
  const [lo, hi] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (hi + 0.05) / (lo + 0.05);
};
// Colors in [x0, x1) x [y0, y1).
const colors = (img: Image, x0: number, y0: number, x1: number, y1: number) => {
  const set = new Set<number>();
  for (let y = y0; y < y1; y++) for (let x = x0; x < x1; x++) set.add(px(img, x, y));
  return set;
};

const surfaces = new Map<string, number>();
// The lower half of the dither panel's left padding, by view.
const seen: number[][] = [];
for (const view of views) {
  const ui = readJson<Panel[]>(view, "ui.json");
  const img = await decodePng(Deno.readFileSync(`${dir}/${view}.png`));
  const panel = (key: string) => {
    const p = ui.find((p) => p.key === key);
    check(p?.rect != null, `${view}: no panel ${key}`);
    return p?.rect ? { ...p, rect: p.rect } : undefined;
  };

  for (const key of ["material-light", "material-dark", "dither", "gradient", "device", "device-painted"]) {
    const p = panel(key);
    if (!p) continue;
    const all = [...nodes(p.body)];
    check(all.some((n) => n.kind === "gauge" && typeof n.value === "number"), `${view}: ${key} gauge has no value`);
    check(all.some((n) => n.series?.some((s) => s.points > 1)), `${view}: ${key} chart has no history`);
    check(p.button_rects.length === 3, `${view}: ${key} has ${p.button_rects.length} buttons, not 3`);
  }

  for (const key of ["material-light", "material-dark"]) {
    const p = panel(key);
    if (!p) continue;
    const [x, y, , h] = p.rect;
    // Rounded corners leave the strip's ends to the scene.
    const strip = colors(img, x + 2, y + 16, x + STRIP, y + h - 16);
    check(strip.size === 1, `${view}: ${key} surface has ${strip.size} colors`);
    const [surface] = strip;
    const first = surfaces.get(key) ?? surface;
    surfaces.set(key, first);
    check(surface === first, `${view}: ${key} surface ${hex(surface)}, ${hex(first)} in ${views[0]}`);
    const l = luminance(surface);
    check(key === "material-light" ? l > 0.7 : l < 0.05, `${view}: ${key} surface ${hex(surface)} has luminance ${l.toFixed(2)}`);
    const title = Math.max(...[...colors(img, x + 16, y + 16, x + 150, y + 40)].map((c) => contrast(c, surface)));
    check(title >= CONTRAST, `${view}: ${key} title contrast ${title.toFixed(1)}`);
    const fills = p.button_rects.map(({ rect: [bx0, by0, bx1] }) => px(img, (bx0 + bx1) / 2, by0 + 4));
    check(fills[0] !== fills[1] && fills[1] === fills[2], `${view}: ${key} option fills ${fills.map(hex)}`);
  }

  const d = panel("dither");
  if (d) {
    const [x, y, , h] = d.rect;
    let torn = 0;
    for (let cy = CELL; cy + CELL <= h - CELL; cy += CELL) {
      for (let cx = CELL; cx + CELL <= STRIP; cx += CELL) {
        if (colors(img, x + cx, y + cy, x + cx + CELL, y + cy + CELL).size > 1) torn++;
      }
    }
    check(torn === 0, `${view}: ${torn} dither cells are not one color`);
    const strip = colors(img, x + CELL, y + CELL, x + STRIP, y + h - CELL);
    const n = strip.size;
    check(n >= 2 && n <= COLORS, `${view}: ${n} colors in the dither background, not 2 to ${COLORS}`);
    const lower: number[] = [];
    for (let py = y + h / 2; py < y + h - CELL; py++) for (let i = CELL; i < STRIP; i++) lower.push(px(img, x + i, py));
    seen.push(lower);
  }

  const g = panel("gradient");
  if (g) {
    const [x, y, , h] = g.rect;
    const down = colors(img, x + 4, y + 20, x + 5, y + h - 20).size;
    check(down >= STEPS, `${view}: ${down} colors down the gradient background`);
    const [bx0, by0, bx1] = g.button_rects[0].rect;
    const along = colors(img, bx0 + 8, by0 + 3, bx1 - 8, by0 + 4).size;
    check(along >= STEPS, `${view}: ${along} colors along the pressed gradient button`);
  }

  for (const key of ["device", "device-painted"]) {
    const p = panel(key);
    if (!p) continue;
    const [x, y, , h] = p.rect;
    // Inside the beveled edge, between the screws.
    const [x0, x1, y0, y1] = [x + 4, x + 20, y + 24, y + h - 24];
    const plate = colors(img, x0, y0, x1, y1);
    check(plate.size >= STEPS, `${view}: ${plate.size} colors in the ${key} plate`);
    let [across, along] = [0, 0];
    for (let py = y0; py < y1; py++) {
      for (let i = x0; i < x1; i++) {
        const l = luminance(px(img, i, py));
        across += Math.abs(l - luminance(px(img, i, py + 1)));
        along += Math.abs(l - luminance(px(img, i + 1, py)));
      }
    }
    if (key === "device") check(across >= GRAIN * along, `${view}: ${key} grain ratio ${(across / along).toFixed(1)}`);
    // The title's ink is the color in its box that is furthest from the plate.
    const least = (ink: number) => Math.min(...[...plate].map((c) => contrast(c, ink)));
    const title = Math.max(...[...colors(img, x + 24, y + 24, x + 120, y + 44)].map(least));
    check(title >= CONTRAST, `${view}: ${key} title contrast ${title.toFixed(1)}`);
  }
}

if (seen.length > 1) {
  const [a, b] = seen;
  const share = a.filter((c, i) => c !== b[i]).length / a.length;
  check(share >= SCENE_SHARE, `the scene behind the dither panel changes ${(share * 100).toFixed(1)} % of its padding`);
}

const picked = readJson<Panel[]>(`${views[0]}-picked`, "ui.json");
check(picked.some((p) => p.key === "motor-info" && p.rect), "the click opened no motor panel");

const f = (s: Stats) => `p50 ${s.p50.toFixed(1)}, p95 ${s.p95.toFixed(1)}, max ${s.max.toFixed(1)} ms`;
for (const view of views) {
  const t = readJson<{ frames: number; frame_ms: Stats; ui_paint_ms: Stats }>(view, "timing.json");
  check(t.frame_ms.p95 <= Number(args["frame-p95"]), `${view}: frame p95 ${t.frame_ms.p95.toFixed(1)} ms > ${args["frame-p95"]}`);
  check(t.ui_paint_ms.p95 <= Number(args["paint-p95"]), `${view}: UI paint p95 ${t.ui_paint_ms.p95.toFixed(1)} ms > ${args["paint-p95"]}`);
  check(t.ui_paint_ms.max <= Number(args["paint-max"]), `${view}: UI paint max ${t.ui_paint_ms.max.toFixed(1)} ms > ${args["paint-max"]}`);
  console.log(`${view}: ${t.frames} frames: frame ${f(t.frame_ms)}; UI paint ${f(t.ui_paint_ms)}`);
}
console.log(`surfaces: ${[...surfaces].map(([k, c]) => `${k} ${hex(c)}`).join(", ")}`);
if (errors.length) {
  console.error(errors.map((e) => `FAIL: ${e}`).join("\n"));
  Deno.exit(1);
}
console.log("panel styles ok");
