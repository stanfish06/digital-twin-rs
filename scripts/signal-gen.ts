// Streams synthetic signals to a dt-runtime over its WebSocket.
//
//   deno run --allow-net scripts/signal-gen.ts [--url ws://127.0.0.1:8320/v1/stream]
//     [--mode factory|launch|scifi|particles|site] [--hz 10] [--seconds 0 (run until stopped)]
//     factory:   [--motors 200] [--cabinets 120] [--agvs 2] [--robots 40]
//     launch:    [--met -15 (mission clock at start, seconds)] [--rate 1 (clock speed)]
//     scifi:     factory signals plus plant command-deck telemetry (clock, OEE, power, cell 2)
//     particles: factory motor temperatures plus HVAC supply wind/turbulence and exhaust thermal plumes
//     site:      factory signals plus the state of each production line [--lines 8] and the power of
//                each building of a second site [--buildings 5]
//
// factory (crates/dt-runtime/documents/factory.json): motor temperatures swing between 25 and
// 95 degC with a different phase per motor, so they cross the 60 and 80 thresholds; each cabinet
// raises its alarm about 10% of the time and has its door open about a third of the time; the
// belt speed varies around 0.8 m/s; AGVs drive loops in the floor strips next to the middle
// line and publish their position, the next waypoints of their plan, speed, battery and state;
// each robot runs a 10 s pick-and-place cycle on its six joints (degrees from the rest pose).
//
// launch (crates/dt-runtime/documents/launch.json): a two-stage flight profile under the
// `launch/` prefix: mission clock, speed, altitude, acceleration, propellant and engine state.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "mode"],
  default: {
    url: "ws://127.0.0.1:8320/v1/stream",
    mode: "factory",
    motors: 200,
    cabinets: 120,
    agvs: 2,
    robots: 40,
    lines: 8,
    buildings: 5,
    hz: 10,
    seconds: 0,
    met: -15,
    rate: 1,
  },
});
const motors = Number(args.motors);
const cabinets = Number(args.cabinets);
const agvs = Number(args.agvs);
const robots = Number(args.robots);
const lines = Number(args.lines);
const buildings = Number(args.buildings);
const hz = Number(args.hz);
const seconds = Number(args.seconds);
const metStart = Number(args.met);
const rate = Number(args.rate);

type Sample = { path: string; value: number };

// Golden-ratio phases spread the motors evenly over the cycle.
const phase = (i: number) => (i * 0.6180339887 % 1) * 2 * Math.PI;

// AGV loops: rounded rectangles in the floor strips below and above the middle line (origin
// 76, 56 in the default 20 000-part scene): [x0, x1, y0, y1] in meters.
const loops = [
  [74, 138, 47.4, 50.2],
  [74, 138, 62.6, 65.6],
];
const AGV_SPEED = 1.6; // m/s
const PLAN_POINTS = 6;
const PLAN_STEP = 2.5; // m between plan waypoints

/** Point at arc length s along a loop, counter-clockwise, with half-circle ends. */
function onLoop(l: number[], s: number): [number, number] {
  const [x0, x1, y0, y1] = l;
  const r = (y1 - y0) / 2;
  const cy = y0 + r;
  const straight = x1 - x0 - 2 * r;
  const total = 2 * straight + 2 * Math.PI * r;
  s = ((s % total) + total) % total;
  if (s < straight) return [x0 + r + s, y0];
  s -= straight;
  if (s < Math.PI * r) {
    const a = -Math.PI / 2 + s / r;
    return [x1 - r + r * Math.cos(a), cy + r * Math.sin(a)];
  }
  s -= Math.PI * r;
  if (s < straight) return [x1 - r - s, y1];
  s -= straight;
  const a = Math.PI / 2 + s / r;
  return [x0 + r + r * Math.cos(a), cy + r * Math.sin(a)];
}

