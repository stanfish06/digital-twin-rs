// Checks the UI trees dt-viewer --shots --pick writes: the clicked part's panel opened with a
// value in the given row, and it moved with the camera between <view>-picked and <view>-moved.
//
//   deno run --allow-read scripts/check-panels.ts DIR [--view closeup] [--panel motor-info]
//     [--row Temperature]

import { parseArgs } from "jsr:@std/cli@1/parse-args";

const args = parseArgs(Deno.args, {
  string: ["view", "panel", "row"],
  default: { view: "closeup", panel: "motor-info", row: "Temperature" },
});
const dir = String(args._[0] ?? "");
type Panel = { key: string; rect: number[] | null; content: { title: string; rows: { label: string; value: string }[] } };
const read = (name: string): Panel[] => JSON.parse(Deno.readTextFileSync(`${dir}/${args.view}-${name}-ui.json`));
const fail = (msg: string): never => {
  console.error(`check-panels: ${msg}`);
  Deno.exit(1);
};

const picked = read("picked");
const moved = read("moved");
const panel = picked.find((p) => p.key === args.panel) ?? fail(`no panel ${args.panel} after the click`);
const row = panel.content.rows.find((r) => r.label === args.row) ?? fail(`panel ${args.panel} has no row ${args.row}`);
if (row.value === "" || row.value === "\u2013") fail(`row ${args.row} has no value`);
const after = moved.find((p) => p.key === args.panel) ?? fail(`panel ${args.panel} gone after the camera moved`);
if (JSON.stringify(after.rect) === JSON.stringify(panel.rect)) fail("panel did not move with the camera");
console.log(`${panel.content.title}: ${args.row} = ${row.value}; rect ${JSON.stringify(panel.rect)} -> ${JSON.stringify(after.rect)}`);
console.log(`panels: ${picked.map((p) => p.key).join(", ")}`);
