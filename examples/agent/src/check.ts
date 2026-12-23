// Checks agents against a running dt-runtime with the example document and 20,000 parts. No model
// is called: one agent runs on rules, and the other has a scripted model.
//
//   node src/check.ts [--url http://127.0.0.1:8326] [--out ../../shots/agent]
//
// It checks that
// - a hot motor wakes the agent of its line once, soon after the hold time, and no other agent
// - the report names the motor and the cabinet in alarm, and reaches other clients of the twin
// - the marks stand at the motor and around the cabinet, and go when the motor has cooled
// - a click on a mark is answered, and a click in another layer is not
// - a motor without a cabinet alarm gets no invented cause
// - after a lost connection the agent wakes again
// - a model gets the wakes in its prompt, cannot leave the scope, and is told what is wrong with a
//   shape
// - the tools take the same fields as those of the runtime's MCP server
// - an agent that stops removes what it drew
// It writes the log of both agents and the measured times to OUT.

import { mkdirSync, writeFileSync } from "node:fs";
import { type Socket, connect, createServer } from "node:net";
import { parseArgs } from "node:util";
import {
  type LogEntry,
  type Model,
  type ModelTask,
  type Report,
  Twin,
  defineAgent,
  signal,
  start,
} from "@digital-twin-rs/agent";
import { Plant } from "./plant.ts";
import { supervisor } from "./supervisor.ts";

const { values } = parseArgs({
  options: {
    url: { type: "string", default: "http://127.0.0.1:8326" },
    out: { type: "string", default: "../../shots/agent" },
  },
});
const { url, out } = values;
const PROXY_PORT = 8327;
const HOLD_S = 1;
/** Hold and settle time are 1 s each; the rest is for the stream, the search and the run. */
const WAKE_LIMIT_S = HOLD_S + 1 + 1;
const TIMEOUT_MS = 30_000;

let failures = 0;
function check(ok: boolean, what: string): void {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures += 1;
}
const sleep = (s: number) => new Promise((r) => setTimeout(r, s * 1000));
async function until<T>(
  what: string,
  get: () => T | undefined | Promise<T | undefined>,
): Promise<T> {
  const end = Date.now() + TIMEOUT_MS;
  while (Date.now() < end) {
    const value = await get();
    if (value !== undefined) return value;
    await sleep(0.02);
  }
  throw new Error(`timed out: ${what}`);
}

// The agents connect through a proxy, so that the check can cut their connections.
const cables = new Set<Socket>();
const { hostname, port } = new URL(url);
const proxy = createServer((near) => {
  const far = connect(Number(port || 80), hostname);
  for (const [a, b] of [
    [near, far],
    [far, near],
  ] as const) {
    cables.add(a);
    a.pipe(b);
    a.on("error", () => b.destroy());
    a.on("close", () => cables.delete(a));
  }
});
await new Promise<void>((ready) => proxy.listen(PROXY_PORT, "127.0.0.1", ready));
const through = `http://127.0.0.1:${PROXY_PORT}`;

type Shape = {
  id: string;
  at: [number, number, number];
  form: Record<string, { size?: number[] }>;
};
async function layer(id: string): Promise<Shape[]> {
  const r = await fetch(`${url}/v1/layers/${id}`);
  if (r.status === 404) return [];
  const { shapes }: { shapes: Shape[] } = await r.json();
  return shapes;
}

/** Another client of the twin, as an app or a viewer would be. */
const seen: { type: string; source: string; data: Report }[] = [];
const client = new WebSocket(`${url.replace(/^http/, "ws")}/v1/stream`);
await new Promise((open, fail) => {
  client.addEventListener("open", open);
  client.addEventListener("close", () => fail(new Error(`no stream at ${url}`)));
});
client.send(JSON.stringify({ type: "hello", role: "monitor", events: ["dt.agent.*"] }));
client.addEventListener("message", ({ data }) => {
  const m = JSON.parse(String(data));
  if (m.type === "event") seen.push(m.event);
});
let clicks = 0;
function clickOn(layerId: string, shape: string): void {
  clicks += 1;
  const event = {
    id: `click-${clicks}`,
    source: "check",
    type: "dt.layer.click",
    time: new Date().toISOString(),
    data: { layer: layerId, shape, position: [1, 2, 3] },
  };
  client.send(JSON.stringify({ type: "event", event }));
}

