import {
  type Agent,
  type Duration,
  type Model,
  type Run,
  type Shape,
  type Vec3,
  click,
  defineAgent,
  signal,
} from "@digital-twin-rs/agent";

/** Colors of the agent's marks. */
const CAUSE = "#FF453A";
const POINTER = "#FFD60A";
/** Gap between a marked part and the box around it, in meters. */
const MARGIN = 0.15;

const LIMIT = 80;
const COOL = 70;

export interface SupervisorOptions {
  /** Key of the line to look after. */
  readonly line: string;
  /** How long a motor has to be hot. */
  readonly hold?: Duration;
  /** Without a model, the rules below do the work. */
  readonly model?: Model;
}

/** Looks after the motors of a line: finds out why one is hot, marks it and answers clicks. */
export function supervisor({ line, hold = "5s", model }: SupervisorOptions): Agent {
  const common = {
    name: `${line.replaceAll("/", "-")}-supervisor`,
    scope: line,
    mode: "guide",
    wake: [signal("line/motor/*/temp").above(LIMIT).for(hold).rearm(COOL).recovery(), click()],
  } as const;
  return model
    ? defineAgent({
        ...common,
        model,
        instructions: `Look after the motors of this line. A motor over ${LIMIT} degrees is too hot. Each motor stands on the cabinet of its machine, and an alarm of that cabinet is a likely cause.
When a motor is hot, find the cause. Draw a see-through red box around the part that causes it, with id "cause <motor key>", and an arrow from above to the motor, with id "pointer <motor key>".
When a motor has cooled down, remove its two shapes.
When someone clicks a shape, say what it marks and how the motor is doing now.`,
      })
    : defineAgent({ ...common, run: rules });
}

/** The same task as plain code. */
async function rules(run: Run): Promise<string> {
  const lines: string[] = [];
  if (run.question !== undefined) {
    const { nodes, total } = await run.twin.find({
      family: "motor",
      signal: { path: "temp", above: LIMIT },
      sort: "highest",
    });
    const hot = nodes.map((n) => `${n.key} "${n.name}" at ${n.signal?.[1].toFixed(0)} degrees`);
    lines.push(total === 0 ? "No motor is hot." : `${total} hot: ${hot.join(", ")}.`);
  }
  for (const w of run.wakes) {
    if (w.kind === "signal") {
      for (const { key } of w.nodes) {
        lines.push(w.back ? await cooled(run, key) : await explain(run, key));
      }
    }
    if (w.kind === "click") {
      const key = /part\/\d+$/.exec(w.shape)?.[0];
      if (key !== undefined) lines.push(await now(run, key));
    }
  }
  return lines.join("\n");
}

/** Marks a hot motor and the cabinet under it, and says whether the cabinet explains the heat. */
async function explain({ twin }: Run, key: string): Promise<string> {
  const [motor] = (await twin.read({ keys: [key] })).nodes;
  const below = motor?.in[0];
  if (!motor?.center || below === undefined) return `${key} is hot, but stands nowhere.`;
  const [cabinet] = (await twin.read({ keys: [below] })).nodes;
  const [x, y, z] = motor.center;
  const shapes: Shape[] = [
    {
      id: `pointer ${key}`,
      form: {
        tube: {
          points: [
            [0, 0, 2.2],
            [0, 0, 0.5],
          ],
          radius: 0.06,
          arrow: true,
        },
      },
      at: [x, y, z],
      color: POINTER,
      shade: 0.3,
    },
  ];
  const temperature = motor.signals.find((s) => s.path.endsWith("/temp"));
  const hot = `${key} "${motor.name}" is at ${temperature?.value?.toFixed(0)} degrees.`;
  if (!cabinet?.marked || !cabinet.center || !cabinet.size) {
    await twin.draw(shapes);
    return `${hot} Its cabinet ${below} has no alarm, so the twin does not show the cause.`;
  }
  const size = cabinet.size.map((s) => s + 2 * MARGIN) as unknown as Vec3;
  const box = { id: `cause ${key}`, form: { box: { size } }, at: cabinet.center };
  await twin.draw([...shapes, { ...box, color: CAUSE, opacity: 0.35, shade: 0 }]);
  return `${hot} The likely cause is the alarm of ${below} "${cabinet.name}", on which it stands. Check that cabinet.`;
}

async function cooled({ twin }: Run, key: string): Promise<string> {
  await twin.draw([], [`pointer ${key}`, `cause ${key}`]);
  return `${key} has cooled down.`;
}

async function now({ twin }: Run, key: string): Promise<string> {
  const [motor] = (await twin.read({ keys: [key], window_s: 60 })).nodes;
  const t = motor?.signals.find((s) => s.path.endsWith("/temp"));
  if (!motor || !t || t.value === null) return `${key} has no temperature.`;
  const trend = t.trend
    ? ` In the last ${t.trend.span_s.toFixed(0)} s it was between ${t.trend.min.toFixed(0)} and ${t.trend.max.toFixed(0)}.`
    : "";
  return `${key} "${motor.name}" is at ${t.value.toFixed(0)} degrees now.${trend}`;
}
