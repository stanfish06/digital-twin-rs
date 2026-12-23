/** Motors and cabinets of the factory that `make agent-demo` shows; machine n has number n of each. */
const MACHINES = 48;
const HZ = 10;
/** Degrees: the swing of a healthy motor, and how hot a faulty one gets. */
const NORMAL = 50;
const SWING = 5;
const HOT = 94;
/** Share of the way to its target that a motor's temperature goes each second. */
const RATE = 0.35;

/**
 * A simulated plant that writes its signals to a runtime. When a machine fails, its cabinet
 * raises an alarm and its motor heats up.
 */
export class Plant {
  readonly #socket: WebSocket;
  readonly #failed = new Set<number>();
  readonly #heat = new Float64Array(MACHINES);
  readonly #timer: ReturnType<typeof setInterval>;
  #ticks = 0;

  constructor(url: string) {
    this.#socket = new WebSocket(`${url.replace(/^http/, "ws")}/v1/stream`);
    this.#socket.addEventListener("open", () => {
      this.#socket.send(JSON.stringify({ type: "hello", role: "producer" }));
    });
    this.#timer = setInterval(() => this.#step(), 1000 / HZ);
  }

  /** `alarm` false: the motor heats up without an alarm of its cabinet. */
  fail(machine: number, alarm = true): void {
    this.#failed.add(machine);
    if (alarm) this.#alarms.add(machine);
  }

  repair(machine: number): void {
    this.#failed.delete(machine);
    this.#alarms.delete(machine);
  }

  /** An alarm without a hot motor. */
  alarm(machine: number): void {
    this.#alarms.add(machine);
  }

  stop(): void {
    clearInterval(this.#timer);
    this.#socket.close();
  }

  readonly #alarms = new Set<number>();

  #step(): void {
    this.#ticks += 1;
    const t = this.#ticks / HZ;
    const samples: { path: string; value: number }[] = [];
    for (let n = 0; n < MACHINES; n += 1) {
      const target = this.#failed.has(n) ? HOT - NORMAL : 0;
      this.#heat[n]! += ((target - this.#heat[n]!) * RATE) / HZ;
      // The failed motor flickers around the limit less than the agent's rearm distance.
      const value = NORMAL + this.#heat[n]! + SWING * Math.sin(0.7 * t + n);
      samples.push({ path: `line/motor/${n}/temp`, value });
      samples.push({ path: `line/cabinet/${n}/alarm`, value: this.#alarms.has(n) ? 1 : 0 });
    }
    if (this.#socket.readyState !== WebSocket.OPEN) return;
    this.#socket.send(JSON.stringify({ type: "write", samples }));
  }
}
