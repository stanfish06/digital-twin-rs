import { tableFromIPC } from "@uwdata/flechette";
import { Schema } from "effect";
import { TwinEvent } from "./twin.ts";
import type { Reading } from "./wake.ts";

/** Signal batches per second. The runtime sends each signal's latest value in each. */
const RATE_HZ = 10;
const BATCH = 1;
/** Opcode and stream id in front of the Arrow data. */
const HEADER = 5;
const GOOD = 1;
const RECONNECT_MS = [500, 1000, 2000, 5000, 10_000] as const;

const ServerMessage = Schema.fromJsonString(
  Schema.Union([
    Schema.Struct({
      type: Schema.Literal("catalog"),
      signals: Schema.Array(Schema.Tuple([Schema.Number, Schema.String])),
    }),
    Schema.Struct({ type: Schema.Literal("event"), event: TwinEvent }),
    Schema.Struct({ type: Schema.Literal("error"), message: Schema.String }),
  ]),
);
const readMessage = Schema.decodeUnknownOption(ServerMessage);

/** The samples of a binary frame. Signals that the catalog does not list yet are left out. */
export function readBatch(frame: ArrayBuffer, paths: ReadonlyMap<number, string>): Reading[] {
  const bytes = new Uint8Array(frame);
  if (bytes[0] !== BATCH) return [];
  // A copy, since Arrow needs its 8-byte alignment.
  const table = tableFromIPC(bytes.slice(HEADER), { useBigInt: true });
  const ids = table.getChild("signal_id");
  const values = table.getChild("value");
  const quality = table.getChild("quality");
  const out: Reading[] = [];
  for (let k = 0; k < table.numRows; k += 1) {
    const path = paths.get(Number(ids.at(k)));
    if (path === undefined) continue;
    const value = Number(values.at(k));
    out.push({ path, value, good: Number(quality.at(k)) === GOOD && !Number.isNaN(value) });
  }
  return out;
}

export interface StreamOptions {
  readonly url: string;
  /** One exact path, or a prefix ending in `*`. No signals without it. */
  readonly signals: string | undefined;
  readonly events: readonly string[];
  readonly onReadings: (readings: readonly Reading[]) => void;
  readonly onEvent: (event: TwinEvent) => void;
  readonly onOnline: (online: boolean) => void;
  readonly onError: (message: string) => void;
}

/** A connection to the runtime's stream that comes back after it breaks. */
export class Stream {
  readonly #options: StreamOptions;
  #socket: WebSocket | undefined;
  #retry: ReturnType<typeof setTimeout> | undefined;
  #failures = 0;
  #closed = false;

  constructor(options: StreamOptions) {
    this.#options = options;
    this.#connect();
  }

  /** False when the connection is down and the event is lost. */
  publish(event: TwinEvent): boolean {
    if (this.#socket?.readyState !== WebSocket.OPEN) return false;
    this.#socket.send(JSON.stringify({ type: "event", event }));
    return true;
  }

  close(): void {
    this.#closed = true;
    clearTimeout(this.#retry);
    this.#socket?.close();
  }

  #connect(): void {
    const { url, signals, events, onReadings, onEvent, onOnline, onError } = this.#options;
    const socket = new WebSocket(`${url.replace(/^http/, "ws").replace(/\/$/, "")}/v1/stream`);
    socket.binaryType = "arraybuffer";
    this.#socket = socket;
    const paths = new Map<number, string>();
    let online = false;
    socket.addEventListener("open", () => {
      const hello = { type: "hello", role: "monitor", signals, events, max_rate_hz: RATE_HZ };
      socket.send(JSON.stringify(hello));
      this.#failures = 0;
      online = true;
      onOnline(true);
    });
    socket.addEventListener("message", ({ data }: MessageEvent<unknown>) => {
      if (this.#closed) return;
      if (data instanceof ArrayBuffer) {
        onReadings(readBatch(data, paths));
        return;
      }
      const message = readMessage(data);
      if (message._tag === "None") return;
      const m = message.value;
      if (m.type === "catalog") for (const [id, path] of m.signals) paths.set(id, path);
      else if (m.type === "event") onEvent(m.event);
      else onError(m.message);
    });
    // A failed connection also ends in "close"; without a listener, "error" would be thrown.
    socket.addEventListener("error", () => {});
    socket.addEventListener("close", () => {
      if (online) onOnline(false);
      if (this.#closed) return;
      const wait = RECONNECT_MS[Math.min(this.#failures, RECONNECT_MS.length - 1)];
      this.#failures += 1;
      this.#retry = setTimeout(() => this.#connect(), wait);
    });
  }
}
