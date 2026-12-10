// Streams synthetic signals to a dt-runtime over its WebSocket, for the example bindings in
// crates/dt-runtime/documents/factory.json.
//
//   deno run --allow-net scripts/signal-gen.ts [--url ws://127.0.0.1:8320/v1/stream]
//     [--motors 200] [--cabinets 120] [--hz 10] [--seconds 0 (run until stopped)]
//
// Motor temperatures swing between 25 and 95 degC with a different phase per motor, so they cross
// the 60 and 80 thresholds; each cabinet raises its alarm about 10% of the time and has its door
// open about a third of the time.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url"],
  default: { url: "ws://127.0.0.1:8320/v1/stream", motors: 200, cabinets: 120, hz: 10, seconds: 0 },
});
const motors = Number(args.motors);
const cabinets = Number(args.cabinets);
const hz = Number(args.hz);
const seconds = Number(args.seconds);

// Golden-ratio phases spread the motors evenly over the cycle.
const phase = (i: number) => (i * 0.6180339887 % 1) * 2 * Math.PI;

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
    const samples = [];
    for (let i = 0; i < motors; i++) {
      samples.push({ path: `line/motor/${i}/temp`, value: 60 + 35 * Math.sin(0.25 * t + phase(i)) });
    }
    for (let i = 0; i < cabinets; i++) {
      samples.push({ path: `line/cabinet/${i}/alarm`, value: Math.sin(0.15 * t + 3 * phase(i)) > 0.95 ? 1 : 0 });
      samples.push({ path: `line/cabinet/${i}/door`, value: Math.sin(0.05 * t + 5 * phase(i)) > 0.5 ? 1 : 0 });
    }
    ws.send(JSON.stringify({ type: "write", samples }));
    if (++frames % (hz * 5) === 0) console.log(`t=${t.toFixed(0)}s, ${samples.length} signals per frame`);
    if (seconds > 0 && t >= seconds) {
      clearInterval(timer);
      ws.close();
    }
  }, 1000 / hz);
};