const lines: string[] = [];
const record = (agent: string) => (entry: LogEntry) => {
  lines.push(JSON.stringify({ agent, ms: Math.round(performance.now()), ...entry }));
};
const twin = new Twin({ url });
/** The motor of a machine in line 0, and the cabinet that it stands on. */
async function machine(n: number) {
  const { nodes } = await twin.find({ family: "motor", under: `line/0/machine/${n}` });
  const motor = nodes[0];
  const [cabinet] = (await twin.read({ keys: motor?.in ?? [] })).nodes;
  if (!motor?.center || !cabinet?.center || !cabinet.size) throw new Error(`no machine ${n}`);
  return { key: motor.key, center: motor.center, cabinet, size: cabinet.size, at: cabinet.center };
}
const temperature = async (n: number) =>
  (await twin.read({ signals: [`line/motor/${n}/temp`] })).signals?.[0]?.value ?? 0;
const near = (a: readonly number[], b: readonly number[]) =>
  a.length === 3 && a.every((v, k) => Math.abs(v - (b[k] ?? Number.NaN)) < 0.01);

const plant = new Plant(url);
await until("signals", async () => ((await temperature(0).catch(() => 0)) > 0 ? true : undefined));

const first: Report[] = [];
const other: Report[] = [];
const agent = supervisor({ line: "line/0", hold: `${HOLD_S}s` });
const running = await start(agent, {
  url: through,
  onReport: (r) => first.push(r),
  log: record("line-0"),
});
const neighbor = await start(supervisor({ line: "line/1", hold: `${HOLD_S}s` }), {
  url: through,
  onReport: (r) => other.push(r),
  log: record("line-1"),
});

// Machine 4 has an alarm but a normal motor, which must not be taken for the cause.
plant.alarm(4);
await sleep(2.5);
check(first.length === 0, "normal motors wake nobody");

plant.fail(2);
await until("a hot motor", async () => ((await temperature(2)) > 80 ? true : undefined));
const crossed = performance.now();
const report = await until("the report", () => first[0]);
const wokeAfter = (performance.now() - crossed) / 1000;
const two = await machine(2);
check(
  wokeAfter < WAKE_LIMIT_S,
  `the report comes ${wokeAfter.toFixed(2)} s after the motor passes 80 degrees`,
);
check(
  report.text.includes(two.key) && report.text.includes(two.cabinet.key),
  `the report names the motor and the cabinet: ${report.text}`,
);
const marks = await layer(agent.name);
const pointer = marks.find((s) => s.id === `pointer ${two.key}`);
const cause = marks.find((s) => s.id === `cause ${two.key}`);
const boxed = cause?.form["box"]?.size ?? [];
check(
  marks.length === 2 && near(pointer?.at ?? [], two.center) && near(cause?.at ?? [], two.at),
  "an arrow points at the motor, and a box stands around the cabinet",
);
check(
  boxed.length === 3 && boxed.every((s, k) => s > two.size[k]!),
  "the box is larger than the cabinet",
);
const told = await until("the event", () => seen.find((e) => e.type === "dt.agent.report"));
check(
  told.source === `agent/${agent.name}` && told.data.text === report.text,
  "other clients of the twin get the report as an event",
);
await sleep(3);
check(first.length === 1, "a motor that stays hot wakes the agent once");
check(other.length === 0, "the agent of the other line sleeps");

clickOn("someone-else", `pointer ${two.key}`);
clickOn(agent.name, `pointer ${two.key}`);
const answer = await until("the answer to the click", () => first[1]);
await sleep(1.5);
check(
  first.length === 2 && /is at \d+ degrees now/.test(answer.text),
  `one click is answered: ${answer.text}`,
);

plant.repair(2);
const cooled = await until("the recovery", () => first[2]);
check(
  cooled.text.includes("cooled") && (await layer(agent.name)).length === 0,
  "the marks go when the motor has cooled",
);

plant.fail(5, false);
const unknown = await until("the second report", () => first[3]);
check(
  unknown.text.includes("does not show the cause") && (await layer(agent.name)).length === 1,
  `no alarm, no invented cause: ${unknown.text}`,
);

for (const c of cables) c.destroy();
await until("the reconnection", () => {
  const states = lines.filter((l) => l.includes("line-0") && /"(on|off)line"/.test(l));
  return states.length >= 3 ? true : undefined;
});
plant.fail(1);
const again = await until("a report after the lost connection", () => first[4]);
check(again.text.includes((await machine(1)).key), "after a lost connection the agent wakes again");

const asked = await running.ask("Which motors are hot?");
check(asked.text.startsWith("2 hot: "), `a question is answered: ${asked.text}`);