function factory(t: number): Sample[] {
  const samples: Sample[] = [];
  for (let i = 0; i < motors; i++) {
    samples.push({ path: `line/motor/${i}/temp`, value: 60 + 35 * Math.sin(0.25 * t + phase(i)) });
  }
  for (let i = 0; i < cabinets; i++) {
    samples.push({ path: `line/cabinet/${i}/alarm`, value: Math.sin(0.15 * t + 3 * phase(i)) > 0.95 ? 1 : 0 });
    samples.push({ path: `line/cabinet/${i}/door`, value: Math.sin(0.05 * t + 5 * phase(i)) > 0.5 ? 1 : 0 });
  }
  // Joint amplitudes in degrees; base yaw first, wrist last.
  const reach = [70, 25, -30, 40, 30, 60];
  for (let i = 0; i < robots; i++) {
    const a = (2 * Math.PI * t) / 10 + phase(i);
    reach.forEach((amp, j) => {
      samples.push({ path: `robot/${i}/j${j}`, value: amp * Math.sin(a + 0.4 * j) });
    });
  }
  samples.push({ path: "line/belt/speed", value: 0.8 + 0.3 * Math.sin(0.1 * t) });
  for (let i = 0; i < agvs; i++) {
    const l = loops[i % loops.length];
    // Every 40 s an AGV waits 6 s (blocked), then drives on.
    const tt = t + 13 * i;
    const cycle = tt % 40;
    const blocked = cycle > 34;
    const driven = Math.floor(tt / 40) * 34 + Math.min(cycle, 34);
    const s = driven * AGV_SPEED + 20 * i;
    const [x, y] = onLoop(l, s);
    samples.push({ path: `agv/${i}/x`, value: x });
    samples.push({ path: `agv/${i}/y`, value: y });
    samples.push({ path: `agv/${i}/speed`, value: blocked ? 0 : AGV_SPEED + 0.05 * Math.sin(3 * t + i) });
    samples.push({ path: `agv/${i}/battery`, value: 95 - ((t / 6 + 30 * i) % 70) });
    samples.push({ path: `agv/${i}/state`, value: blocked ? 2 : 1 });
    for (let k = 0; k < PLAN_POINTS; k++) {
      const [px, py] = onLoop(l, s + k * PLAN_STEP);
      samples.push({ path: `agv/${i}/plan/${k}/x`, value: px });
      samples.push({ path: `agv/${i}/plan/${k}/y`, value: py });
    }
  }
  return samples;
}

// Two-stage flight: stage 1 burns to MECO at 150 s and separates at 153 s; stage 2 starts at
// 160 s and burns to SECO at 510 s. Speeds in km/h, altitudes in km.
const MECO = 150, SEP = 153, SES = 160, SECO = 510;
function launch(met: number): Sample[] {
  const t = Math.max(0, met);
  const tb = Math.min(t, MECO);
  const s1v = 8 * tb + 0.06 * tb * tb; // m/s during the burn
  const s1alt = (4 * tb * tb + 0.02 * tb ** 3) / 1000 * 0.55;
  const mecoV = 8 * MECO + 0.06 * MECO * MECO;
  const mecoAlt = (4 * MECO ** 2 + 0.02 * MECO ** 3) / 1000 * 0.55;
  let s1speed = s1v, s1altNow = s1alt;
  if (t > MECO) {
    const d = t - MECO;
    s1speed = Math.max(600, mecoV - 9 * d);
    s1altNow = mecoAlt + (mecoV * 0.5 * d - 4.5 * d * d * 0.5) / 1000 * 0.55;
    s1altNow = Math.max(0, s1altNow);
  }
  const d2 = Math.max(0, Math.min(t, SECO) - SES);
  const s2speed = t < SEP ? s1v : mecoV + 11 * d2 + 0.008 * d2 * d2;
  const s2alt = t < SEP ? s1alt : mecoAlt + 124 * (1 - Math.exp(-d2 / 120)) + (t - SEP) * 0.05;
  const s1burn = met >= 0 && met < MECO;
  const s2burn = met >= SES && met < SECO;
  const accel = s1burn ? (8 + 0.12 * tb) / 9.81 : s2burn ? (11 + 0.016 * d2) / 9.81 : 0;
  return [
    { path: "launch/met", value: met },
    { path: "launch/s1/speed", value: s1speed * 3.6 },
    { path: "launch/s1/alt", value: s1altNow },
    { path: "launch/s2/speed", value: s2speed * 3.6 },
    { path: "launch/s2/alt", value: s2alt },
    { path: "launch/accel", value: accel },
    { path: "launch/s1/engines", value: s1burn ? 9 : met < 0 && met > -3 ? 9 : 0 },
    { path: "launch/s2/engine", value: s2burn ? 1 : 0 },
    { path: "launch/s1/lox", value: met < 0 ? 100 : Math.max(4, 100 - 96 * tb / MECO) },
    { path: "launch/s1/rp1", value: met < 0 ? 100 : Math.max(5, 100 - 95 * tb / MECO) },
    { path: "launch/s2/lox", value: 100 - 97 * d2 / (SECO - SES) },
    { path: "launch/s2/rp1", value: 100 - 96 * d2 / (SECO - SES) },
    { path: "launch/qbar", value: s1burn ? 35 * Math.exp(-((met - 62) ** 2) / 900) : 0 },
  ];
}

