import assert from "node:assert/strict";
import { test } from "node:test";
import {
  SignalWake,
  SignalWatch,
  matches,
  milliseconds,
  signal,
  streamFilter,
} from "../src/wake.ts";

const read = (w: SignalWatch, value: number, now: number, path = "motor/1/temp", good = true) => {
  w.read({ path, value, good }, now);
  return w.due(now).map((c) => [c.path, c.value]);
};

test("durations take numbers and units", () => {
  assert.deepEqual(
    [250, "250ms", "1.5s", "2m", "1h"].map((d) => milliseconds(d as "1s")),
    [250, 250, 1500, 120_000, 3_600_000],
  );
  for (const bad of ["", "5", "5 s", "-1s", Number.NaN, -1]) {
    assert.throws(() => milliseconds(bad as "1s"), /not a duration/);
  }
});

test("a glob matches as in the runtime", () => {
  const cases: [string, string, boolean][] = [
    ["line/motor/*/temp", "line/motor/12/temp", true],
    ["line/motor/*/temp", "line/motor/12/speed", false],
    ["line/motor/1/temp", "line/motor/1/temp", true],
    ["line/motor/1/temp", "line/motor/1/temperature", false],
    ["*", "anything", true],
    ["a*a", "a", false],
    ["*/x/*/x", "1/x/2/x", true],
    ["*/x/*/x", "1/x", false],
  ];
  for (const [pattern, path, want] of cases) {
    assert.equal(matches(pattern, path), want, `${pattern} on ${path}`);
  }
});

test("the stream filter covers every path", () => {
  assert.equal(streamFilter([]), undefined);
  assert.equal(streamFilter(["a/b"]), "a/b");
  assert.equal(streamFilter(["line/motor/*/temp"]), "line/motor/*");
  assert.equal(streamFilter(["line/motor/*/temp", "line/cabinet/3/alarm"]), "line/*");
  assert.equal(streamFilter(["agv/0/x", "line/belt"]), "*");
});

test("a value has to stay inside the limits for the whole time", () => {
  const w = new SignalWatch([signal("motor/*/temp").above(80).for("30s")]);
  assert.deepEqual(read(w, 85, 0), []);
  assert.equal(w.next(), 30_000);
  assert.deepEqual(read(w, 79, 20_000), []);
  assert.equal(w.next(), undefined);
  assert.deepEqual(read(w, 90, 25_000), []);
  // No new sample is needed: the value has not changed, and time passes.
  assert.deepEqual(w.due(54_999), []);
  assert.deepEqual(
    w.due(55_000).map((c) => c.value),
    [90],
  );
  assert.deepEqual(w.due(99_000), []);
});

test("a signal wakes again only after it came back", () => {
  const plain = new SignalWatch([signal("motor/*/temp").above(80)]);
  const wide = new SignalWatch([signal("motor/*/temp").above(80).rearm(70)]);
  const values = [81, 79, 82, 69, 83];
  const fired = (w: SignalWatch) => values.map((v, i) => read(w, v, i).length);
  assert.deepEqual(fired(plain), [1, 0, 1, 0, 1]);
  assert.deepEqual(fired(wide), [1, 0, 0, 0, 1]);
});

test("a recovery wakes once, after a wake", () => {
  const w = new SignalWatch([signal("motor/*/temp").above(80).rearm(70).recovery()]);
  const back = [60, 81, 75, 69, 60].map((v, i) => {
    w.read({ path: "motor/1/temp", value: v, good: true }, i);
    return w.due(i).map((c) => (c.back ? "back" : "in"));
  });
  assert.deepEqual(back, [[], ["in"], [], ["back"], []]);
});

test("with two limits, the side of rearm decides", () => {
  const states = (rearm: number, values: number[]) => {
    const w = new SignalWatch([signal("motor/*/temp").above(20).below(30).rearm(rearm).recovery()]);
    return values.flatMap((value, i) => {
      w.read({ path: "motor/1/temp", value, good: true }, i);
      return w.due(i).map((c) => `${value} ${c.back ? "back" : "in"}`);
    });
  };
  const values = [25, 31, 25, 15, 25, 9, 25];
  assert.deepEqual(states(10, values), ["25 in", "9 back", "25 in"]);
  assert.deepEqual(states(40, [25, 31, 9, 25, 41, 25]), ["25 in", "41 back", "25 in"]);
});

test("bad samples neither wake nor rearm", () => {
  const w = new SignalWatch([signal("motor/*/temp").above(80).for("1s")]);
  read(w, 90, 0);
  assert.deepEqual(read(w, 90, 900, "motor/1/temp", false), []);
  assert.deepEqual(w.due(2000), []);
  read(w, 90, 2000);
  assert.equal(w.due(3000).length, 1);
  read(w, 0, 3100, "motor/1/temp", false);
  read(w, 90, 3200);
  assert.deepEqual(w.due(9000), []);
});

test("time offline does not count", () => {
  const w = new SignalWatch([signal("motor/*/temp").above(80).for("10s")]);
  read(w, 90, 0);
  w.offline();
  assert.deepEqual(w.due(60_000), []);
  read(w, 90, 60_000);
  assert.deepEqual(w.due(69_999), []);
  assert.equal(w.due(70_000).length, 1);
});

test("signals and limits are independent", () => {
  const w = new SignalWatch([signal("motor/*/temp").above(80), signal("motor/1/*").below(10)]);
  assert.deepEqual(read(w, 5, 0), [["motor/1/temp", 5]]);
  assert.deepEqual(read(w, 85, 1), [["motor/1/temp", 85]]);
  assert.deepEqual(read(w, 85, 1, "motor/2/temp"), [["motor/2/temp", 85]]);
  assert.deepEqual(read(w, 85, 1, "fan/2/temp"), []);
});

test("a condition reads as words", () => {
  const w = signal("x").above(20).below(30).for("90s");
  assert.ok(w instanceof SignalWake);
  assert.equal(String(w), "above 20 and below 30 for 90 s");
});