// A model that follows a script and keeps what it was told.
const tasks: ModelTask[] = [];
const heard: string[] = [];
const scripted: Model = async (task) => {
  tasks.push(task);
  const use = async (name: string, input: unknown) => {
    const tool = task.tools.find((t) => t.name === name);
    heard.push(await (tool?.call(input) ?? Promise.reject(new Error("no tool"))).catch(String));
  };
  await use("twin_read", {});
  await use("twin_read", { keys: ["line/1"] });
  await use("twin_find", { famly: "motor" });
  await use("twin_draw", { set: [{ id: "m", form: { sphere: { radius: -1 } } }] });
  await use("twin_draw", { set: [{ id: "m", form: { sphere: { radius: 1 } }, at: [0, 0, 5] }] });
  return { text: "Done.", usage: { inputTokens: 1, outputTokens: 1, cachedTokens: 0 } };
};
const thinker = defineAgent({
  name: "thinker",
  scope: "line/0",
  mode: "guide",
  wake: [signal("line/motor/*/temp").above(80)],
  model: scripted,
  instructions: "Follow the script.",
});
const thought: Report[] = [];
const thinking = await start(thinker, {
  url: through,
  onReport: (r) => thought.push(r),
  log: record("thinker"),
});
await until("the scripted run", () => thought[0]);
const [task] = tasks;
const one = await machine(1);
check(
  task !== undefined && task.prompt.includes(one.key) && task.prompt.includes("above 80"),
  `the prompt says what happened: ${task?.prompt.split("\n").at(-1)}`,
);
check(heard[0]?.startsWith("2497 parts") === true, "the overview counts only the scope");
check(/outside line\/0/.test(heard[1] ?? ""), `a model cannot leave its scope: ${heard[1]}`);
check(/famly/.test(heard[2] ?? ""), "a wrong field is named");
check(/radius/.test(heard[3] ?? ""), `a wrong shape is explained: ${heard[3]}`);
check(heard[4] === "drew m" && (await layer("thinker")).length === 1, "a right shape is drawn");
const size = JSON.stringify(task?.tools).length + (task?.instructions.length ?? 0);

const listed = await fetch(`${url}/mcp`, {
  method: "POST",
  headers: {
    accept: "application/json, text/event-stream",
    "content-type": "application/json",
    "mcp-protocol-version": "2025-06-18",
  },
  body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list", params: {} }),
});
type Described = { name: string; inputSchema: { properties: object } };
const { result }: { result: { tools: Described[] } } = await listed.json();
const fields = (t: { inputSchema: { properties?: unknown } } | undefined) =>
  Object.keys(t?.inputSchema.properties ?? {})
    .toSorted()
    .join();
const same = result.tools.every(
  (t) => fields(t) === fields(task?.tools.find((x) => x.name === t.name)),
);
check(result.tools.length === 2 && same, "the tools take the fields of the MCP tools");

// An agent for one part alone, in an app whose own code fails.
let runs = 0;
const single = await start(
  defineAgent({
    name: "single",
    scope: one.key,
    wake: [signal("line/motor/*/temp").above(80)],
    run: ({ wakes }) => {
      runs += 1;
      return wakes.map((w) => (w.kind === "signal" ? w.nodes[0]?.key : w.kind)).join();
    },
  }),
  {
    url: through,
    onReport: () => {
      throw new Error("a mistake in the app");
    },
    log: record("single"),
  },
);
const mine = () => lines.filter((l) => l.includes('"agent":"single"'));
await until("the warning", () => (mine().some((l) => l.includes("a mistake")) ? true : undefined));
check(
  runs === 1 && mine().some((l) => l.includes(`"text":"${one.key}"`)),
  "an agent for a single part wakes on its signal",
);
check(!mine().some((l) => l.includes('"failed"')), "an error in onReport does not repeat the run");

await Promise.all([running.stop(), neighbor.stop(), thinking.stop(), single.stop()]);
const left = [...(await layer(agent.name)), ...(await layer("thinker"))];
check(left.length === 0, "an agent that stops removes what it drew");

plant.stop();
client.close();
proxy.close();
mkdirSync(out, { recursive: true });
writeFileSync(`${out}/agents.jsonl`, `${lines.join("\n")}\n`);
const summary = { wake_s: wokeAfter, instructions_and_tools_characters: size, failures };
writeFileSync(`${out}/agent.json`, `${JSON.stringify(summary, null, 2)}\n`);
console.log(`instructions and tools: ${size} characters; log in ${out}/agents.jsonl`);
process.exit(failures === 0 ? 0 : 1);
