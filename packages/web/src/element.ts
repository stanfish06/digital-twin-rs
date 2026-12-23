import init, { Viewer } from "../wasm/dt_web.js";
import {
  type Backend,
  type Camera,
  type Signals,
  type Sphere,
  type TwinDocument,
  type TwinEvent,
  decodeBackend,
  decodeCamera,
  decodeEvents,
  decodeParts,
  decodeSphere,
  decodeViews,
} from "./schema.js";

/** Attributes read when the viewer starts; changing one restarts it. */
const RESTART = [
  "scene",
  "runtime",
  "wasm",
  "hdr",
  "assets",
  "exposure",
  "cosmic-background",
  "sun-elevation",
  "sun-azimuth",
  "sun",
  "env-intensity",
  "env-yaw",
  "backend",
] as const;

/** One wasm module per page and URL. */
const modules = new Map<string, Promise<unknown>>();
function loadModule(url: string | undefined): Promise<unknown> {
  const key = url ?? "";
  let p = modules.get(key);
  if (!p) {
    p = url ? init({ module_or_path: url }) : init();
    modules.set(key, p);
  }
  return p;
}

async function fetchBytes(url: string, what: string): Promise<Uint8Array> {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${what} ${url}: HTTP ${res.status}`);
  return new Uint8Array(await res.arrayBuffer());
}

/** `*` matches every type, `dt.part.*` every type under `dt.part.`, anything else one type. */
function matches(pattern: string, type: string): boolean {
  if (pattern === "*") return true;
  if (pattern.endsWith(".*")) return type.startsWith(pattern.slice(0, -1));
  return pattern === type;
}

export type TwinEventMap = {
  "twin-event": CustomEvent<TwinEvent>;
  "twin-ready": CustomEvent<null>;
  "twin-error": CustomEvent<Error>;
};

/** Gives back the WebGL context of a canvas no longer drawn to: browsers keep only a few alive. */
function releaseContext(canvas: HTMLCanvasElement): void {
  // Null for a canvas drawn with WebGPU.
  canvas.getContext("webgl2")?.getExtension("WEBGL_lose_context")?.loseContext();
}

/**
 * `<digital-twin scene="/scenes/factory.bin">`: the viewer in a canvas that fills the element.
 *
 * Attributes: `scene` (scene file URL, required), `runtime` (runtime stream URL; without it the
 * app feeds the document and signals), `view` (named view), `wasm` (URL of dt_web_bg.wasm when
 * the bundler does not serve it next to the module), `hdr` (Radiance .hdr environment URL),
 * `assets` (URL of the folder with the document's scan, splat and map files),
 * `exposure`, `backend` (`auto`, the default: WebGPU, or WebGL2 where the browser has no WebGPU;
 * `webgpu` or `webgl` to use only that one). WebGL2 draws no panels.
 *
 * Events: `twin-event` (detail: a TwinEvent the twin dispatched: part clicks and hovers, panel
 * buttons, keys, camera moves, app events), `twin-ready`, `twin-error` (detail: the Error).
 * Calls made before the viewer is ready are queued and run in order once it is.
 */
export class DigitalTwinElement extends HTMLElement {
  static observedAttributes = [
    "scene",
    "runtime",
    "wasm",
    "hdr",
    "assets",
    "view",
    "exposure",
    "cosmic-background",
    "sun-elevation",
    "sun-azimuth",
    "sun",
    "env-intensity",
    "env-yaw",
    "backend",
  ];

  #canvas: HTMLCanvasElement;
  #viewer: Viewer | null = null;
  #queue: ((v: Viewer) => void)[] = [];
  #frame = 0;
  #resize: ResizeObserver | null = null;
  #generation = 0;
  #ready!: Promise<void>;
  #settle: { resolve: () => void; reject: (e: Error) => void } | null = null;
  #document: TwinDocument | null = null;
  #lastFrameMs = 0;

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent =
      ":host{display:block;position:relative;overflow:hidden;min-height:120px}" +
      "canvas{position:absolute;inset:0;width:100%;height:100%;display:block;outline:none;touch-action:none}";
    this.#canvas = this.#createCanvas();
    root.append(style, this.#canvas);
    this.#resetReady();
  }

  /**
   * The canvas the viewer draws into. A restart replaces it and drops listeners added to it; listen
   * on the element instead.
   */
  get canvas(): HTMLCanvasElement {
    return this.#canvas;
  }

  /** Resolves when the viewer draws; rejects with the start error. */
  get ready(): Promise<void> {
    return this.#ready;
  }

  /** The document last given to `load` or the `document` property. */
  get document(): TwinDocument | null {
    return this.#document;
  }

  set document(doc: TwinDocument | null) {
    if (doc) this.load(doc);
  }

  /** Milliseconds the last rendered frame spent in the viewer (CPU side). */
  get lastFrameMs(): number {
    return this.#lastFrameMs;
  }

  connectedCallback(): void {
    this.#start();
  }

  disconnectedCallback(): void {
    this.#stop();
  }

  attributeChangedCallback(name: string, old: string | null, value: string | null): void {
    if (old === value || !this.isConnected) return;
    if ((RESTART as readonly string[]).includes(name)) {
      this.#stop();
      this.#start();
    } else if (name === "view" && value) {
      this.goTo(value);
    }
  }

  /** Replaces the document; throws (or rejects `ready`) with the viewer's schema error. */
  load(doc: TwinDocument): void {
    this.#document = doc;
    const json = JSON.stringify(doc);
    this.#run((v) => v.load(json));
  }

  /** Writes signal values at `time` (default now). Bindings, panels, charts and rules see them. */
  write(values: Signals, time: Date | number = Date.now()): void {
    const json = JSON.stringify(values);
    const ms = typeof time === "number" ? time : time.getTime();
    this.#run((v) => v.write(json, ms));
  }

  /** Queues an app event; the document's rules see it and it comes back as a `twin-event`. */
  emit(type: string, data: unknown = {}): void {
    const json = JSON.stringify(data);
    this.#run((v) => v.emit(type, json));
  }

  /** Selects a part as a click would (null clears); resolves false when no part has the id. */
  select(partId: number | null): Promise<boolean> {
    return this.#call((v) => v.select(partId ?? undefined));
  }

  /** Turns the camera to a part, keeping its direction; resolves false when no part has the id. */
  focusPart(partId: number): Promise<boolean> {
    return this.#call((v) => v.focus(partId));
  }

  /** Moves the camera to a named view of the scene. */
  goTo(view: string): Promise<boolean> {
    return this.#call((v) => v.go_to(view));
  }

  views(): Promise<readonly string[]> {
    return this.#call((v) => decodeViews(v.views()));
  }

  /** The part id of the `n`th part of `family` (the `{n}` of signal paths); null when absent. */
  partId(family: string, n: number): Promise<number | null> {
    return this.#call((v) => v.part_id(family, n) ?? null);
  }

  /** Bounding sphere of a part where it is now, after document motions; null when absent. */
  partSphere(partId: number): Promise<Sphere | null> {
    return this.#call((v) => decodeSphere(v.part_sphere(partId)));
  }

  /** Part count per mesh family ("motor", "cabinet", ...); `{n}` in signal paths runs below it. */
  parts(): Promise<Readonly<Record<string, number>>> {
    return this.#call((v) => decodeParts(v.parts()));
  }

  /**
   * The graphics API in use. Not named `backend`: React sets a prop as a property when the element
   * has one of that name, and the attribute would never change.
   */
  activeBackend(): Promise<Backend> {
    return this.#call((v) => decodeBackend(v.backend()));
  }

  camera(): Promise<Camera> {
    return this.#call((v) => decodeCamera(v.camera()));
  }

  /** The panels on screen with their resolved text and values (for tests and debugging). */
  panels(): Promise<unknown> {
    return this.#call((v) => JSON.parse(v.panels()) as unknown);
  }

  /** Whether the runtime connection is open (false without a `runtime` attribute). */
  connected(): Promise<boolean> {
    return this.#call((v) => v.connected());
  }

  /** Calls `handler` for twin events whose type matches `pattern`; returns the unsubscribe call. */
  on(pattern: string, handler: (event: TwinEvent) => void): () => void {
    const listener = (e: Event) => {
      const ev = (e as CustomEvent<TwinEvent>).detail;
      if (matches(pattern, ev.type)) handler(ev);
    };
    this.addEventListener("twin-event", listener);
    return () => this.removeEventListener("twin-event", listener);
  }

  #resetReady(): void {
    this.#ready = new Promise<void>((resolve, reject) => {
      this.#settle = { resolve, reject };
    });
    // A rejection nobody awaits is reported through twin-error, not as unhandled.
    this.#ready.catch(() => undefined);
  }

  #run(op: (v: Viewer) => void): void {
    if (this.#viewer) {
      op(this.#viewer);
      return;
    }
    this.#queue.push(op);
  }

  #call<T>(op: (v: Viewer) => T): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      this.#run((v) => {
        try {
          resolve(op(v));
        } catch (e) {
          reject(e instanceof Error ? e : new Error(String(e)));
        }
      });
    });
  }

  /** A start failure: rejects `ready` and reports it. */
  #fail(e: unknown): void {
    this.#settle?.reject(this.#report(e));
    this.#settle = null;
  }

  #report(e: unknown): Error {
    const err = e instanceof Error ? e : new Error(String(e));
    this.dispatchEvent(new CustomEvent("twin-error", { detail: err }));
    return err;
  }

  #sizeCanvas(width: number, height: number): void {
    this.canvas.width = Math.max(1, Math.round(width));
    this.canvas.height = Math.max(1, Math.round(height));
  }

  async #start(): Promise<void> {
    const generation = ++this.#generation;
    const scene = this.getAttribute("scene");
    if (!scene) return this.#fail(new Error("<digital-twin> needs a scene attribute"));
    const dpr = window.devicePixelRatio || 1;
    this.#sizeCanvas(this.clientWidth * dpr, this.clientHeight * dpr);
    const canvas = this.#canvas;
    try {
      const hdrUrl = this.getAttribute("hdr");
      const [bytes, hdr] = await Promise.all([
        fetchBytes(scene, "scene"),
        hdrUrl ? fetchBytes(hdrUrl, "environment") : Promise.resolve(undefined),
        loadModule(this.getAttribute("wasm") ?? undefined),
      ]);
      if (generation !== this.#generation) return;
      const num = (name: string): number | undefined => {
        const raw = this.getAttribute(name);
        if (raw === null || raw.trim() === "") return undefined;
        const n = Number(raw);
        return Number.isFinite(n) ? n : undefined;
      };
      const cosmicAttr = this.getAttribute("cosmic-background");
      const options = {
        view: this.getAttribute("view") ?? undefined,
        runtime: this.getAttribute("runtime") ?? undefined,
        assets: this.getAttribute("assets") ?? undefined,
        source: this.id ? `digital-twin#${this.id}` : undefined,
        exposure: num("exposure"),
        cosmicBackground: cosmicAttr !== null ? cosmicAttr !== "false" : undefined,
        sunElevation: num("sun-elevation"),
        sunAzimuth: num("sun-azimuth"),
        sun: num("sun"),
        envIntensity: num("env-intensity"),
        envYaw: num("env-yaw"),
        backend: this.getAttribute("backend") ?? undefined,
      };
      const viewer = await Viewer.create(canvas, bytes, JSON.stringify(options), hdr);
      if (generation !== this.#generation) {
        viewer.free();
        releaseContext(canvas);
        return;
      }
      this.#viewer = viewer;
      viewer.resize(this.canvas.width, this.canvas.height, dpr);
      // Queued calls run in order; a failing one (e.g. a bad document) is reported, the rest run.
      for (const op of this.#queue.splice(0)) {
        try {
          op(viewer);
        } catch (e) {
          this.#report(e);
        }
      }
      this.#observeSize();
      this.#settle?.resolve();
      this.#settle = null;
      this.dispatchEvent(new CustomEvent("twin-ready", { detail: null }));
      this.#loop();
    } catch (e) {
      if (!this.#viewer || canvas !== this.#canvas) releaseContext(canvas);
      if (generation === this.#generation) this.#fail(e);
    }
  }

  #stop(): void {
    this.#generation++;
    cancelAnimationFrame(this.#frame);
    this.#resize?.disconnect();
    this.#resize = null;
    if (this.#viewer) {
      this.#viewer.free();
      this.#viewer = null;
      releaseContext(this.#canvas);
    }
    // A canvas keeps the context type it was first given, and the next start may use the other.
    const focused = this.shadowRoot?.activeElement === this.#canvas;
    const canvas = this.#createCanvas();
    this.#canvas.replaceWith(canvas);
    this.#canvas = canvas;
    if (focused) canvas.focus({ preventScroll: true });
    this.#settle?.reject(new Error("<digital-twin> was removed before it was ready"));
    this.#resetReady();
    // A document survives a restart.
    if (this.#document) this.load(this.#document);
  }

  #observeSize(): void {
    this.#resize = new ResizeObserver((entries) => {
      const e = entries[entries.length - 1];
      const v = this.#viewer;
      if (!e || !v) return;
      const dpr = window.devicePixelRatio || 1;
      const box = e.devicePixelContentBoxSize?.[0];
      const w = box ? box.inlineSize : e.contentRect.width * dpr;
      const h = box ? box.blockSize : e.contentRect.height * dpr;
      this.#sizeCanvas(w, h);
      v.resize(this.canvas.width, this.canvas.height, dpr);
    });
    try {
      this.#resize.observe(this, { box: "device-pixel-content-box" });
    } catch {
      this.#resize.observe(this);
    }
  }

  #loop(): void {
    const tick = () => {
      const v = this.#viewer;
      if (!v) return;
      const t0 = performance.now();
      if (v.frame()) this.#lastFrameMs = performance.now() - t0;
      const json = v.take_events();
      if (json) {
        for (const ev of decodeEvents(JSON.parse(json))) {
          this.dispatchEvent(new CustomEvent("twin-event", { detail: ev }));
        }
      }
      this.#frame = requestAnimationFrame(tick);
    };
    this.#frame = requestAnimationFrame(tick);
  }

  /** Pointer coordinates in canvas device pixels. */
  #at(e: MouseEvent): [number, number] {
    const r = this.canvas.getBoundingClientRect();
    const sx = this.canvas.width / Math.max(1, r.width);
    const sy = this.canvas.height / Math.max(1, r.height);
    return [(e.clientX - r.left) * sx, (e.clientY - r.top) * sy];
  }

  /** A canvas with its input bound. */
  #createCanvas(): HTMLCanvasElement {
    const c = document.createElement("canvas");
    c.tabIndex = 0;
    c.addEventListener("webglcontextlost", () => {
      if (c !== this.#canvas || !this.#viewer) return;
      cancelAnimationFrame(this.#frame);
      this.#report(
        new Error(
          "the browser took the WebGL context away; set an attribute or re-add the element to restart",
        ),
      );
    });
    c.addEventListener("pointerdown", (e) => {
      c.focus({ preventScroll: true });
      c.setPointerCapture(e.pointerId);
      const [x, y] = this.#at(e);
      this.#viewer?.pointer_move(x, y);
      this.#viewer?.pointer_down(e.button);
    });
    c.addEventListener("pointermove", (e) => {
      const [x, y] = this.#at(e);
      this.#viewer?.pointer_move(x, y);
    });
    c.addEventListener("pointerup", (e) => {
      const [x, y] = this.#at(e);
      this.#viewer?.pointer_move(x, y);
      this.#viewer?.pointer_up(e.button);
    });
    c.addEventListener("pointerleave", () => this.#viewer?.pointer_leave());
    c.addEventListener("contextmenu", (e) => e.preventDefault());
    c.addEventListener(
      "wheel",
      (e) => {
        e.preventDefault();
        // Pixel deltas (trackpads, most mice in Chromium) at 100 per step; line deltas are steps.
        const steps = e.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? -e.deltaY / 100 : -e.deltaY;
        this.#viewer?.wheel(steps);
      },
      { passive: false },
    );
    c.addEventListener("keydown", (e) => this.#viewer?.key(e.key));
    return c;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "digital-twin": DigitalTwinElement;
  }
  interface HTMLElementEventMap extends TwinEventMap {}
}

/** Registers `<digital-twin>` (once; a second import of the package does not throw). */
export function define(tag = "digital-twin"): void {
  if (!customElements.get(tag)) customElements.define(tag, class extends DigitalTwinElement {});
}
