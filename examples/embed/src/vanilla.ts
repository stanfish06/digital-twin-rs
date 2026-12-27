import "@digital-twin-rs/web";
import doc from "./document.json";
import { LOG_SIZE, NOISY, describe } from "./events";
import { Plant, STEP_S } from "./plant";

const twin = document.querySelector("digital-twin")!;
const speed = document.querySelector<HTMLInputElement>("#speed")!;
const running = document.querySelector<HTMLInputElement>("#running")!;
const through = document.querySelector<HTMLInputElement>("#through")!;
const part = document.querySelector<HTMLInputElement>("#part")!;
const noisy = document.querySelector<HTMLInputElement>("#noisy")!;
const log = document.querySelector<HTMLOListElement>("#events")!;

// ?backend=webgl (or webgpu) forces one graphics API.
const backend = new URLSearchParams(location.search).get("backend");
if (backend) twin.setAttribute("backend", backend);

twin.load(doc);
twin.addEventListener("twin-error", (e) => console.error(e.detail));

const writeLine = () =>
  twin.write({
    "plant/line/speed": running.checked ? Number(speed.value) : 0,
    "plant/line/running": running.checked,
  });
speed.addEventListener("input", writeLine);
running.addEventListener("change", writeLine);
writeLine();
through.addEventListener("input", () =>
  twin.write({ "view/cabinets": Number(through.value) / 100 }),
);

document.querySelector("#select")!.addEventListener("click", () => {
  const id = Number(part.value);
  void twin.focusPart(id);
  void twin.select(id);
});

twin.on("*", (e) => {
  if (NOISY.has(e.type) && !noisy.checked) return;
  const li = document.createElement("li");
  li.textContent = describe(e);
  li.dataset.type = e.type;
  log.prepend(li);
  while (log.children.length > LOG_SIZE) log.lastElementChild?.remove();
});

const parts = await twin.parts();
const plant = new Plant(parts.motor ?? 0);
setInterval(
  () => twin.write(plant.step(STEP_S, running.checked ? Number(speed.value) : 0)),
  STEP_S * 1000,
);