// Futuristic factory command deck (crates/dt-runtime/documents/scifi.json): extends the factory
// signals with plant-wide OEE, grid power, thermal envelope, shift timeline and cell 02 metrics.
function scifi(t: number): Sample[] {
  const samples = factory(t);
  const belt = 0.8 + 0.3 * Math.sin(0.1 * t);
  const coreTemp = 58 + 14 * Math.sin(0.18 * t) + 4 * Math.cos(0.47 * t);
  const cell2Temp = 64 + 16 * Math.sin(0.22 * t + 0.9);
  const cell2Load = 68 + 18 * Math.sin(0.31 * t + 0.4);
  const oee = 89.4 + 4.8 * Math.sin(0.14 * t + 0.5);
  const powerKw = 315 + 52 * Math.sin(0.16 * t) + 18 * Math.cos(0.55 * t);
  const throughput = 112 + 22 * (belt - 0.5) + 4 * Math.sin(0.4 * t);
  const agvBlocked = ((t % 40) > 34) || (((t + 13) % 40) > 34);
  const plantStatus = cell2Temp > 82 ? 2 : cell2Temp > 72 ? 1 : 0;
  samples.push(
    { path: "plant/clock", value: 14 * 3600 + 32 * 60 + t },
    { path: "plant/shift/clock", value: (255 + t * 4) % 600 },
    { path: "plant/oee", value: oee },
    { path: "plant/power_kw", value: powerKw },
    { path: "plant/core_temp", value: coreTemp },
    { path: "plant/throughput", value: throughput },
    { path: "plant/status", value: plantStatus },
    { path: "plant/robotics_status", value: 1 },
    { path: "plant/agv_status", value: agvBlocked ? 2 : 1 },
    { path: "plant/cell/2/temp", value: cell2Temp },
    { path: "plant/cell/2/load", value: cell2Load },
  );
  return samples;
}

// Airflow & thermal plume simulation (crates/dt-runtime/documents/particles.json): drives HVAC
// intake wind, cross-breeze, curl turbulence and thermal exhaust temperatures alongside motor heat.
function particles(t: number): Sample[] {
  const samples = factory(t);
  const wind = 3.6 + 1.1 * Math.sin(0.35 * t);
  const cross = 0.25 + 0.35 * Math.cos(0.22 * t);
  const turb = 1.15 + 0.35 * Math.sin(0.5 * t + 0.7);
  const exhaustTemp = 84.0 + 10.0 * Math.sin(0.28 * t);
  samples.push(
    { path: "hvac/supply/wind", value: wind },
    { path: "hvac/supply/cross", value: cross },
    { path: "hvac/supply/turb", value: turb },
    { path: "hvac/supply/temp", value: 19.0 },
    { path: "hvac/ambient/temp", value: 21.0 },
    { path: "hvac/exhaust/temp", value: exhaustTemp },
  );
  return samples;
}

// Production lines (crates/dt-runtime/documents/site.json): 0 stopped, 1 running, 2 fault. Most run;
// every 8 s another line has a fault and the one two places on stands still. The power of the buildings
// (documents/site-scan.json) swings between 0 and 100 kW in steps of 5.
function site(t: number): Sample[] {
  const samples = factory(t);
  const turn = Math.floor(t / 8);
  for (let i = 0; i < lines; i++) {
    const at = (i + 3 * turn) % lines;
    samples.push({ path: `line/${i}/state`, value: at === 2 ? 2 : at === 4 ? 0 : 1 });
  }
  for (let i = 0; i < buildings; i++) {
    samples.push({ path: `site/${i}/power`, value: 5 * Math.round(10 + 10 * Math.sin(0.1 * t + phase(i))) });
  }
  return samples;
}

const ws = new WebSocket(args.url);
ws.onerror = (e) => {
  console.error("websocket error", (e as ErrorEvent).message ?? e);
  Deno.exit(1);
};
ws.onclose = () => Deno.exit(0);
ws.onopen = () => {
  ws.send(JSON.stringify({ type: "hello", role: "producer" }));
  const start = performance.now();
  let frames = 0;
  const timer = setInterval(() => {
    const t = (performance.now() - start) / 1000;
    const samples = args.mode === "launch"
      ? launch(metStart + t * rate)
      : args.mode === "scifi"
      ? scifi(t)
      : args.mode === "particles"
      ? particles(t)
      : args.mode === "site"
      ? site(t)
      : factory(t);
    ws.send(JSON.stringify({ type: "write", samples }));
    if (++frames % (hz * 5) === 0) console.log(`t=${t.toFixed(0)}s, ${samples.length} signals per frame`);
    if (seconds > 0 && t >= seconds) {
      clearInterval(timer);
      ws.close();
    }
  }, 1000 / hz);
};
