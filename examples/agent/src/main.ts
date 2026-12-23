// A supervisor of line 0 in a running twin, and the plant that it looks after. Every
// CYCLE_S seconds another machine fails for FAULT_S seconds.
//
//   node src/main.ts [--url http://127.0.0.1:8320] [--claude] [--model claude-opus-5-6] [--quiet]
//
// --claude lets Claude do the work, which costs money; without it, the rules in supervisor.ts do.
// Type a question and Enter to ask the agent.

import { createInterface } from "node:readline";
import { parseArgs } from "node:util";
import { start } from "@digital-twin-rs/agent";
import { claude } from "@digital-twin-rs/agent/claude";
import { Plant } from "./plant.ts";
import { supervisor } from "./supervisor.ts";

const CYCLE_S = 90;
const FAULT_S = 50;
/** Machines of line 0, in the order in which they fail. The first is in the demo's camera view. */
const ORDER = [2, 3, 1, 4];

const { values } = parseArgs({
  options: {
    url: { type: "string", default: "http://127.0.0.1:8320" },
    claude: { type: "boolean", default: false },
    model: { type: "string" },
    quiet: { type: "boolean", default: false },
  },
});
const { url, model } = values;

const agent = supervisor({
  line: "line/0",
  ...(values.claude && { model: claude(model === undefined ? {} : { model }) }),
});
const running = await start(agent, {
  url,
  onReport: ({ text }) => console.log(`\n${agent.name}: ${text}\n`),
  ...(values.quiet && { log: () => {} }),
});

const plant = new Plant(url);
let turn = 0;
function next(): void {
  const machine = ORDER[turn % ORDER.length]!;
  turn += 1;
  plant.fail(machine);
  setTimeout(() => plant.repair(machine), FAULT_S * 1000);
}
setTimeout(next, 5000);
const cycle = setInterval(next, CYCLE_S * 1000);

const input = createInterface({ input: process.stdin });
input.on("line", (line) => {
  // The report also goes to onReport, which prints it.
  if (line.trim()) running.ask(line.trim()).catch((e: unknown) => console.error(String(e)));
});

async function stop(): Promise<void> {
  clearInterval(cycle);
  plant.stop();
  await running.stop();
  process.exit(0);
}
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
