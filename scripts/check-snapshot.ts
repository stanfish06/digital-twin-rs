// Checks the snapshot API of a running dt-runtime started with --parts and --render (record D34),
// the way an external program would use it, and measures shot times.
//
//   deno run --allow-net --allow-write scripts/check-snapshot.ts [--url http://127.0.0.1:8322]
//     [--out shots/snapshot] [--robot line/0/robot/0] [--line line/0] [--width 1280] [--height 720]
//     [--free] [--wait]
//
// --free exits 1 when something already answers at --url. --wait only waits until the renderer
// reports ready (or failed), then exits. Otherwise the run needs signal-gen writing factory
// signals and checks:
// - GET /v1/snapshots lists the scene's named views; named views render at the asked size and are
//   not blank
// - a fitted robot with the other parts hidden, from two directions: every pixel that differs
//   from the empty background (the same camera with nothing drawn) lies in the reported subject
//   rectangle, the robot covers most of that rectangle, and the fit centers it and fills the image
//   to the margin on one axis
// - the robot moves: two shots a second apart from the same camera differ inside the rectangle,
//   and the second carries a later signal epoch
// - highlight changes most of a static subject's pixels; fade leaves almost no saturated color
//   outside the line
// - the subject is the walk: x-dt-parts equals the parts /v1/model/nodes lists for the same root
//   and depth
// - a camera looking straight down (along the renderer's up axis) draws the line
// - a bound motor shows the binding color the model API reports for it (nearest of the
//   document's motor colors by hue)
// - bad requests answer with their error codes
// It writes the PNGs and OUT/snapshot.json (shot times, rectangles, coverage).

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "out", "robot", "line"],
  boolean: ["wait", "free"],
  default: {
    url: "http://127.0.0.1:8322",
    out: "shots/snapshot",
    robot: "line/0/robot/0",
    line: "line/0",
    width: 1280,
    height: 720,
  },
});
const base = args.url.replace(/\/$/, "");
const W = Number(args.width);
const H = Number(args.height);
const ROBOT = args.robot;
const LINE = args.line;

// A channel differing by more than this from the background counts as drawn.
const DIFF = 24;
// Pixels drawn outside the subject rectangle (grown by EDGE px) may be at most this share of the
// drawn pixels: anti-aliasing and soft edges.
const EDGE = 2;
const OUTSIDE_SHARE = 0.002;
// The drawn pixels' box must span this much of the rectangle on each axis.
const FILL = 0.6;
// The fit's default margin (1.1) leaves the subject this share of the image on its longer axis.
const FIT_SPAN = 0.85;
// The fit's rectangle center may sit this share of the image off center.
const CENTER_TOL = 0.03;
// Pixels that must change between two robot shots a second apart.
const MOVED_PX = 200;
// Saturation above which a pixel counts as colored.
const COLORED = 0.35;
// Fade must leave at most this share of the colored pixels "show" has outside the subject.
const FADE_LEFT = 0.25;
// A top-down shot of the line must draw at least this share of the image.
const TOP_DRAWN = 0.02;
const WAIT_S = 180;
// Each request, body included, must finish within this.
const REQUEST_S = 60;
const deadline = (s = REQUEST_S) => AbortSignal.timeout(s * 1000);

type Cam = { eye: number[]; target: number[]; fov_y_deg: number };
type Image = { w: number; h: number; data: Uint8Array };
type Shot = {
  status: number;
  error?: { code: string; message: string };
  bytes?: Uint8Array;
  img?: Image;
  camera?: Cam;
  rect?: number[] | null;
  parts?: number | null;
  epoch?: number;
  renderMs?: number;
  wallMs: number;
};

const failures: string[] = [];
const check = (ok: boolean, what: string) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

async function getJson(path: string, timeoutS = REQUEST_S): Promise<{ status: number; body: any }> {
  const r = await fetch(base + path, { signal: deadline(timeoutS) });
  const text = await r.text();
  try {
    return { status: r.status, body: JSON.parse(text) };
  } catch {
    return { status: r.status, body: text };
  }
}

