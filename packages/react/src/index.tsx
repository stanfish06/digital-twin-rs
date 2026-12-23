import {
  type CSSProperties,
  createElement,
  forwardRef,
  useEffect,
  useImperativeHandle,
  useRef,
} from "react";
import type { DigitalTwinElement, Signals, TwinDocument, TwinEvent } from "@digital-twin-rs/web";
import "@digital-twin-rs/web";

export type { DigitalTwinElement, Signals, TwinDocument, TwinEvent } from "@digital-twin-rs/web";

export interface DigitalTwinProps {
  /** Scene file URL. */
  scene: string;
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

/** The `<digital-twin>` element; the ref is the element, with `write`, `emit`, `select` and `on`. */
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

    useEffect(() => {
      if (props.document) el.current?.load(props.document);
    }, [props.document]);

    useEffect(() => {
      if (props.signals) el.current?.write(props.signals);
    }, [props.signals]);

    return createElement("digital-twin", {
      ref: el,
      scene: props.scene,
      runtime: props.runtime,
      view: props.view,
      wasm: props.wasm,
      hdr: props.hdr,
      assets: props.assets,
      exposure: props.exposure,
      backend: props.backend,
      class: props.className,
      style: props.style,
    });
  },
);
