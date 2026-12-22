import type { Model } from "./model.ts";
import type { Tool } from "./tools.ts";
import type { Twin } from "./twin.ts";
import { type Duration, SignalWake, type Wake, type Woken, milliseconds } from "./wake.ts";

/** `watch` reads the twin. `guide` also draws in the agent's own layer. */
export type Mode = "watch" | "guide";

export interface Budget {
  /** Runs in any 60 minutes, questions included. 20 by default. */
  readonly runsPerHour?: number;
  /** Model calls in one run. 20 by default. */
  readonly stepsPerRun?: number;
  /** A run that takes longer is stopped. "5m" by default. */
  readonly timePerRun?: Duration;
}

interface Common {
  /** Lower-case letters, digits and dashes. Also the id of the layer that the agent draws in. */
  readonly name: string;
  /** Key of the node that the agent sees, with all it contains. The whole twin by default. */
  readonly scope?: string;
  readonly wake?: readonly Wake[];
  /** `watch` by default. */
  readonly mode?: Mode;
  readonly budget?: Budget;
  /** Wakes that come this soon after the first go into the same run. "1s" by default. */
  readonly settle?: Duration;
}

/** An agent whose runs are a model with tools. */
export interface ModelAgent extends Common {
  readonly model: Model;
  readonly instructions: string;
  /** Functions of the app, next to the tools for the twin. */
  readonly tools?: readonly Tool[];
}

/** An agent whose runs are plain code. */
export interface CodeAgent extends Common {
  /** Returns the report, or nothing when there is nothing to say. */
  readonly run: (run: Run) => Promise<string | void> | string | void;
}

export type Agent = ModelAgent | CodeAgent;

/** What one run knows. */
export interface Run {
  readonly twin: Twin;
  /** What woke the agent. Empty when it answers a question. */
  readonly wakes: readonly Woken[];
  readonly question: string | undefined;
  /** The agent's last reports, oldest first. */
  readonly earlier: readonly Report[];
  /** Aborts when the run is over or the agent stops. */
  readonly signal: AbortSignal;
}

export interface Report {
  readonly agent: string;
  /** RFC 3339 UTC time. */
  readonly time: string;
  readonly text: string;
  /** What the run was about, one line each. */
  readonly about: readonly string[];
}

const NAME = /^[a-z0-9][a-z0-9-]{0,47}$/;

export interface Limits {
  readonly runsPerHour: number;
  readonly stepsPerRun: number;
  readonly timePerRunMs: number;
}

export function limits({
  runsPerHour = 20,
  stepsPerRun = 20,
  timePerRun = "5m",
}: Budget = {}): Limits {
  for (const [name, n] of Object.entries({ runsPerHour, stepsPerRun })) {
    if (!Number.isInteger(n) || n < 1) throw new Error(`${name} must be a whole number from 1`);
  }
  return { runsPerHour, stepsPerRun, timePerRunMs: milliseconds(timePerRun) };
}

/** Checks a definition, so that a mistake shows when the program starts and not at 3 a.m. */
export function defineAgent<A extends Agent>(agent: A): A {
  if (!NAME.test(agent.name)) {
    throw new Error(`agent name ${JSON.stringify(agent.name)} must match ${NAME}`);
  }
  limits(agent.budget);
  milliseconds(agent.settle ?? 0);
  for (const w of agent.wake ?? []) {
    if (w instanceof SignalWake) {
      const { above, below, rearm } = w.limits;
      if (above === undefined && below === undefined) {
        throw new Error(`signal ${w.path} needs a limit: above or below`);
      }
      const inside =
        rearm !== undefined &&
        (above === undefined || rearm > above) &&
        (below === undefined || rearm < below);
      if (inside) throw new Error(`signal ${w.path}: rearm ${rearm} is inside the limits`);
    }
    if (w.kind === "time" && w.everyMs < 1000) throw new Error("every: use at least 1s");
    if (w.kind === "click" && agent.mode !== "guide") {
      throw new Error('click: only an agent in mode "guide" draws shapes to click');
    }
  }
  if ("tools" in agent && agent.tools) {
    const names = ["twin_find", "twin_read", "twin_draw", ...agent.tools.map((t) => t.name)];
    const twice = names.find((n, i) => names.indexOf(n) !== i);
    if (twice !== undefined) throw new Error(`two tools are named ${twice}`);
  }
  return agent;
}
