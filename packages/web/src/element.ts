import init, { Viewer } from "../wasm/dt_web.js";
import { LOADER_CSS, Loader } from "./loader.js";
import {
  type Backend,
  type Camera,
  type CameraSpec,
  type OpenOptions,
  type SceneRequest,
  type SceneSource,
  type Signals,
  type Sphere,
  type Stop,
  type Transition,
  type TwinDocument,
  type TwinEvent,
  decodeBackend,
  decodeCamera,
  decodeEvents,
  decodeParts,
  decodeRequest,
  decodeSphere,
  decodeStops,
  decodeTrail,
  decodeViews,
} from "./schema.js";

/** An `openScene` call whose scene has not come yet. */
interface Opening {
  scene: string;
  resolve: () => void;
  reject: (e: Error) => void;
}

/** Attributes read when the viewer starts; changing one restarts it. */
const RESTART = [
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
 * Attributes: `scene` (scene file URL, required; a new one opens like `openScene`), `runtime` (runtime stream URL; without it the
 * app feeds the document and signals), `view` (named view), `wasm` (URL of dt_web_bg.wasm when
 * the bundler does not serve it next to the module), `hdr` (Radiance .hdr environment URL),
 * `assets` (URL of the folder with the document's scan, splat and map files),
 * `exposure`, `backend` (`auto`, the default: WebGPU, or WebGL2 where the browser has no WebGPU;
 * `webgpu` or `webgl` to use only that one), `loader` (loading animation: `squircle`, the default,
 * `ring`, `dots`, `bars`, `grid`, `fold`, `line`, `sheen` or `none`). WebGL2 draws no panels.
 *
 * A child with `slot="loading"` takes the place of the loading animation. `--twin-loader-color` and
 * `--twin-loader-size` style the built-in ones.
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
    "loader",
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
  /** The scenes that can be opened, by name. */
  #sources = new Map<string, SceneSource>();
  /** The document last loaded in each scene, for the way back. */
  #documents = new Map<string, TwinDocument>();
  /** Name of the open scene: its key in `scenes`, or its URL. */
  #scene = "";
  /** Place and stops of the viewer that stopped, for the next one. */
  #trail: unknown;
  #opening: Opening | null = null;
  #stillness = window.matchMedia("(prefers-reduced-motion: reduce)");
  #onStillness = () => this.#viewer?.set_reduced_motion(this.#stillness.matches);
  #lastFrameMs = 0;
  #loader = new Loader();
  /** The viewer has drawn a picture, so the loader stands over a scene. */
  #drawn = false;
  /** The scene's URL is read, and the viewer starts or runs. */
  #started = false;

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent =
      ":host{display:block;position:relative;overflow:hidden;min-height:120px}" +
      "canvas{position:absolute;inset:0;width:100%;height:100%;display:block;outline:none;touch-action:none}" +
      LOADER_CSS;
    this.#canvas = this.#createCanvas();
    root.append(style, this.#canvas, this.#loader.root);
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

  /**
   * The scenes by the names that `openScene` and the document's `scene` actions use. A document can
   * only open what is listed here.
   */
  get scenes(): Readonly<Record<string, SceneSource>> {
    return Object.fromEntries(this.#sources);
  }

  set scenes(scenes: Readonly<Record<string, SceneSource>>) {
    const old = this.#scene || this.getAttribute("scene");
    const url = old ? (this.#sources.get(old)?.scene ?? old) : null;
    const before = this.#sources;
    this.#sources = new Map(Object.entries(scenes));
    // A new document for a scene takes the place of the one it was left with.
    for (const [name, source] of this.#sources) {
      if (source.document !== before.get(name)?.document) this.#documents.delete(name);
    }
    if (!old || !url) return;
    if (!this.#sources.has(old)) {
      // The scene attribute gave a URL; from now on the open scene goes by its name.
      const name = this.#nameOf(url);
      this.#scene = name;
      if (this.#viewer && name !== old) this.#viewer.rename(old, name);
    }
    const source = this.#sources.get(this.#scene || old);
    if (!this.#document && source?.document && !this.hasAttribute("runtime")) {
      this.load(source.document);
    }
    // The name was taken for a URL when the viewer started.
    if (source?.scene !== url && this.#started && !this.#viewer) {
      this.#stop();
      void this.#start();
    }
  }

  /** Name of the open scene: its key in `scenes`, or its URL. */
  get currentScene(): string {
    return this.#scene;
  }

  connectedCallback(): void {
    this.#stillness.addEventListener("change", this.#onStillness);
    void this.#start();
  }

  disconnectedCallback(): void {
    this.#stillness.removeEventListener("change", this.#onStillness);
    this.#stop();
  }

  attributeChangedCallback(name: string, old: string | null, value: string | null): void {
    if (old === value) return;
    if (name === "scene") {
      this.#sceneAttribute(value);
      return;
    }
    if (name === "loader") {
      this.#loader.style = value;
      return;
    }
    if (!this.isConnected) return;
    if ((RESTART as readonly string[]).includes(name)) {
      this.#stop();
      void this.#start();
    } else if (name === "view" && value) {
      this.goTo(value);
    }
  }

  /** A new `scene` attribute: opens it from the scene on screen, or starts with it. */
  #sceneAttribute(value: string | null): void {
    const name = value ? this.#nameOf(value) : "";
    if (name && name === this.#scene) return;
    if (name && this.#viewer) {
      // A failure is reported as twin-error.
      this.openScene(name).catch(() => undefined);
      return;
    }
    const running = this.isConnected;
    if (running) this.#stop();
    this.#scene = name;
    this.#trail = undefined;
    if (running) void this.#start();
  }

  /** The name of a scene given by name or URL; a URL of its own is added to `scenes`. */
  #nameOf(scene: string): string {
    if (this.#sources.has(scene)) return scene;
    const found = [...this.#sources].find(([, s]) => s.scene === scene);
    if (found) return found[0];
    this.#sources.set(scene, { scene });
    return scene;
  }

  /** Replaces the document; throws (or rejects `ready`) with the viewer's schema error. */
  load(doc: TwinDocument): void {
    this.#document = doc;
    if (this.#scene) this.#documents.set(this.#scene, doc);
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

  /**
   * Moves the camera to a view and leaves a stop for `back`; `fly` without a transition. Resolves
   * false when there is no such view or part.
   */
  goTo(view: CameraSpec, transition?: Transition): Promise<boolean> {
    const how = transition === undefined ? undefined : JSON.stringify(transition);
    return this.#call((v) => v.go_to(JSON.stringify(view), how));
  }

  /**
   * Opens another scene, given by its name in `scenes` or the URL of its file, and leaves a stop for
   * `back`. The scene on screen stays until the new one can be drawn. Resolves when the new scene
   * comes in; rejects, with the old scene in place, when it cannot be loaded or another call
   * replaces this one.
   */
  openScene(scene: string, options: OpenOptions = {}): Promise<void> {
    const to = this.#nameOf(scene);
    return new Promise<void>((resolve, reject) => {
      this.#run((v) => {
        if (to === this.#scene && !v.leaving()) {
          if (options.view !== undefined) {
            v.go_to(JSON.stringify(options.view), JSON.stringify(options.transition ?? "fly"));
          }
          resolve();
          return;
        }
        this.#replaceOpening({ scene: to, resolve, reject });
        try {
          v.depart(JSON.stringify({ to, ...options }));
        } catch (e) {
          this.#opening = null;
          reject(e instanceof Error ? e : new Error(String(e)));
        }
      });
    });
  }

  /**
   * Goes back to the last stop with its camera, selection and open panels; with `"scene"` to where
   * the last scene was left. Resolves false when there is no stop.
   */
  back(to: "stop" | "scene" = "stop"): Promise<boolean> {
    return this.#call((v) => v.back(to === "scene"));
  }

  /** The places that `back` returns to, oldest first. */
  stops(): Promise<readonly Stop[]> {
    return this.#call((v) => decodeStops(v.stops()));
  }

  /** Whether the camera flies, a transition runs or a scene is loading. */
  moving(): Promise<boolean> {
    return this.#call((v) => v.moving());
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

  #replaceOpening(next: Opening | null, why = "another scene was opened"): void {
    this.#opening?.reject(new Error(why));
    this.#opening = next;
  }

  /** Loads the scene that the viewer asked for and hands it over. */
  async #fulfil({ id, scene: name }: SceneRequest, viewer: Viewer): Promise<void> {
    if (this.#opening?.scene !== name) this.#replaceOpening(null);
    const opening = this.#opening;
    try {
      const source = this.#sources.get(name);
      if (!source) throw new Error(`no scene "${name}": add it to the element's scenes`);
      const bytes = await fetchBytes(source.scene, "scene");
      // Freed by a restart, which starts at the place the camera left.
      if (viewer !== this.#viewer) return;
      const doc = this.#documents.get(name) ?? source.document ?? this.#document;
      const json = doc && !this.hasAttribute("runtime") ? JSON.stringify(doc) : undefined;
      if (!viewer.open(id, bytes, json)) return;
      if (this.#document) this.#documents.set(this.#scene, this.#document);
      this.#scene = name;
      this.#document = doc;
      if (doc) this.#documents.set(name, doc);
      opening?.resolve();
    } catch (e) {
      // The viewer restarted, or another choice or the way back took the place of this one.
      if (viewer !== this.#viewer || !viewer.fail(id)) return;
      opening?.reject(this.#report(e));
    }
    if (this.#opening === opening) this.#opening = null;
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
    this.#loader.show(false, false);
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
    // A page that sets `scenes` right after its import comes first.
    await Promise.resolve();
    if (generation !== this.#generation) return;
    this.#started = true;
    this.#drawn = false;
    this.#loader.show(true, false);
    const given = this.getAttribute("scene");
    if (!this.#scene && given) this.#scene = this.#nameOf(given);
    const source = this.#sources.get(this.#scene);
    if (!source?.scene) return this.#fail(new Error("<digital-twin> needs a scene attribute"));
    if (!this.#document && source.document && !this.hasAttribute("runtime")) {
      this.load(source.document);
    }
    const dpr = window.devicePixelRatio || 1;
    this.#sizeCanvas(this.clientWidth * dpr, this.clientHeight * dpr);
    const canvas = this.#canvas;
    try {
      const hdrUrl = this.getAttribute("hdr");
      const [bytes, hdr] = await Promise.all([
        fetchBytes(source.scene, "scene"),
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
        scene: this.#scene,
        trail: this.#trail,
        reducedMotion: this.#stillness.matches,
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
      // `scenes` can have given the scene a name while the viewer started.
      viewer.rename(options.scene, this.#scene);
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
    this.#started = false;
    cancelAnimationFrame(this.#frame);
    this.#resize?.disconnect();
    this.#resize = null;
    this.#replaceOpening(null);
    if (this.#viewer) {
      this.#trail = decodeTrail(this.#viewer.trail());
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
      const loading = v.loading();
      this.#loader.show(loading, this.#drawn);
      this.#drawn ||= !loading;
      const request = v.take_request();
      if (request) void this.#fulfil(decodeRequest(request), v);
      else if (this.#opening && !v.leaving()) {
        this.#replaceOpening(null, "the way to the scene was cancelled");
      }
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
