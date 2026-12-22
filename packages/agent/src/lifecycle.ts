import { type ActorRefFrom, assign, fromPromise, setup } from "xstate";
import type { Woken } from "./wake.ts";

const HOUR_MS = 3_600_000;
const MAX_ATTEMPTS = 3;
const RETRY_MS = 30_000;
/** Most waiting wakes. A held agent hears of the newest ones. */
const MAX_PENDING = 100;

export interface Question {
  readonly text: string;
  readonly refuse: (reason: Error) => void;
}

/** What one run works on: one question, or everything that woke the agent since the last run. */
export interface Batch {
  readonly wakes: readonly Woken[];
  readonly question?: Question;
  readonly attempt: number;
}

/** The run failed after it changed something outside the twin, so it must not run again. */
export class Unrepeatable extends Error {
  override readonly name = "Unrepeatable";
}

export interface LifecycleOptions {
  /** Waits this long after a wake for others that belong to it. */
  readonly settleMs: number;
  readonly runsPerHour: number;
  readonly work: (batch: Batch, signal: AbortSignal) => Promise<void>;
  /** The budget is used up; the wakes wait this long. */
  readonly onHeld: (waitMs: number) => void;
  /** `retryMs` is undefined when the wakes are given up. */
  readonly onFailed: (error: unknown, batch: Batch, retryMs: number | undefined) => void;
}

type Event =
  | { type: "WAKE"; wakes: readonly Woken[] }
  | { type: "ASK"; question: Question }
  | { type: "STOP" };

interface Context {
  readonly pending: ReadonlyMap<string, Woken>;
  readonly questions: readonly Question[];
  /** Start times of the runs of the last hour. */
  readonly starts: readonly number[];
  readonly batch: Batch | undefined;
  readonly attempt: number;
  /** Before this time, wakes of a failed run do not run again. */
  readonly retryAt: number | undefined;
}

/** Wakes with the same key replace each other: the newest value is the one that counts. */
function key(w: Woken): string {
  switch (w.kind) {
    case "signal":
      return `signal ${w.path} ${w.condition}`;
    case "event":
      return `event ${w.event.source} ${w.event.id}`;
    case "click":
      return `click ${w.shape}`;
    case "time":
      return `time ${w.everyMs}`;
  }
}

function merge(pending: ReadonlyMap<string, Woken>, wakes: readonly Woken[]): Map<string, Woken> {
  const all = new Map(pending);
  for (const w of wakes) {
    all.delete(key(w));
    all.set(key(w), w);
  }
  return new Map([...all].slice(-MAX_PENDING));
}

const recent = (starts: readonly number[]) => starts.filter((t) => Date.now() - t < HOUR_MS);
const retryDelay = (attempt: number) => RETRY_MS * 2 ** (attempt - 1);
const again = (error: unknown, batch: Batch | undefined) =>
  batch !== undefined &&
  batch.question === undefined &&
  batch.attempt < MAX_ATTEMPTS &&
  !(error instanceof Unrepeatable);

/** When an agent runs: one run at a time, inside its budget, and again after a failure. */
export function lifecycle(options: LifecycleOptions) {
  const slotFree = (c: Context) => recent(c.starts).length < options.runsPerHour;
  const untilSlot = (c: Context) =>
    Math.max(0, (recent(c.starts)[0] ?? 0) + HOUR_MS - Date.now()) + 1;
  return setup({
    types: { context: {} as Context, events: {} as Event },
    actors: {
      work: fromPromise<void, Batch>(({ input, signal }) => options.work(input, signal)),
    },
    delays: {
      settle: options.settleMs,
      slot: ({ context }) => untilSlot(context),
      retry: ({ context }) => Math.max(0, (context.retryAt ?? 0) - Date.now()),
    },
  }).createMachine({
    id: "agent",
    context: {
      pending: new Map(),
      questions: [],
      starts: [],
      batch: undefined,
      attempt: 0,
      retryAt: undefined,
    },
    initial: "idle",
    on: {
      WAKE: {
        actions: assign({ pending: ({ context, event }) => merge(context.pending, event.wakes) }),
      },
      ASK: {
        actions: assign({
          questions: ({ context, event }) => [...context.questions, event.question],
        }),
      },
      STOP: ".stopped",
    },
    states: {
      idle: {
        always: [
          { guard: ({ context }) => context.questions.length > 0, target: "admitting" },
          // A question came in between two attempts; the rest of the pause still counts.
          { guard: ({ context }) => (context.retryAt ?? 0) > Date.now(), target: "retrying" },
          { guard: ({ context }) => context.pending.size > 0, target: "settling" },
        ],
      },
      settling: {
        always: { guard: ({ context }) => context.questions.length > 0, target: "admitting" },
        after: { settle: "admitting" },
      },
      admitting: {
        always: [
          { guard: ({ context }) => slotFree(context), target: "running" },
          {
            // A person waits for the answer, so a question fails at once.
            guard: ({ context }) => context.questions.length > 0,
            target: "idle",
            actions: [
              ({ context }) =>
                context.questions[0]?.refuse(
                  new Error(`the agent has used its ${options.runsPerHour} runs of this hour`),
                ),
              assign({ questions: ({ context }) => context.questions.slice(1) }),
            ],
          },
          { target: "held" },
        ],
      },
      held: {
        entry: ({ context }) => options.onHeld(untilSlot(context)),
        after: { slot: "admitting" },
        always: { guard: ({ context }) => context.questions.length > 0, target: "admitting" },
      },
      running: {
        entry: assign(({ context }) => {
          const starts = [...recent(context.starts), Date.now()];
          const [question, ...questions] = context.questions;
          if (question) return { starts, questions, batch: { wakes: [], question, attempt: 1 } };
          const attempt = context.attempt + 1;
          const batch = { wakes: [...context.pending.values()], attempt };
          const pending = new Map<string, Woken>();
          return { starts, attempt, batch, pending, retryAt: undefined };
        }),
        invoke: {
          src: "work",
          input: ({ context }) => context.batch ?? { wakes: [], attempt: 1 },
          onDone: {
            target: "idle",
            // A question in between does not count as a success of the wakes that wait.
            actions: assign({
              attempt: ({ context }) => (context.batch?.question ? context.attempt : 0),
            }),
          },
          onError: [
            {
              guard: ({ context, event }) => again(event.error, context.batch),
              target: "retrying",
              actions: [
                ({ context, event }) =>
                  context.batch &&
                  options.onFailed(event.error, context.batch, retryDelay(context.attempt)),
                // Wakes that came in during the run are newer than those that it had.
                assign({
                  retryAt: ({ context }) => Date.now() + retryDelay(context.attempt),
                  pending: ({ context }) =>
                    merge(new Map(), [
                      ...(context.batch?.wakes ?? []),
                      ...context.pending.values(),
                    ]),
                }),
              ],
            },
            {
              target: "idle",
              actions: [
                ({ context, event }) =>
                  context.batch && options.onFailed(event.error, context.batch, undefined),
                assign({
                  attempt: ({ context }) => (context.batch?.question ? context.attempt : 0),
                }),
              ],
            },
          ],
        },
      },
      retrying: {
        after: { retry: "admitting" },
        always: { guard: ({ context }) => context.questions.length > 0, target: "admitting" },
      },
      stopped: { type: "final" },
    },
  });
}

export type Lifecycle = ActorRefFrom<ReturnType<typeof lifecycle>>;
