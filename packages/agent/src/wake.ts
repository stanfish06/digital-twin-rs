import type { Vec3 } from "./shapes.ts";
import type { FoundNode, TwinEvent } from "./twin.ts";

/** Milliseconds, or a number with a unit: "500ms", "30s", "5m", "1h". */
export type Duration = number | `${number}${"ms" | "s" | "m" | "h"}`;

const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 } as const;

export function milliseconds(d: Duration): number {
  const [, digits, unit] = /^(\d+(?:\.\d+)?)(ms|s|m|h)$/.exec(String(d)) ?? [];
  const value = typeof d === "number" ? d : Number(digits) * UNITS[unit as keyof typeof UNITS];
  if (!Number.isFinite(value) || value < 0) throw new Error(`not a duration: ${d}`);
  return value;
}

/** Limits on a signal. Every method returns a new condition. */
export class SignalWake {
  readonly kind = "signal";
  readonly path: string;
  readonly limits: Limits;

  constructor(path: string, limits: Limits) {
    this.path = path;
    this.limits = limits;
  }

  above(value: number): SignalWake {
    return new SignalWake(this.path, { ...this.limits, above: value });
  }

  below(value: number): SignalWake {
    return new SignalWake(this.path, { ...this.limits, below: value });
  }

  /** How long the value has to stay inside the limits. */
  for(time: Duration): SignalWake {
    return new SignalWake(this.path, { ...this.limits, holdMs: milliseconds(time) });
  }

  /**
   * After a wake, the signal can wake the agent again only once its value has come back to this
   * one, so that a value that moves around the limit wakes it once. The limit itself by default.
   * With both limits, it has to come back on the side of this value.
   */
  rearm(value: number): SignalWake {
    return new SignalWake(this.path, { ...this.limits, rearm: value });
  }

  /** Also wakes the agent when the value has come back after a wake. */
  recovery(): SignalWake {
    return new SignalWake(this.path, { ...this.limits, recovery: true });
  }

  /** The condition in words, for the model and the log. */
  toString(): string {
    const { above, below, holdMs } = this.limits;
    const parts = [
      above === undefined ? "" : `above ${above}`,
      below === undefined ? "" : `below ${below}`,
    ].filter(Boolean);
    return parts.join(" and ") + (holdMs > 0 ? ` for ${holdMs / 1000} s` : "");
  }
}

export interface Limits {
  readonly above?: number;
  readonly below?: number;
  readonly holdMs: number;
  readonly rearm?: number;
  readonly recovery?: boolean;
}

export interface EventWake {
  readonly kind: "event";
  readonly type: string;
  readonly where?: (event: TwinEvent) => boolean;
}

export interface ClickWake {
  readonly kind: "click";
}

export interface TimeWake {
  readonly kind: "time";
  readonly everyMs: number;
}

export type Wake = SignalWake | EventWake | ClickWake | TimeWake;

/** A signal by path, or all that match a glob such as "line/motor/*\/temp". Give it a limit. */
export function signal(path: string): Pick<SignalWake, "above" | "below"> {
  return new SignalWake(path, { holdMs: 0 });
}

/** An event of the twin by type, or by a prefix ending in `*`, such as "dt.part.click". */
export function event(type: string, where?: (event: TwinEvent) => boolean): EventWake {
  return where ? { kind: "event", type, where } : { kind: "event", type };
}

/** A click on a shape that this agent drew. */
export function click(): ClickWake {
  return { kind: "click" };
}

/** A fixed interval, for reports and rounds. */
export function every(time: Duration): TimeWake {
  return { kind: "time", everyMs: milliseconds(time) };
}

/** What woke the agent. */
export type Woken =
  | {
      readonly kind: "signal";
      readonly path: string;
      readonly value: number;
      /** The condition in words, such as "above 80 for 30 s". */
      readonly condition: string;
      /** The value has come back from the condition, see `recovery`. */
      readonly back: boolean;
      /** Parts that the signal drives, inside the agent's scope. */
      readonly nodes: readonly FoundNode[];
    }
  | { readonly kind: "event"; readonly event: TwinEvent }
  | { readonly kind: "click"; readonly shape: string; readonly position: Vec3 | undefined }
  | { readonly kind: "time"; readonly everyMs: number };

