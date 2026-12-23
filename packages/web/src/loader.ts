/**
 * The loading animation over the canvas. The styles are ported from open source loaders (see
 * THIRD_PARTY.md); an app can put its own in the element's `loading` slot.
 */

const parts = (n: number, tag = "i") => `<${tag}></${tag}>`.repeat(n);
const svg = (body: string, box = 24) => `<svg viewBox="0 0 ${box} ${box}">${body}</svg>`;
const SQUIRCLE = "M2.5,25C2.5,9 9,2.5 25,2.5S47.5,9 47.5,25S41,47.5 25,47.5S2.5,41 2.5,25";

const MARKUP = {
  squircle: svg(
    `<path class="track" pathLength="100" d="${SQUIRCLE}"/><path class="car" pathLength="100" d="${SQUIRCLE}"/>`,
    50,
  ),
  ring: svg('<g><circle cx="12" cy="12" r="9.5"/></g>'),
  dots: parts(3),
  bars: parts(5),
  grid: parts(9),
  fold: parts(4),
  line: parts(1),
  sheen: parts(1),
  none: "",
} as const;

export type LoaderStyle = keyof typeof MARKUP;
export const LOADER_STYLES = Object.keys(MARKUP) as LoaderStyle[];
const DEFAULT: LoaderStyle = "squircle";

/** Loads shorter than this show nothing, in ms. */
const DELAY_MS = 180;

const nth = (n: number, seconds: (i: number) => number) =>
  Array.from(
    { length: n },
    (_, i) => `i:nth-child(${i + 1}){animation-delay:${seconds(i).toFixed(2)}s}`,
  );
const delays = (style: LoaderStyle, n: number, seconds: (i: number) => number) =>
  nth(n, seconds)
    .map((rule) => `.${style} ${rule}`)
    .join("");

export const LOADER_CSS = `
.loader{position:absolute;inset:0;display:grid;place-items:center;pointer-events:none;
  visibility:hidden;opacity:0;transition:opacity .25s,visibility 0s .25s;
  --size:var(--twin-loader-size,44px);color:var(--twin-loader-color,currentColor)}
.loader.on{visibility:visible;opacity:1;transition:opacity .25s ${DELAY_MS}ms,visibility 0s ${DELAY_MS}ms}
.loader.over{color:var(--twin-loader-color,#fff);filter:drop-shadow(0 0 3px #000a)}
.loader:not(.on) *{animation-play-state:paused}
.shape{width:var(--size);height:var(--size)}
.shape i{display:block;background:currentColor}
.shape svg{display:block;width:100%;height:100%;fill:none;stroke:currentColor;stroke-linecap:round}

.squircle path{stroke-width:5}
.squircle .track{opacity:.18}
.squircle .car{stroke-dasharray:22 78;animation:travel 1.1s linear infinite}
@keyframes travel{to{stroke-dashoffset:-100}}

.ring circle{stroke-width:3;animation:resize 1.5s ease-in-out infinite}
.ring g{transform-origin:center;animation:turn 2s linear infinite}
@keyframes turn{to{transform:rotate(360deg)}}
@keyframes resize{0%{stroke-dasharray:0 150;stroke-dashoffset:0}
  47.5%{stroke-dasharray:42 150;stroke-dashoffset:-16}
  95%,100%{stroke-dasharray:42 150;stroke-dashoffset:-59}}

.dots{display:flex;align-items:center;justify-content:space-between}
.dots i{width:27%;height:27%;border-radius:50%;animation:swell .75s linear infinite}
.dots i:nth-child(2){animation-delay:-.375s}
@keyframes swell{0%,100%{transform:scale(.5)}50%{transform:scale(1)}}

.bars{display:flex;align-items:center;justify-content:space-between}
.bars i{width:12%;height:92%;animation:stretch .9s infinite}
${delays("bars", 5, (i) => -0.5 - 0.2 * (2 - Math.abs(i - 2)))}
@keyframes stretch{
  0%,66.66%{animation-timing-function:cubic-bezier(.14,.73,.34,1);transform:scaleY(.55)}
  33.33%{animation-timing-function:cubic-bezier(.65,.26,.82,.45);transform:scaleY(1)}
  100%{transform:scaleY(.55)}}

.grid{display:grid;grid-template-columns:repeat(3,1fr)}
.grid i{animation:shrink 1.3s ease-in-out infinite}
${delays("grid", 9, (i) => 0.1 * ((i % 3) + 2 - Math.floor(i / 3)))}
@keyframes shrink{0%,70%,100%{transform:scale(1)}35%{transform:scale(0)}}

.fold{display:grid;grid-template-columns:1fr 1fr;transform:rotate(45deg)}
.fold i{position:relative;background:none;transform:scale(1.1) rotate(var(--turn,0deg))}
.fold i::before{content:"";position:absolute;inset:0;background:currentColor;
  transform-origin:100% 100%;animation:fold 2.4s linear infinite both;animation-delay:var(--wait,0s)}
.fold i:nth-child(2){--turn:90deg;--wait:.3s}
.fold i:nth-child(4){--turn:180deg;--wait:.6s}
.fold i:nth-child(3){--turn:270deg;--wait:.9s}
@keyframes fold{0%,10%{transform:perspective(140px) rotateX(-180deg);opacity:0}
  25%,75%{transform:perspective(140px) rotateX(0);opacity:1}
  90%,100%{transform:perspective(140px) rotateY(180deg);opacity:0}}

.line{position:relative;overflow:hidden;width:calc(var(--size)*2.6);height:4px;border-radius:2px}
.line::before{content:"";position:absolute;inset:0;background:currentColor;opacity:.18}
.line i{height:100%;border-radius:2px;animation:wobble 1.75s ease-in-out infinite}
@keyframes wobble{0%,100%{transform:translateX(-95%)}50%{transform:translateX(95%)}}

.sheen{position:absolute;inset:0;width:auto;height:auto;overflow:hidden}
.sheen i{height:100%;background:linear-gradient(90deg,transparent,currentColor,transparent);
  opacity:.14;transform:translateX(-100%);animation:sweep 1.5s ease-in-out infinite}
@keyframes sweep{to{transform:translateX(100%)}}

@media (prefers-reduced-motion:reduce){
  .shape *,.shape *::before{animation:none!important}
  .shape i{transform:none}
  .sheen i{background:currentColor}
  .shape{animation:breathe 2.4s ease-in-out infinite}
  @keyframes breathe{50%{opacity:.4}}
}`;

export class Loader {
  readonly root = document.createElement("div");
  #shape = document.createElement("div");

  constructor() {
    this.root.className = "loader";
    this.root.setAttribute("part", "loader");
    this.root.setAttribute("role", "status");
    const slot = document.createElement("slot");
    slot.name = "loading";
    slot.append(this.#shape);
    this.root.append(slot);
    this.style = null;
  }

  /** Draws the style with this name; an unknown one draws the default. */
  set style(name: string | null) {
    const style = LOADER_STYLES.find((s) => s === name) ?? DEFAULT;
    this.#shape.className = `shape ${style}`;
    this.#shape.innerHTML = MARKUP[style];
  }

  /** `over`: a scene is on screen behind it. */
  show(on: boolean, over: boolean): void {
    if (this.root.classList.contains("on") === on) return;
    // While it fades out it keeps the color it had.
    if (on) this.root.classList.toggle("over", over);
    this.root.classList.toggle("on", on);
    if (on) this.root.setAttribute("aria-label", "Loading");
    else this.root.removeAttribute("aria-label");
  }
}
