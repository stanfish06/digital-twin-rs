import { createActor } from "xstate";
import { type Agent, type Report, type Run, limits } from "./agent.ts";
import { type Batch, type Question, Unrepeatable, lifecycle } from "./lifecycle.ts";
import type { ModelResult, ModelTool, Usage } from "./model.ts";
import { describe, instructions, prompt } from "./prompt.ts";
import { Stream } from "./stream.ts";
import { type Tool, twinDraw, twinFind, twinRead } from "./tools.ts";
import { Twin, TwinError, type TwinEvent } from "./twin.ts";
import {
  type Crossing,
  SignalWake,
  SignalWatch,
  type Woken,
  matches,
  milliseconds,
  streamFilter,
} from "./wake.ts";

/** Reports that a run is told about. */
const REMEMBERED = 5;
/** Parts of a woken signal that a run is told about. */
const NODES = 5;
const REPORT = "dt.agent.report";

/** What the agent did, for the app's log. */
export type LogEntry =
  | { readonly type: "online" | "offline" }
  | { readonly type: "wake"; readonly about: readonly string[]; readonly attempt: number }
  | {
      readonly type: "tool";
      readonly tool: string;
      readonly input: unknown;
      readonly ms: number;
      /** Length of the answer in characters. */
      readonly size?: number;
      readonly error?: string;
    }
  | {
      readonly type: "report";
      readonly text: string;
      readonly ms: number;
      readonly usage?: Usage;
      readonly stopped?: string;
    }
  | { readonly type: "held"; readonly waitMs: number }
  | { readonly type: "failed"; readonly error: string; readonly retryMs?: number }
  | { readonly type: "warning"; readonly message: string };

export interface StartOptions {
  /** Address of the runtime, such as "http://127.0.0.1:8320". */
  readonly url: string;
  readonly onReport?: (report: Report) => void;
  /** Gets every step of the agent. By default, each is a line of JSON on stderr. */
  readonly log?: (entry: LogEntry) => void;
}

/** An agent that runs. */
export interface Running {
  /** Asks the agent something. Fails when the hour's budget is used up. */
  ask(question: string): Promise<Report>;
  /** Ends the current run, removes what the agent drew and disconnects. */
  stop(): Promise<void>;
}

/** Pause before a search is repeated that the runtime did not answer. */
const SEARCH_AGAIN_MS = 1000;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The value of `name` in event data, if the data is an object. */
function field(data: unknown, name: string): unknown {
  return typeof data === "object" && data !== null ? Reflect.get(data, name) : undefined;
}

function position(value: unknown): readonly [number, number, number] | undefined {
  if (!Array.isArray(value) || value.length !== 3) return undefined;
  const [x, y, z]: unknown[] = value;
  return typeof x === "number" && typeof y === "number" && typeof z === "number"
    ? [x, y, z]
    : undefined;
}

