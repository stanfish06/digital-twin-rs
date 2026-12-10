import type { TwinEvent } from "@digital-twin-rs/web";

/** Events fired continuously while the pointer or camera moves. */
export const NOISY = new Set(["dt.part.hover", "dt.camera.move"]);

/** Events kept in the page's log. */
export const LOG_SIZE = 30;

export function describe(e: TwinEvent): string {
  return `${e.type} ${JSON.stringify(e.data)}`;
}
