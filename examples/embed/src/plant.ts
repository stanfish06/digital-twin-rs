import type { Signals } from "@digital-twin-rs/web";

/** Simulated plant data the page writes into the twin: motor temperatures and a unit counter. */
export class Plant {
  /** Motor temperatures drift toward 55 °C with noise; a few run hot. */
  #temps: number[];
  #count = 0;

  constructor(motors: number) {
    this.#temps = Array.from({ length: motors }, (_, i) => (i % 9 === 0 ? 88 : 50 + (i % 7) * 3));
  }

  /** One step of `dt` seconds at line speed `speed` (m/min, 0 when stopped). */
  step(dt: number, speed: number): Signals {
    const out: Record<string, number> = {};
    this.#temps.forEach((t, i) => {
      const target = i % 9 === 0 ? 88 : 45 + speed * 0.2;
      const next = t + (target - t) * Math.min(1, dt * 0.5) + (Math.random() - 0.5) * 0.6;
      this.#temps[i] = next;
      out[`plant/motor/${i}/temp`] = next;
    });
    this.#count += (speed / 60) * dt * 2;
    out["plant/line/count"] = Math.floor(this.#count);
    // Speed on every step, so its chart has a sample per step and not only per change.
    out["plant/line/speed"] = speed;
    return out;
  }
}

/** Seconds between plant writes. */
export const STEP_S = 0.25;