if (args.free) {
  try {
    await fetch(base + "/v1/snapshots", { signal: deadline(5) }).then((r) => r.body?.cancel());
    console.error(`something already serves ${base}; stop it or pick another SNAPSHOT_API`);
    Deno.exit(1);
  } catch (e) {
    // A refused connection means the port is free; a listener that does not answer is not.
    if (e instanceof DOMException && e.name === "TimeoutError") {
      console.error(`something listens at ${base} but does not answer; stop it or pick another SNAPSHOT_API`);
      Deno.exit(1);
    }
    Deno.exit(0);
  }
}

if (args.wait) {
  const end = Date.now() + WAIT_S * 1000;
  for (;;) {
    try {
      const r = await getJson("/v1/snapshots", Math.max(1, Math.min(5, (end - Date.now()) / 1000)));
      if (r.body?.status === "ready") Deno.exit(0);
      if (r.body?.status === "failed" || r.status === 503) {
        console.error(`renderer not available: ${JSON.stringify(r.body)}`);
        Deno.exit(1);
      }
    } catch {
      // not listening yet, or no answer within the remaining time
    }
    if (Date.now() > end) {
      console.error(`renderer at ${base} not ready after ${WAIT_S}s`);
      Deno.exit(1);
    }
    await new Promise((r) => setTimeout(r, 250));
  }
}

// Decodes the 8-bit RGBA, non-interlaced PNGs the runtime writes.
async function decodePng(bytes: Uint8Array): Promise<Image> {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let off = 8;
  let w = 0;
  let h = 0;
  const idat: Uint8Array[] = [];
  while (off < bytes.length) {
    const len = dv.getUint32(off);
    const type = String.fromCharCode(...bytes.subarray(off + 4, off + 8));
    if (type === "IHDR") {
      w = dv.getUint32(off + 8);
      h = dv.getUint32(off + 12);
      if (bytes[off + 16] !== 8 || bytes[off + 17] !== 6 || bytes[off + 20] !== 0) {
        throw new Error("expected 8-bit RGBA without interlace");
      }
    } else if (type === "IDAT") {
      idat.push(bytes.subarray(off + 8, off + 8 + len));
    } else if (type === "IEND") {
      break;
    }
    off += 12 + len;
  }
  const raw = new Uint8Array(
    await new Response(new Blob(idat).stream().pipeThrough(new DecompressionStream("deflate"))).arrayBuffer(),
  );
  const stride = w * 4;
  const out = new Uint8Array(h * stride);
  for (let y = 0; y < h; y++) {
    const filter = raw[y * (stride + 1)];
    const src = y * (stride + 1) + 1;
    const dst = y * stride;
    for (let x = 0; x < stride; x++) {
      const a = x >= 4 ? out[dst + x - 4] : 0;
      const b = y > 0 ? out[dst - stride + x] : 0;
      const c = x >= 4 && y > 0 ? out[dst - stride + x - 4] : 0;
      let v = raw[src + x];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      out[dst + x] = v & 255;
    }
  }
  return { w, h, data: out };
}

async function shoot(body: Record<string, unknown>, name?: string): Promise<Shot> {
  const t0 = performance.now();
  const r = await fetch(base + "/v1/snapshots", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    signal: deadline(),
  });
  if (r.status !== 200) {
    const j = await r.json().catch(() => null);
    return { status: r.status, error: j?.error, wallMs: performance.now() - t0 };
  }
  const bytes = new Uint8Array(await r.arrayBuffer());
  const wallMs = performance.now() - t0;
  const h = r.headers;
  const rect = h.get("x-dt-subject");
  const parts = h.get("x-dt-parts");
  if (name) await Deno.writeFile(`${args.out}/${name}.png`, bytes);
  return {
    status: 200,
    bytes,
    img: await decodePng(bytes),
    camera: JSON.parse(h.get("x-dt-camera") ?? "null"),
    rect: rect ? rect.split(",").map(Number) : null,
    parts: parts === null ? null : Number(parts),
    epoch: Number(h.get("x-dt-epoch")),
    renderMs: Number(h.get("x-dt-render-ms")),
    wallMs,
  };
}

const size = { width: W, height: H };

