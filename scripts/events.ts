// Prints UI events from a dt-runtime, one JSON object per line.
//
//   deno run --allow-net scripts/events.ts [--url ws://127.0.0.1:8320/v1/stream]
//     [--types dt.*] [--count 0 (run until stopped)] [--seconds 0]
//
// --types takes comma-separated event types; a trailing * matches a prefix. With --count N the
// script exits 0 after N events; with --seconds S it exits 1 if fewer arrived by then.

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["url", "types"],
  default: { url: "ws://127.0.0.1:8320/v1/stream", types: "dt.*", count: 0, seconds: 0 },
});
const count = Number(args.count);
const seconds = Number(args.seconds);
let seen = 0;

const ws = new WebSocket(args.url);
ws.onerror = (e) => {
  console.error("websocket error", (e as ErrorEvent).message ?? e);
  Deno.exit(1);
};
ws.onopen = () => {
  ws.send(JSON.stringify({ type: "hello", role: "monitor", events: args.types.split(",") }));
  console.error(`listening for ${args.types} on ${args.url}`);
};
ws.onmessage = (m) => {
  if (typeof m.data !== "string") return;
  const msg = JSON.parse(m.data);
  if (msg.type === "event") {
    console.log(JSON.stringify(msg.event));
    if (count > 0 && ++seen >= count) Deno.exit(0);
  } else if (msg.type === "error") {
    console.error("server:", msg.message);
  }
};
if (seconds > 0) {
  setTimeout(() => {
    console.error(`timed out after ${seconds}s with ${seen} events`);
    Deno.exit(count > 0 && seen < count ? 1 : 0);
  }, seconds * 1000);
}
