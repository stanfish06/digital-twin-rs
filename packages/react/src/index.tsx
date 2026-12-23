import {
  type CSSProperties,
  type ReactNode,
  createElement,
  forwardRef,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
} from "react";
import type {
  DigitalTwinElement,
  LoaderStyle,
  SceneSource,
  Signals,
  TwinDocument,
  TwinEvent,
} from "@digital-twin-rs/web";
import "@digital-twin-rs/web";

export type {
  CameraSpec,
  DigitalTwinElement,
  LoaderStyle,
  OpenOptions,
  SceneSource,
  Signals,
  Transition,
  TwinDocument,
  TwinEvent,
} from "@digital-twin-rs/web";

export interface DigitalTwinProps {
  /** Scene file URL, or a name in `scenes`; a new one opens by the document's transition. */
  scene: string;
  /** The scenes that the document and `openScene` can open, by name (compared by reference). */
  scenes?: Readonly<Record<string, SceneSource>>;
  /** Runtime stream URL; without it the app feeds `document` and `signals`. */
  runtime?: string;
  view?: string;
  /** URL of dt_web_bg.wasm when the bundler does not serve it next to the module. */
  wasm?: string;
  hdr?: string;
  /** URL of the folder with the document's scan, splat and map files. */
  assets?: string;
  exposure?: number;
  /** `auto` (default) uses WebGPU, or WebGL2 where the browser has no WebGPU. */
  backend?: "auto" | "webgpu" | "webgl";
  /** Loading animation; `squircle` by default. */
  loader?: LoaderStyle;
  /** Shown while loading in place of a built-in animation. */
  loading?: ReactNode;
  /** Loaded when it changes (compared by reference). */
  document?: TwinDocument;
  /** Written when it changes (compared by reference), stamped with the time of the write. */
  signals?: Signals;
  /** Every twin event: part clicks and hovers, panel buttons, keys, camera moves, app events. */
  onEvent?: (event: TwinEvent) => void;
  onReady?: () => void;
  onError?: (error: Error) => void;
  className?: string;
  style?: CSSProperties;
}

/** The `<digital-twin>` element; the ref is the element, with `write`, `emit`, `openScene`, `back` and `on`. */
export const DigitalTwin = forwardRef<DigitalTwinElement, DigitalTwinProps>(
  function DigitalTwin(props, ref) {
    const el = useRef<DigitalTwinElement>(null);
    // The element exists from the first commit on, which is when React reads the handle.
    useImperativeHandle(ref, () => el.current as DigitalTwinElement, []);
    const handlers = useRef(props);
    handlers.current = props;

    useEffect(() => {
      const e = el.current;
      if (!e) return;
      const onEvent = (ev: CustomEvent<TwinEvent>) => handlers.current.onEvent?.(ev.detail);
      const onReady = () => handlers.current.onReady?.();
      const onError = (ev: CustomEvent<Error>) => handlers.current.onError?.(ev.detail);
      e.addEventListener("twin-event", onEvent);
      e.addEventListener("twin-ready", onReady);
      e.addEventListener("twin-error", onError);
      return () => {
        e.removeEventListener("twin-event", onEvent);
        e.removeEventListener("twin-ready", onReady);
        e.removeEventListener("twin-error", onError);
      };
    }, []);

    useLayoutEffect(() => {
      if (props.scenes && el.current) el.current.scenes = props.scenes;
    }, [props.scenes]);

    useEffect(() => {
      if (props.document) el.current?.load(props.document);
    }, [props.document]);

    useEffect(() => {
      if (props.signals) el.current?.write(props.signals);
    }, [props.signals]);

    const attributes = {
      ref: el,
      scene: props.scene,
      runtime: props.runtime,
      view: props.view,
      wasm: props.wasm,
      hdr: props.hdr,
      assets: props.assets,
      exposure: props.exposure,
      backend: props.backend,
      loader: props.loader,
      class: props.className,
      style: props.style,
    };
    const loading = props.loading && createElement("div", { slot: "loading" }, props.loading);
    return createElement("digital-twin", attributes, loading);
  },
);
