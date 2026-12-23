// Two scenes: the hall, and line 2 of it. The hall's panel opens the line through the document's
// `scene` action; the buttons beside the twin do the same through the element.
import { type Transition, type TransitionStyle, type TwinDocument } from "@digital-twin-rs/web";
import hall from "./hall.json";
import line from "./line.json";
import { Plant, STEP_S } from "./plant";

const SPEED = 60;
const SLOW_MS = 3000;
/** Default seconds of each style, as in the viewer. */
const SECONDS: Record<TransitionStyle, number> = {
  fly: 1.2,
  fade: 0.5,
  dip: 0.8,
  dither: 0.7,
  wipe: 0.7,
  cut: 0,
};

const twin = document.querySelector("digital-twin")!;
const style = document.querySelector<HTMLSelectElement>("#style")!;
const seconds = document.querySelector<HTMLInputElement>("#seconds")!;
const loader = document.querySelector<HTMLSelectElement>("#loader")!;
const slow = document.querySelector<HTMLInputElement>("#slow")!;
const other = document.querySelector<HTMLButtonElement>("#other")!;
const motor = document.querySelector<HTMLButtonElement>("#motor")!;
const back = document.querySelector<HTMLButtonElement>("#back")!;

// ?backend=webgl (or webgpu) forces one graphics API.
const backend = new URLSearchParams(location.search).get("backend");
if (backend) twin.setAttribute("backend", backend);

const transition = (): Transition => ({
  style: style.value as TransitionStyle,
  seconds: Number(seconds.value),
});
// The panel's button takes the transition of its document.
const describeScenes = () => {
  const as = (doc: TwinDocument) => ({ ...doc, transition: transition() });
  // The dev server holds a file back for `delay` ms.
  const url = (name: string) => `/scenes/${name}.bin${slow.checked ? `?delay=${SLOW_MS}` : ""}`;
  twin.scenes = {
    hall: { scene: url("factory"), document: as(hall) },
    line: { scene: url("line"), document: as(line) },
  };
};
const useTransition = () => {
  describeScenes();
  const doc = twin.scenes[twin.currentScene]?.document;
  if (doc) twin.load(doc);
};
describeScenes();
twin.addEventListener("twin-error", (e) => console.error(e.detail));

style.addEventListener("change", () => {
  seconds.value = String(SECONDS[style.value as TransitionStyle]);
  useTransition();
});
seconds.addEventListener("change", useTransition);
loader.addEventListener("change", () => twin.setAttribute("loader", loader.value));
slow.addEventListener("change", describeScenes);

const target = () => (twin.currentScene === "hall" ? "line" : "hall");
/** The motor of the hall nearest to line 2: `fly` goes towards it. */
let entrance: number | undefined;
other.addEventListener("click", () => {
  // A failure is reported as twin-error.
  const to = target();
  const part = to === "line" ? entrance : undefined;
  twin.openScene(to, { transition: transition(), part }).catch(() => undefined);
});
back.addEventListener("click", () => void twin.back());
twin.on("dt.scene.open", () => {
  other.textContent = twin.currentScene === "hall" ? "Open line 2" : "Open the hall";
});
twin.on("dt.stop.change", async () => {
  back.disabled = (await twin.stops()).length === 0;
});

const { motor: motors = 0 } = await twin.parts();
const ids = await Promise.all(Array.from({ length: motors }, (_, n) => twin.partId("motor", n)));
const [lineX, lineY] = line.camera.target as [number, number, number];
const spheres = await Promise.all(ids.map((id) => (id === null ? null : twin.partSphere(id))));
const far = spheres.map((s) => (s ? Math.hypot(s.center[0] - lineX, s.center[1] - lineY) : 1e9));
entrance = ids[far.indexOf(Math.min(...far))] ?? undefined;
motor.addEventListener("click", async () => {
  const { motor: here = 0 } = await twin.parts();
  const id = await twin.partId("motor", Math.floor(Math.random() * here));
  if (id === null) return;
  await twin.focusPart(id);
  await twin.select(id);
});

// Part ids are the same in both scenes, and so are the signals named after them.
const plant = new Plant(motors);
setInterval(() => {
  const { "plant/line/count": count = 0, ...rest } = plant.step(STEP_S, SPEED);
  const temps = ids.map((id, n) => [`plant/part/${id}/temp`, rest[`plant/motor/${n}/temp`] ?? 0]);
  twin.write({
    "plant/line/speed": SPEED,
    "plant/line/count": count,
    ...Object.fromEntries(temps),
  });
}, STEP_S * 1000);