// Pixels where a and b differ by more than DIFF in some channel, with their box.
function diff(a: Image, b: Image) {
  const mask = new Uint8Array(a.w * a.h);
  let count = 0;
  let [x0, y0, x1, y1] = [a.w, a.h, 0, 0];
  for (let i = 0, p = 0; p < mask.length; p++, i += 4) {
    const d = Math.max(
      Math.abs(a.data[i] - b.data[i]),
      Math.abs(a.data[i + 1] - b.data[i + 1]),
      Math.abs(a.data[i + 2] - b.data[i + 2]),
    );
    if (d > DIFF) {
      mask[p] = 1;
      count++;
      const x = p % a.w;
      const y = (p / a.w) | 0;
      x0 = Math.min(x0, x);
      y0 = Math.min(y0, y);
      x1 = Math.max(x1, x + 1);
      y1 = Math.max(y1, y + 1);
    }
  }
  return { mask, count, box: count ? [x0, y0, x1, y1] : null };
}

function hsv(r: number, g: number, b: number): [number, number, number] {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  let hue = 0;
  if (d > 0) {
    if (max === r) hue = ((g - b) / d) % 6;
    else if (max === g) hue = (b - r) / d + 2;
    else hue = (r - g) / d + 4;
    hue *= 60;
    if (hue < 0) hue += 360;
  }
  return [hue, max === 0 ? 0 : d / max, max / 255];
}

const hueOf = (hex: string) => hsv(parseInt(hex.slice(1, 3), 16), parseInt(hex.slice(3, 5), 16), parseInt(hex.slice(5, 7), 16))[0];
const hueGap = (a: number, b: number) => Math.min(Math.abs(a - b), 360 - Math.abs(a - b));

// Count of the walk's parts for root and depth.
async function walkParts(root: string, depth?: number) {
  let path = `/v1/model/nodes?root=${encodeURIComponent(root)}&limit=20000${depth === undefined ? "" : `&depth=${depth}`}`;
  let n = 0;
  for (;;) {
    const r = await getJson(path);
    if (r.status !== 200) throw new Error(`walk ${root}: ${r.status} ${JSON.stringify(r.body)}`);
    n += r.body.nodes.filter((x: { kind: string }) => x.kind === "part").length;
    if (!r.body.next) return n;
    path = `/v1/model/nodes?cursor=${r.body.next}`;
  }
}

Deno.mkdirSync(args.out, { recursive: true });
const report: Record<string, unknown> = { url: base, width: W, height: H };

// Views.
const status = await getJson("/v1/snapshots");
const views: string[] = (status.body?.views ?? []).map((v: { name: string }) => v.name);
check(
  status.status === 200 && status.body.status === "ready" && ["overview", "aisle", "closeup", "mezzanine"].every((v) => views.includes(v)),
  `the renderer is ready and lists the named views (${views.join(", ")})`,
);
for (const [name, body] of [
  ["closeup", { view: "closeup", overlays: true }],
  ["overview", { view: "overview" }],
] as const) {
  const s = await shoot({ ...body, ...size }, name);
  let spread = 0;
  if (s.img) {
    const lum = [];
    for (let i = 0; i < s.img.data.length; i += 4 * 97) lum.push(s.img.data[i] + s.img.data[i + 1] + s.img.data[i + 2]);
    const mean = lum.reduce((a, b) => a + b, 0) / lum.length;
    spread = Math.sqrt(lum.reduce((a, b) => a + (b - mean) ** 2, 0) / lum.length) / 3;
  }
  check(
    s.status === 200 && s.img?.w === W && s.img?.h === H && spread > 10,
    `view ${name}: ${s.img?.w}x${s.img?.h}, luminance spread ${spread.toFixed(1)}, ${s.renderMs} ms`,
  );
}

