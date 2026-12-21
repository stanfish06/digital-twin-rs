// The document and signals come from a runtime: ?runtime=ws://127.0.0.1:8320/v1/stream.
import "@digital-twin-rs/web";
import { LOG_SIZE, NOISY, describe } from "./events";

const DEFAULT_RUNTIME = "ws://127.0.0.1:8320/v1/stream";

const twin = document.querySelector("digital-twin")!;
const log = document.querySelector<HTMLOListElement>("#events")!;
twin.setAttribute(
  "runtime",
  new URLSearchParams(location.search).get("runtime") ?? DEFAULT_RUNTIME,
);
// ?backend=webgl (or webgpu) forces one graphics API.
const backend = new URLSearchParams(location.search).get("backend");
if (backend) twin.setAttribute("backend", backend);
twin.addEventListener("twin-error", (e) => console.error(e.detail));

twin.on("*", (e) => {
  if (NOISY.has(e.type)) return;
  const li = document.createElement("li");
  li.textContent = describe(e);
  li.dataset.type = e.type;
  log.prepend(li);
  while (log.children.length > LOG_SIZE) log.lastElementChild?.remove();
});
