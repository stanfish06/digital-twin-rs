// Joint angles for the generated factory's robots, from their nodes in the part model
// (`/v1/model/nodes?root=line/<l>/robot/<r>&fields=rest`). The document adds a joint's signal
// `robot/<n>/j<k>` in degrees to its rest angle: j0 turns the base, j1 to j5 bend the links.

/** Column `c` of a 3x4 row-major transform. */
export const col = (r: number[], c: number) => [r[c], r[4 + c], r[8 + c]];
export const dot = (a: number[], b: number[]) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
export const cross = (a: number[], b: number[]) => [
  a[1] * b[2] - a[2] * b[1],
  a[2] * b[0] - a[0] * b[2],
  a[0] * b[1] - a[1] * b[0],
];
const deg = (r: number) => (r * 180) / Math.PI;

/** Lengths of the five links and of the gripper plates on the last one, m. */
export const LINKS = [0.8, 0.9, 0.7, 0.3, 0.15];
export const GRIPPER = 0.12;

// deno-lint-ignore no-explicit-any
type Node = any;

export type Arm = { n: number; base: Node; links: Node[]; shoulder: number[] };

export function findArm(nodes: Node[]): Arm {
  const base = nodes.find((x) => x.family === "robotbase");
  const links: Node[] = [];
  let at = base.key;
  for (;;) {
    const next = nodes.find((x) => x.family === "robot" && x.mount === at);
    if (!next) break;
    links.push(next);
    at = next.key;
  }
  if (links.length !== LINKS.length) throw new Error(`robot has ${links.length} links`);
  return { n: base.n, base, links, shoulder: col(links[0].rest, 3) };
}

/** Joint angles that point the arm along the horizontal `dir` with its links at `tilts` degrees
 * from vertical. Every link turns about the same y axis, so a link's tilt sums the bends above. */
export function armJoints(arm: Arm, dir: number[], tilts: number[]): number[] {
  const c = cross(col(arm.links[0].rest, 1), [0, 0, 1]);
  const len = Math.hypot(...c);
  const d = c.map((v) => v / len);
  const j = [deg(Math.atan2(cross(d, dir)[2], dot(d, dir)))];
  let above = 0;
  arm.links.forEach((l, k) => {
    const z = col(l.rest, 2);
    const turn = tilts[k] - deg(Math.atan2(dot(z, d), z[2]));
    j.push(turn - above);
    above = turn;
  });
  return j;
}

/** Tilts that hold the gripper level with its tip `r` m from the robot's axis at world height `z`:
 * links 2 and 3 in line, the elbow up. */
export function reachTilts(arm: Arm, r: number, z: number): number[] {
  const [a, b] = [LINKS[0], LINKS[1] + LINKS[2]];
  const out = r - (LINKS[3] + LINKS[4] + GRIPPER);
  const up = z - arm.shoulder[2];
  const d = Math.hypot(out, up);
  if (d >= a + b || d <= b - a) throw new Error(`the gripper does not reach ${r} m out at ${z} m`);
  const first = Math.atan2(out, up) - Math.acos((a * a + d * d - b * b) / (2 * a * d));
  const second = Math.atan2(out - a * Math.sin(first), up - a * Math.cos(first));
  return [deg(first), deg(second), deg(second), 90, 90];
}