// A fitted robot alone, from two directions, against the empty background from the same camera.
const robotParts = await walkParts(ROBOT);
const fits: Record<string, unknown>[] = [];
let robotCam: Cam | undefined;
let robotRect: number[] | undefined;
let robotShot: Shot | undefined;
for (const [k, fit] of [[0, { yaw: -120, pitch: 30 }], [1, { yaw: 150, pitch: 20 }]] as const) {
  const s = await shoot({ root: ROBOT, others: "hide", fit, ...size }, `robot-${k}`);
  const bg = await shoot({ root: "hall", depth: 0, others: "hide", camera: s.camera, ...size }, `robot-${k}-background`);
  if (s.status !== 200 || bg.status !== 200 || !s.rect) {
    check(false, `robot ${k}: shots answered ${s.status} ${JSON.stringify(s.error)} and ${bg.status}`);
    continue;
  }
  if (k === 0) {
    robotCam = s.camera;
    robotRect = s.rect;
    robotShot = s;
  }
  const d = diff(s.img!, bg.img!);
  const [x0, y0, x1, y1] = s.rect;
  let outside = 0;
  for (let p = 0; p < d.mask.length; p++) {
    if (!d.mask[p]) continue;
    const x = p % W;
    const y = (p / W) | 0;
    if (x < x0 - EDGE || x >= x1 + EDGE || y < y0 - EDGE || y >= y1 + EDGE) outside++;
  }
  const [bx0, by0, bx1, by1] = d.box ?? [0, 0, 0, 0];
  const fillX = (bx1 - bx0) / (x1 - x0);
  const fillY = (by1 - by0) / (y1 - y0);
  const span = Math.max((x1 - x0) / W, (y1 - y0) / H);
  const off = Math.max(Math.abs((x0 + x1) / 2 - W / 2) / W, Math.abs((y0 + y1) / 2 - H / 2) / H);
  fits.push({ fit, rect: s.rect, drawn: d.count, outside, fill: [+fillX.toFixed(3), +fillY.toFixed(3)], span: +span.toFixed(3), off: +off.toFixed(4) });
  check(s.parts === robotParts && bg.parts === 0, `robot ${k}: x-dt-parts ${s.parts} equals the walk's ${robotParts} parts; the background has 0`);
  check(d.count > 0 && outside <= OUTSIDE_SHARE * d.count, `robot ${k}: ${d.count} drawn px, ${outside} outside the reported rectangle ${s.rect}`);
  check(fillX >= FILL && fillY >= FILL, `robot ${k}: the robot spans ${(fillX * 100).toFixed(0)}% x ${(fillY * 100).toFixed(0)}% of its rectangle`);
  check(span >= FIT_SPAN && off <= CENTER_TOL, `robot ${k}: the fit fills ${(span * 100).toFixed(0)}% of the image on its longer axis, ${(off * 100).toFixed(1)}% off center`);
}
report.fits = fits;

// Motion: the same camera a second later.
if (robotCam && robotRect && robotShot) {
  await new Promise((r) => setTimeout(r, 1000));
  const later = await shoot({ root: ROBOT, others: "hide", camera: robotCam, ...size }, "robot-later");
  if (later.status === 200) {
    const d = diff(robotShot.img!, later.img!);
    check(
      d.count >= MOVED_PX && later.epoch! > robotShot.epoch!,
      `the robot moved: ${d.count} px changed in 1 s, epoch ${robotShot.epoch} -> ${later.epoch}`,
    );
    report.moved_px = d.count;
  } else {
    check(false, `robot later: ${later.status} ${JSON.stringify(later.error)}`);
  }
}

// Highlight tints the subject. The hall structure has no motion or bindings, so only the
// highlight changes its pixels between the two shots.
const plain = await shoot({ root: "hall/structure", others: "hide", ...size }, "structure");
const lit = await shoot({ root: "hall/structure", others: "hide", highlight: true, camera: plain.camera, ...size }, "structure-highlight");
const empty = await shoot({ root: "hall", depth: 0, others: "hide", camera: plain.camera, ...size });
if (plain.status === 200 && lit.status === 200 && empty.status === 200) {
  const drawn = diff(plain.img!, empty.img!).count;
  const tinted = diff(plain.img!, lit.img!).count;
  check(drawn > 0 && tinted >= 0.5 * drawn, `highlight changes ${tinted} of the structure's ${drawn} drawn px`);
} else {
  check(false, `structure shots: ${plain.status} ${lit.status} ${empty.status}`);
}

