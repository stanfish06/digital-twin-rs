// Checks the UI trees and scene summaries dt-viewer --shots --pick writes: the clicked part's
// panel opened with a value in the given field, and it moved with the camera between
// <view>-picked and <view>-moved; optionally that a view drew enough scene overlays and that a
// world panel anchored to signals (an AGV label) was placed.
//
//   deno run --allow-read scripts/check-panels.ts DIR [--view closeup] [--panel motor-info]
//     [--field Temperature] [--marks-view aisle] [--marks 0] [--follow aisle:agv-0]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["view", "panel", "field", "marks-view", "follow"],
  default: { view: "closeup", panel: "motor-info", field: "Temperature", "marks-view": "", marks: 0, follow: "" },
});
const dir = String(args._[0] ?? "");
type UiNode = { kind: string; label?: string; value?: unknown; children?: UiNode[] };
type Panel = { key: string; rect: number[] | null; title: string; body: UiNode[] };
const readJson = <T>(file: string): T => JSON.parse(Deno.readTextFileSync(`${dir}/${file}`));
const fail = (msg: string): never => {
  console.error(`check-panels: ${msg}`);
  Deno.exit(1);
};

/** Every node of a tree, depth first. */
function* nodes(list: UiNode[]): Generator<UiNode> {
  for (const n of list) {
    yield n;
    yield* nodes(n.children ?? []);
  }
}
/** A node's value as text: fixed text, or a number with its unit. */
const shown = (v: unknown): string | null => {
  if (typeof v === "string") return v === "\u2013" ? null : v;
  if (v && typeof v === "object" && "value" in v) {
    const n = (v as { value: number | null }).value;
    return n === null ? null : String(n);
  }
  return typeof v === "number" ? String(v) : null;
};

const picked = readJson<Panel[]>(`${args.view}-picked-ui.json`);
const moved = readJson<Panel[]>(`${args.view}-moved-ui.json`);
const panel = picked.find((p) => p.key === args.panel) ?? fail(`no panel ${args.panel} after the click`);
const field = [...nodes(panel.body)].find((n) => n.label === args.field && n.value !== undefined) ??
  fail(`panel ${args.panel} has no field ${args.field}`);
const value = shown(field.value) ?? fail(`field ${args.field} has no value`);
const after = moved.find((p) => p.key === args.panel) ?? fail(`panel ${args.panel} gone after the camera moved`);
if (JSON.stringify(after.rect) === JSON.stringify(panel.rect)) fail("panel did not move with the camera");
console.log(`${panel.title}: ${args.field} = ${value}; rect ${JSON.stringify(panel.rect)} -> ${JSON.stringify(after.rect)}`);
console.log(`panels: ${picked.map((p) => p.key).join(", ")}`);

const want = Number(args.marks);
if (want > 0) {
  const view = args["marks-view"] || args.view;
  const marks = readJson<{ points: number }[]>(`${view}-scene.json`);
  if (marks.length < want) fail(`${view}: ${marks.length} scene overlays, expected at least ${want}`);
  console.log(`${view}: ${marks.length} scene overlays, ${marks.reduce((s, m) => s + m.points, 0)} points`);
}
if (args.follow) {
  const [view, key] = String(args.follow).split(":");
  const p = readJson<Panel[]>(`${view}-ui.json`).find((p) => p.key === key) ?? fail(`${view}: no panel ${key}`);
  if (!p.rect) fail(`${view}: panel ${key} not placed`);
  console.log(`${view}: ${p.title} at ${JSON.stringify(p.rect)}`);
}