export interface Reading {
  readonly path: string;
  readonly value: number;
  /** False for bad, stale and uncertain samples. */
  readonly good: boolean;
}

export interface Crossing {
  readonly wake: SignalWake;
  readonly path: string;
  readonly value: number;
  readonly back: boolean;
}

/** Whether `path` matches `pattern`, in which `*` stands for any characters, as in the runtime. */
export function matches(pattern: string, path: string): boolean {
  const [first = "", ...rest] = pattern.split("*");
  const last = rest.pop();
  if (last === undefined) return pattern === path;
  if (!path.startsWith(first)) return false;
  let at = first.length;
  for (const piece of rest) {
    const found = path.indexOf(piece, at);
    if (found < 0) return false;
    at = found + piece.length;
  }
  return path.length - last.length >= at && path.endsWith(last);
}

interface Watched {
  readonly wake: SignalWake;
  readonly path: string;
  value: number;
  /** When the value went inside the limits; undefined while it is outside. */
  since: number | undefined;
  /** Woke the agent and has not come back since. */
  fired: boolean;
}

/** Checks signal conditions in plain code, so that an idle agent never calls a model. */
export class SignalWatch {
  readonly #wakes: readonly SignalWake[];
  readonly #watched = new Map<string, Watched[]>();
  /** Inside the limits, but not yet for long enough. */
  readonly #waiting = new Set<Watched>();
  #recovered: Crossing[] = [];

  constructor(wakes: readonly SignalWake[]) {
    this.#wakes = wakes;
  }

  read({ path, value, good }: Reading, now: number): void {
    let list = this.#watched.get(path);
    if (!list) {
      list = this.#wakes
        .filter((w) => matches(w.path, path))
        .map((wake) => ({ wake, path, value, since: undefined, fired: false }));
      this.#watched.set(path, list);
    }
    for (const w of list) {
      const { above, below, rearm } = w.wake.limits;
      const inside =
        good && (above === undefined || value > above) && (below === undefined || value < below);
      w.value = value;
      if (inside) {
        w.since ??= now;
        if (!w.fired) this.#waiting.add(w);
        continue;
      }
      w.since = undefined;
      this.#waiting.delete(w);
      // A bad sample says nothing about the value, so it does not count as coming back.
      if (!good || !w.fired) continue;
      // With two limits, the side on which `rearm` lies is the one to come back to.
      const under = above !== undefined && rearm !== undefined && rearm <= above;
      const back = rearm === undefined || (under ? value <= rearm : value >= rearm);
      if (!back) continue;
      w.fired = false;
      if (w.wake.limits.recovery) this.#recovered.push({ wake: w.wake, path, value, back });
    }
  }

  /** Signals that have been inside their limits for long enough or have come back, each once. */
  due(now: number): Crossing[] {
    const out = this.#recovered;
    this.#recovered = [];
    for (const w of this.#waiting) {
      if (w.since === undefined || now - w.since < w.wake.limits.holdMs) continue;
      this.#waiting.delete(w);
      w.fired = true;
      out.push({ wake: w.wake, path: w.path, value: w.value, back: false });
    }
    return out;
  }

  /** When `due` can next return something, without new samples. */
  next(): number | undefined {
    let first: number | undefined;
    for (const w of this.#waiting) {
      const at = (w.since ?? 0) + w.wake.limits.holdMs;
      if (first === undefined || at < first) first = at;
    }
    return first;
  }

  /** Forgets how long values have been inside their limits: nobody saw them while offline. */
  offline(): void {
    this.#waiting.clear();
    for (const list of this.#watched.values()) for (const w of list) w.since = undefined;
  }
}

/** The narrowest filter that the stream offers (exact, or a prefix with `*`) for all `paths`. */
export function streamFilter(paths: readonly string[]): string | undefined {
  const [first, ...others] = paths;
  if (first === undefined) return undefined;
  if (!first.includes("*") && others.every((p) => p === first)) return first;
  let prefix = first.split("*", 1)[0] ?? "";
  for (const p of others) {
    const literal = p.split("*", 1)[0] ?? "";
    let k = 0;
    while (k < prefix.length && prefix[k] === literal[k]) k += 1;
    prefix = prefix.slice(0, k);
  }
  return `${prefix}*`;
}