// Fade versus show for the line, and the subject is the walk at a depth.
const lineParts = await walkParts(LINE);
const show = await shoot({ root: LINE, fit: { yaw: -100, pitch: 35 }, ...size }, "line-show");
const fade = await shoot({ root: LINE, others: "fade", camera: show.camera, ...size }, "line-fade");
if (show.status === 200 && fade.status === 200 && show.rect) {
  const colored = (s: Shot) => {
    const [x0, y0, x1, y1] = show.rect!;
    let n = 0;
    for (let i = 0, p = 0; p < W * H; p++, i += 4) {
      const x = p % W;
      const y = (p / W) | 0;
      if (x >= x0 && x < x1 && y >= y0 && y < y1) continue;
      if (hsv(s.img!.data[i], s.img!.data[i + 1], s.img!.data[i + 2])[1] > COLORED) n++;
    }
    return n;
  };
  const [cs, cf] = [colored(show), colored(fade)];
  check(show.parts === lineParts && fade.parts === lineParts, `line: x-dt-parts ${show.parts} equals the walk's ${lineParts} parts`);
  check(cs > 0 && cf <= FADE_LEFT * cs, `fade: ${cf} colored px outside the line, ${cs} with show`);
  report.fade = { colored_show: cs, colored_fade: cf };
} else {
  check(false, `line shots: ${show.status} ${fade.status}`);
}
const cut = await shoot({ root: LINE, depth: 3, others: "hide", view: "overview", ...size });
const cutParts = await walkParts(LINE, 3);
check(cut.status === 200 && cut.parts === cutParts && cutParts < lineParts, `line at depth 3: x-dt-parts ${cut.parts} equals the walk's ${cutParts}`);

// A camera looking straight down, along the renderer's up axis, still draws the line.
if (show.status === 200 && show.camera) {
  const t = show.camera.target;
  const dist = Math.hypot(...show.camera.eye.map((v, i) => v - t[i]));
  const top = { eye: [t[0], t[1], t[2] + dist], target: t };
  const s = await shoot({ root: LINE, others: "hide", camera: top, ...size }, "line-top");
  const bg = await shoot({ root: "hall", depth: 0, others: "hide", camera: top, ...size });
  if (s.status === 200 && bg.status === 200) {
    const drawn = diff(s.img!, bg.img!).count;
    check(drawn > TOP_DRAWN * W * H && !!s.rect, `top-down camera: ${drawn} px of the line drawn, rectangle ${s.rect}`);
  } else {
    check(false, `top-down shots: ${s.status} ${JSON.stringify(s.error)} and ${bg.status}`);
  }
}

// A bound motor shows the binding color the model API reports.
const doc = (await getJson("/v1/document")).body;
const motorBinding = (doc.bindings ?? []).find((b: { select?: { family?: string }; target: string }) => b.select?.family === "motor" && b.target === "color");
const palette: string[] = motorBinding ? [...motorBinding.map.thresholds.map((t: [number, string]) => t[1]), motorBinding.map.else] : [];
const stateOf = async (key: string) => {
  const r = await getJson(`/v1/model/nodes?root=${encodeURIComponent(key)}&depth=0&fields=state`);
  return r.body?.nodes?.[0]?.state?.color as string | null | undefined;
};
const lineNodes = await getJson(`/v1/model/nodes?root=${encodeURIComponent(LINE)}&limit=20000&fields=state`);
const motor = (lineNodes.body?.nodes ?? []).find((n: { family?: string; state?: { color: string | null } }) => n.family === "motor" && n.state?.color);
if (motor && palette.length) {
  const before = await stateOf(motor.key);
  const m = await shoot({ root: motor.key, others: "hide", ...size }, "motor");
  const after = await stateOf(motor.key);
  const bg = await shoot({ root: "hall", depth: 0, others: "hide", camera: m.camera, ...size });
  const hues: number[] = [];
  if (m.status === 200 && bg.status === 200) {
    const d = diff(m.img!, bg.img!);
    for (let i = 0, p = 0; p < d.mask.length; p++, i += 4) {
      if (!d.mask[p]) continue;
      const [hue, sat] = hsv(m.img!.data[i], m.img!.data[i + 1], m.img!.data[i + 2]);
      if (sat > 0.25) hues.push(hue);
    }
  } else {
    check(false, `motor shots: ${m.status} ${JSON.stringify(m.error)} and ${bg.status} ${JSON.stringify(bg.error)}`);
  }
  // Mean hue on the circle.
  const ang = Math.atan2(
    hues.reduce((a, x) => a + Math.sin((x * Math.PI) / 180), 0),
    hues.reduce((a, x) => a + Math.cos((x * Math.PI) / 180), 0),
  );
  const hue = ((ang * 180) / Math.PI + 360) % 360;
  const nearest = palette.reduce((best, c) => (hueGap(hueOf(c), hue) < hueGap(hueOf(best), hue) ? c : best));
  const reported = [before, after].filter(Boolean).map((c) => c!.slice(0, 7).toUpperCase());
  check(
    m.status === 200 && hues.length > 50 && reported.includes(nearest.toUpperCase()),
    `motor ${motor.key}: image hue ${hue.toFixed(0)} is nearest ${nearest}; the model API reports ${reported.join(" then ")}`,
  );
  report.motor = { key: motor.key, hue: +hue.toFixed(1), nearest, reported };
} else {
  check(false, `no bound motor with a color in ${LINE}`);
}