/** Connects an agent to a runtime. Fails when the runtime does not answer or lacks the scope. */
export async function start(agent: Agent, options: StartOptions): Promise<Running> {
  const { url, onReport } = options;
  const log =
    options.log ??
    ((entry: LogEntry) => console.error(JSON.stringify({ agent: agent.name, ...entry })));
  const { name, scope } = agent;
  const draws = agent.mode === "guide";
  const { runsPerHour, stepsPerRun, timePerRunMs } = limits(agent.budget);
  const source = `agent/${name}`;
  const twin = new Twin({ url, scope, layer: draws ? name : undefined });

  if (scope !== undefined) await twin.read({ keys: [scope] });
  // What an earlier process of this agent drew means nothing to this one.
  if (draws) await twin.clear();
  else await twin.read({ signals: [] });
  const tools: readonly Tool[] =
    "model" in agent
      ? [
          twinFind,
          twinRead,
          ...(draws ? [twinDraw(await twin.shapeSchema())] : []),
          ...(agent.tools ?? []),
        ]
      : [];
  const own = new Set("model" in agent ? (agent.tools ?? []) : []);

  const reports: Report[] = [];
  const answers = new Map<Batch["question"], (report: Report) => void>();

  async function think(run: Run, onOwnTool: () => void): Promise<ModelResult> {
    if (!("model" in agent)) return { text: (await agent.run(run)) ?? "" };
    const bound = tools.map((tool): ModelTool => ({
      name: tool.name,
      description: tool.description,
      inputSchema: tool.inputSchema,
      call: async (input) => {
        run.signal.throwIfAborted();
        if (own.has(tool)) onOwnTool();
        const began = performance.now();
        const entry = { type: "tool", tool: tool.name, input } as const;
        try {
          const text = await tool.call(input, { twin: run.twin, signal: run.signal });
          log({ ...entry, ms: Math.round(performance.now() - began), size: text.length });
          return text;
        } catch (e) {
          log({ ...entry, ms: Math.round(performance.now() - began), error: message(e) });
          throw e;
        }
      },
    }));
    return agent.model({
      instructions: instructions(agent),
      prompt: prompt(run),
      tools: bound,
      maxSteps: stepsPerRun,
      signal: run.signal,
    });
  }

  async function work(batch: Batch, stopped: AbortSignal): Promise<void> {
    const done = new AbortController();
    const signal = AbortSignal.any([stopped, done.signal, AbortSignal.timeout(timePerRunMs)]);
    const { wakes, question } = batch;
    const about = question ? [question.text] : wakes.map(describe);
    log({ type: "wake", about, attempt: batch.attempt });
    const run: Run = {
      twin: twin.until(signal),
      wakes,
      question: question?.text,
      earlier: reports.slice(-REMEMBERED),
      signal,
    };
    // Code of the app may have changed something outside the twin, so it runs only once.
    let changed = !("model" in agent);
    const began = performance.now();
    let result: ModelResult;
    try {
      const over = new Promise<never>((_, fail) => {
        signal.addEventListener("abort", () => fail(signal.reason), { once: true });
      });
      result = await Promise.race([think(run, () => (changed = true)), over]);
    } catch (cause) {
      throw changed ? new Unrepeatable(message(cause), { cause }) : cause;
    } finally {
      // Ends what the run left behind, so that it cannot overlap with the next one.
      done.abort(new Error("the run has ended"));
    }
    const { usage, stopped: why } = result;
    const text = result.text.trim() || (why === undefined ? "" : `No report: ${why}.`);
    log({
      type: "report",
      text,
      ms: Math.round(performance.now() - began),
      ...(usage && { usage }),
      ...(why !== undefined && { stopped: why }),
    });
    const report: Report = { agent: name, time: new Date().toISOString(), text, about };
    answers.get(question)?.(report);
    answers.delete(question);
    if (text === "") return;
    reports.push(report);
    reports.splice(0, reports.length - REMEMBERED);
    try {
      onReport?.(report);
    } catch (e) {
      // The run itself is done, so it must not fail and start again.
      log({ type: "warning", message: `onReport: ${message(e)}` });
    }
    const sent = stream.publish({
      id: crypto.randomUUID(),
      source,
      type: REPORT,
      time: report.time,
      data: report,
    });
    if (!sent) log({ type: "warning", message: "offline: the twin did not get the report" });
  }

  const actor = createActor(
    lifecycle({
      settleMs: milliseconds(agent.settle ?? "1s"),
      runsPerHour,
      work,
      onHeld: (waitMs) => log({ type: "held", waitMs }),
      onFailed: (error, { question }, retryMs) => {
        log({ type: "failed", error: message(error), ...(retryMs !== undefined && { retryMs }) });
        question?.refuse(error instanceof Error ? error : new Error(message(error)));
      },
    }),
  );
  let running = true;
  const wakeUp = (woken: Woken): void => {
    if (running) actor.send({ type: "WAKE", wakes: [woken] });
  };

  const wakes = agent.wake ?? [];
  const signals = wakes.filter((w) => w instanceof SignalWake);
  const events = wakes.filter((w) => w.kind === "event");
  const clicks = wakes.some((w) => w.kind === "click");

  /** The wake with the parts that the signal drives; undefined when it is out of scope. */
  async function driven({ wake, path, value, back }: Crossing): Promise<Woken | undefined> {
    const { nodes } = await twin.find({ signal: { path }, kind: "part", limit: NODES });
    if (scope !== undefined && nodes.length === 0) return undefined;
    const condition = String(wake);
    return { kind: "signal", path, value, condition, back, nodes };
  }

  /** `driven`, which never fails. */
  async function located(crossing: Crossing): Promise<Woken | undefined> {
    const { path, value, back, wake } = crossing;
    while (running) {
      try {
        return await driven(crossing);
      } catch (e) {
        log({ type: "warning", message: `${path}: ${message(e)}` });
        if (scope === undefined) {
          // Better to wake without the parts than not at all.
          return { kind: "signal", path, value, condition: String(wake), back, nodes: [] };
        }
        // Nobody knows yet whether the signal is in scope, so ask until the runtime answers.
        if (!(e instanceof TwinError) || e.code !== "UNREACHABLE") return undefined;
        await new Promise((r) => setTimeout(r, SEARCH_AGAIN_MS));
      }
    }
    return undefined;
  }

  const watch = new SignalWatch(signals);
  /** Searches run side by side, but wakes arrive in the order in which the signals crossed. */
  let delivered = Promise.resolve();
  let timer: ReturnType<typeof setTimeout> | undefined;
  function check(): void {
    clearTimeout(timer);
    const now = performance.now();
    for (const crossing of watch.due(now)) {
      const search = located(crossing);
      delivered = delivered.then(async () => {
        const woken = await search;
        if (woken) wakeUp(woken);
      });
    }
    const next = watch.next();
    if (next !== undefined) timer = setTimeout(check, Math.max(1, next - now));
  }

  /** Whether an event is about something in scope. Events that name no part always are. */
  async function inScope({ data }: TwinEvent): Promise<boolean> {
    const id = field(data, "part_id");
    if (scope === undefined || typeof id !== "number") return true;
    return twin.read({ keys: [`part/${id}`] }).then(
      () => true,
      () => false,
    );
  }

  function onEvent(e: TwinEvent): void {
    // Its own reports would wake it for ever.
    if (e.source === source) return;
    if (clicks && e.type === "dt.layer.click" && field(e.data, "layer") === name) {
      const shape = String(field(e.data, "shape"));
      wakeUp({ kind: "click", shape, position: position(field(e.data, "position")) });
    }
    const wanted = events.some((w) => {
      try {
        return matches(w.type, e.type) && (w.where?.(e) ?? true);
      } catch (error) {
        log({ type: "warning", message: `where of ${w.type}: ${message(error)}` });
        return false;
      }
    });
    if (!wanted) return;
    inScope(e).then(
      (yes) => yes && wakeUp({ kind: "event", event: e }),
      (error: unknown) => log({ type: "warning", message: message(error) }),
    );
  }

  actor.start();
  const stream = new Stream({
    url,
    signals: streamFilter(signals.map((w) => w.path)),
    events: [...events.map((w) => w.type), ...(clicks ? ["dt.layer.click"] : [])],
    onReadings: (readings) => {
      const now = performance.now();
      for (const r of readings) watch.read(r, now);
      check();
    },
    onEvent,
    onOnline: (online) => {
      if (!online) {
        watch.offline();
        clearTimeout(timer);
      }
      log({ type: online ? "online" : "offline" });
    },
    onError: (error) => log({ type: "warning", message: error }),
  });
  const clocks = wakes
    .filter((w) => w.kind === "time")
    .map((w) => setInterval(() => wakeUp(w), w.everyMs));

  return {
    ask: (text) =>
      new Promise<Report>((resolve, reject) => {
        if (!running) {
          reject(new Error(`agent ${name} has stopped`));
          return;
        }
        const question: Question = {
          text,
          refuse: (reason) => {
            answers.delete(question);
            reject(reason);
          },
        };
        answers.set(question, resolve);
        actor.send({ type: "ASK", question });
      }),
    stop: async () => {
      if (!running) return;
      running = false;
      for (const c of clocks) clearInterval(c);
      clearTimeout(timer);
      stream.close();
      const { questions, batch } = actor.getSnapshot().context;
      actor.send({ type: "STOP" });
      actor.stop();
      for (const q of [batch?.question, ...questions]) {
        q?.refuse(new Error(`agent ${name} has stopped`));
      }
      // Without the runtime there is no layer left to clear.
      if (draws) {
        await twin.clear().catch((e: unknown) => log({ type: "warning", message: message(e) }));
      }
    },
  };
}
