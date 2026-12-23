import assert from "node:assert/strict";
import { type TestContext, test } from "node:test";
import { createActor } from "xstate";
import { type Batch, type LifecycleOptions, Unrepeatable, lifecycle } from "../src/lifecycle.ts";
import type { Woken } from "../src/wake.ts";

const wake = (path: string, value = 1): Woken => ({
  kind: "signal",
  path,
  value,
  condition: "above 0",
  back: false,
  nodes: [],
});
const paths = (b: Batch) =>
  b.question ? b.question.text : b.wakes.map((w) => (w.kind === "signal" ? w.path : w.kind)).join();

/** Lets promises that are ready run; the mocked timers do not. */
const flush = async () => {
  for (let i = 0; i < 20; i += 1) await Promise.resolve();
};

function setUp(t: TestContext, options: Partial<LifecycleOptions> = {}) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
  const runs: string[] = [];
  const held: number[] = [];
  const failed: (number | undefined)[] = [];
  const actor = createActor(
    lifecycle({
      settleMs: 1000,
      runsPerHour: 100,
      work: async (b) => void runs.push(paths(b)),
      onHeld: (ms) => held.push(ms),
      onFailed: (_e, _b, retry) => failed.push(retry),
      ...options,
    }),
  );
  actor.start();
  const pass = async (ms: number) => {
    t.mock.timers.tick(ms);
    await flush();
  };
  const send = async (...wakes: Woken[]) => {
    actor.send({ type: "WAKE", wakes });
    await flush();
  };
  const ask = async (text: string) => {
    const refused: string[] = [];
    actor.send({ type: "ASK", question: { text, refuse: (e) => refused.push(e.message) } });
    await flush();
    return refused;
  };
  return { actor, runs, held, failed, pass, send, ask };
}

test("wakes that belong together go into one run", async (t) => {
  const { runs, pass, send } = setUp(t);
  await send(wake("a"));
  await pass(500);
  await send(wake("b"), wake("a", 2));
  assert.deepEqual(runs, []);
  await pass(500);
  assert.deepEqual(runs, ["b,a"]);
});

test("one run at a time; what comes in between waits for the next", async (t) => {
  let finish = () => {};
  const runs: string[] = [];
  const { pass, send } = setUp(t, {
    work: (b) => {
      runs.push(paths(b));
      return new Promise((done) => (finish = done));
    },
  });
  await send(wake("a"));
  await pass(1000);
  await send(wake("b"));
  await send(wake("c"));
  await pass(60_000);
  assert.deepEqual(runs, ["a"]);
  finish();
  await flush();
  await pass(1000);
  assert.deepEqual(runs, ["a", "b,c"]);
});

test("the budget holds wakes until the hour has a free run", async (t) => {
  const { runs, held, pass, send, ask } = setUp(t, { runsPerHour: 2 });
  await send(wake("a"));
  await pass(1000);
  await pass(600_000);
  await send(wake("b"));
  await pass(1000);
  await send(wake("c"));
  await pass(1000);
  assert.deepEqual(runs, ["a", "b"]);
  assert.equal(held.length, 1);
  assert.deepEqual(await ask("why?"), ["the agent has used its 2 runs of this hour"]);
  await send(wake("d"));
  // "a" ran at 1 s, so its hour ends at 3601 s; 602 s have passed.
  await pass(2_997_000);
  assert.deepEqual(runs, ["a", "b"]);
  await pass(3000);
  assert.deepEqual(runs, ["a", "b", "c,d"]);
});

test("a question beyond the budget fails at once, also during a run", async (t) => {
  let finish = () => {};
  const runs: string[] = [];
  const { ask } = setUp(t, {
    runsPerHour: 2,
    work: (b) => {
      runs.push(paths(b));
      return new Promise((done) => (finish = done));
    },
  });
  assert.deepEqual(await ask("one"), []);
  assert.deepEqual(await ask("two"), [], "waits for the first run");
  assert.deepEqual(await ask("three"), ["the agent has used its 2 runs of this hour"]);
  assert.deepEqual(runs, ["one"]);
  finish();
  await flush();
  assert.deepEqual(runs, ["one", "two"]);
});

test("a question runs at once and on its own", async (t) => {
  const { runs, pass, send, ask } = setUp(t);
  await send(wake("a"));
  assert.deepEqual(await ask("why?"), []);
  assert.deepEqual(runs, ["why?"]);
  await pass(1000);
  assert.deepEqual(runs, ["why?", "a"]);
});

test("a failed run runs again with what came in since, three times at most", async (t) => {
  const runs: string[] = [];
  const { failed, pass, send } = setUp(t, {
    work: async (b) => {
      runs.push(`${paths(b)} ${b.attempt}`);
      throw new Error("no answer");
    },
  });
  await send(wake("a"));
  await pass(1000);
  await send(wake("b"));
  await pass(29_999);
  assert.deepEqual(runs, ["a 1"]);
  await pass(1);
  await pass(60_000);
  await pass(3_600_000);
  assert.deepEqual(runs, ["a 1", "a,b 2", "a,b 3"]);
  assert.deepEqual(failed, [30_000, 60_000, undefined]);
  await send(wake("c"));
  await pass(1000);
  assert.equal(runs.at(-1), "c 1");
});

test("a run that changed something outside the twin does not run again", async (t) => {
  let runs = 0;
  const { failed, pass, send } = setUp(t, {
    work: async () => {
      runs += 1;
      throw new Unrepeatable("work order sent, then no answer");
    },
  });
  await send(wake("a"));
  await pass(1000);
  await pass(3_600_000);
  assert.equal(runs, 1);
  assert.deepEqual(failed, [undefined]);
});

test("a question between two attempts neither resets nor repeats", async (t) => {
  const runs: string[] = [];
  const { pass, send, ask } = setUp(t, {
    work: async (b) => {
      runs.push(`${paths(b)} ${b.attempt}`);
      if (!b.question) throw new Error("no answer");
    },
  });
  await send(wake("a"));
  await pass(1000);
  await pass(10_000);
  await ask("why?");
  await pass(19_999);
  assert.deepEqual(runs, ["a 1", "why? 1"], "the pause of 30 s goes on");
  for (let i = 0; i < 10; i += 1) await pass(120_000);
  assert.deepEqual(runs, ["a 1", "why? 1", "a 2", "a 3"]);
});

test("stop ends the run", async (t) => {
  let aborted = false;
  const { actor, pass, send } = setUp(t, {
    work: (_b, signal) =>
      new Promise(() => signal.addEventListener("abort", () => (aborted = true))),
  });
  await send(wake("a"));
  await pass(1000);
  actor.send({ type: "STOP" });
  assert.equal(aborted, true);
  assert.equal(actor.getSnapshot().status, "done");
});