// Errors.
const post = async (body: string) => {
  const r = await fetch(base + "/v1/snapshots", { method: "POST", headers: { "content-type": "application/json" }, body, signal: deadline() });
  const j = await r.json().catch(() => null);
  return [r.status, j?.error?.code] as const;
};
for (const [body, want] of [
  ["not json", [422, "BAD_SNAPSHOT"]],
  [JSON.stringify({ colour: "red" }), [422, "BAD_SNAPSHOT"]],
  [JSON.stringify({ root: "no/such/node" }), [404, "NO_NODE"]],
  [JSON.stringify({ view: "no-such-view" }), [422, "BAD_VIEW"]],
  [JSON.stringify({ view: "closeup", width: 10000 }), [422, "BAD_SNAPSHOT"]],
  [JSON.stringify({ fit: {} }), [422, "BAD_SNAPSHOT"]],
  [JSON.stringify({ view: "closeup", camera: { eye: [0, 0, 5], target: [1, 1, 0] } }), [422, "BAD_SNAPSHOT"]],
  [JSON.stringify({ root: "hall", depth: 0 }), [422, "EMPTY_SUBJECT"]],
] as const) {
  const [s, code] = await post(body);
  check(s === want[0] && code === want[1], `${body} -> ${s} ${code}`);
}

// Shot times: views, and a robot alternating hidden and shown others (each restyles every part).
const times: number[] = [];
const walls: number[] = [];
for (let k = 0; k < 12; k++) {
  const body = k % 3 === 0 ? { view: "aisle" } : { root: ROBOT, others: k % 2 ? "hide" : "show" };
  const s = await shoot({ ...body, ...size });
  if (s.status === 200) {
    times.push(s.renderMs!);
    walls.push(s.wallMs);
  } else {
    check(false, `timed shot ${k} ${JSON.stringify(body)}: ${s.status} ${JSON.stringify(s.error)}`);
  }
}
const p50 = (v: number[]) => [...v].sort((a, b) => a - b)[Math.floor(v.length / 2)] ?? NaN;
report.render_ms_p50 = +p50(times).toFixed(1);
report.wall_ms_p50 = +p50(walls).toFixed(1);
report.render_ms_max = +Math.max(...times).toFixed(1);
report.failures = failures;
Deno.writeTextFileSync(`${args.out}/snapshot.json`, JSON.stringify(report, null, 2) + "\n");
console.log(`shots: render p50 ${report.render_ms_p50} ms (max ${report.render_ms_max}), request p50 ${report.wall_ms_p50} ms at ${W}x${H}`);
console.log(`report: ${args.out}/snapshot.json, images: ${args.out}/*.png`);
if (failures.length) {
  console.log(`${failures.length} failed`);
  Deno.exit(1);
}
