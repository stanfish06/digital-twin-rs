// A 3D map of the site in a panel: the document of `make map-viewer`, with line states from the page.
import "@digital-twin-rs/web";
import doc from "../../../crates/dt-runtime/documents/site.json";
import { LOG_SIZE, NOISY, describe } from "./events";

const LINES = 8;
// Line states in the document: 0 stopped, 1 running, 2 fault.
const RUNNING = 1;
const FAULT = 2;

const twin = document.querySelector("digital-twin")!;
const fault = document.querySelector<HTMLInputElement>("#fault")!;
const log = document.querySelector<HTMLOListElement>("#events")!;

twin.load(doc);
twin.addEventListener("twin-error", (e) => console.error(e.detail));

const writeLines = () => {
  const at = Number(fault.value);
  const states = Array.from({ length: LINES }, (_, i) => [
    `line/${i}/state`,
    i === at ? FAULT : RUNNING,
  ]);
  twin.write(Object.fromEntries(states));
};
fault.addEventListener("input", writeLines);
writeLines();

twin.on("*", (e) => {
  if (NOISY.has(e.type)) return;
  const li = document.createElement("li");
  li.textContent = describe(e);
  li.dataset.type = e.type;
  log.prepend(li);
  while (log.children.length > LOG_SIZE) log.lastElementChild?.remove();
});
