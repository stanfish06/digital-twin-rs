import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { type Page, type Route, expect, test } from "@playwright/test";
import { INSECURE_HOST, PORT } from "../vite.config";

// Transitions between two scenes and the way back (record D55), on the page scenes.html.
const SHOTS = resolve(import.meta.dirname, "../../../shots/embed");
const FREEZE_MS = 500;
const STYLES = ["fly", "fade", "dip", "dither", "wipe", "cut"] as const;

interface UiPanel {
  key: string;
  button_rects: { rect: [number, number, number, number] }[];
}

/** What has to be the same after the way back. */
const place = (page: Page) =>
  page.evaluate(async () => {
    const twin = document.querySelector("digital-twin")!;
    const panels = (await twin.panels()) as UiPanel[];
    return {
      scene: twin.currentScene,
      camera: await twin.camera(),
      panels: panels.map((p) => p.key).sort(),
      stops: (await twin.stops()).length,
    };
  });

const settled = (page: Page) =>
  expect
    .poll(() => page.evaluate(() => document.querySelector("digital-twin")!.moving()))
    .toBe(false);

async function open(page: Page, path = "/scenes.html"): Promise<string[]> {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  await page.addInitScript(() => {
    const w = window as unknown as { longTasks: number[] };
    w.longTasks = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.longTasks.push(e.duration);
    }).observe({ type: "longtask", buffered: true });
  });
  await page.goto(path);
  await page.evaluate(() => document.querySelector("digital-twin")!.ready);
  await settled(page);
  mkdirSync(SHOTS, { recursive: true });
  return errors;
}

/** Turns the camera by hand, so the place to return to is no named view. */
async function drag(page: Page): Promise<void> {
  await page.mouse.move(300, 600);
  await page.mouse.down();
  await page.mouse.move(380, 560, { steps: 6 });
  await page.mouse.up();
}

/** Clicks the `n`th button of a panel. */
async function press(page: Page, key: string, n: number): Promise<void> {
  const rect = () =>
    page.evaluate(
      async ([k, i]) => {
        const twin = document.querySelector("digital-twin")!;
        const panels = (await twin.panels()) as UiPanel[];
        const scale = twin.canvas.clientWidth / twin.canvas.width;
        const r = panels.find((p) => p.key === k)?.button_rects[i as number]?.rect;
        // Near the lower edge: a sign in the scene is tilted, and its button lies a little lower.
        return r && [((r[0] + r[2]) / 2) * scale, (r[3] - 4) * scale];
      },
      [key, n] as const,
    );
  await expect.poll(rect).toBeDefined();
  const [x, y] = (await rect())!;
  await page.mouse.click(x!, y!);
}

async function near(page: Page, want: Awaited<ReturnType<typeof place>>): Promise<void> {
  const now = await place(page);
  expect({ ...now, camera: null }).toEqual({ ...want, camera: null });
  for (const key of ["eye", "target"] as const) {
    now.camera[key].forEach((v, i) => expect(v).toBeCloseTo(want.camera[key][i]!, 2));
  }
}

for (const style of STYLES) {
  test(`${style}: into the line and back to the same camera, selection and panels`, async ({
    page,
  }) => {
    const errors = await open(page);
    await page.locator("#style").selectOption(style);
    await page.locator("#seconds").fill("2");
    await page.locator("#motor").click();
    await settled(page);
    await drag(page);
    const before = await place(page);
    expect(before.panels).toContain("motor-info");

    await page.locator("#other").click();
    await expect.poll(async () => (await place(page)).scene).toBe("line");
    await page.waitForTimeout(700);
    await page.screenshot({ path: resolve(SHOTS, `scenes-${style}.png`) });
    await settled(page);
    await page.screenshot({ path: resolve(SHOTS, "scenes-line.png") });
    const there = await place(page);
    expect(there.stops).toBe(before.stops + 1);
    expect(there.panels).toEqual(["line"]);
    await drag(page);

    await page.locator("#back").click();
    await expect.poll(async () => (await place(page)).scene).toBe("hall");
    await settled(page);
    await near(page, before);
    expect(errors).toEqual([]);
  });
}

test("the document sets the first camera, and its actions open the line and go back", async ({
  page,
}) => {
  const errors = await open(page);
  const start = await place(page);
  await page.screenshot({ path: resolve(SHOTS, "scenes-hall.png") });
  const views = await page.evaluate(() => document.querySelector("digital-twin")!.views());
  expect(views.slice(0, 2)).toEqual(["hall", "line 2"]);
  // The hall's sign, by mouse; the camera flies towards it.
  await press(page, "line-2", 0);
  await expect.poll(async () => (await place(page)).scene).toBe("line");
  await settled(page);
  await press(page, "line", 1);
  await expect.poll(async () => (await place(page)).stops).toBe(2);
  await settled(page);
  // Back to the hall skips the stop in the line.
  await press(page, "line", 2);
  await expect.poll(async () => (await place(page)).scene).toBe("hall");
  await settled(page);
  await near(page, start);
  await page.evaluate(() => document.querySelector("digital-twin")!.goTo("line 2"));
  await settled(page);
  expect((await place(page)).stops).toBe(1);
  await page.locator("#back").click();
  await settled(page);
  await near(page, start);
  expect(errors).toEqual([]);
});

test("a scene that does not load leaves the old one in place", async ({ page }) => {
  await open(page);
  const before = await place(page);
  await page.route("**/line.bin", (r) => r.fulfill({ status: 404 }));
  await page.locator("#other").click();
  await expect
    .poll(() => page.evaluate(() => document.querySelector("digital-twin")!.moving()))
    .toBe(false);
  await near(page, before);
});

test("only the last call opens a scene, and the way back ends a call", async ({ page }) => {
  await open(page);
  // Holds each request for the line until the test answers it.
  const held: Route[] = [];
  await page.route("**/line.bin", (r) => void held.push(r));
  const call = (n: number) =>
    page.evaluate((i) => {
      const w = window as unknown as { calls: string[] };
      w.calls ??= [];
      w.calls[i] = "open";
      document
        .querySelector("digital-twin")!
        .openScene("line")
        .then(
          () => (w.calls[i] = "came"),
          (e: Error) => (w.calls[i] = e.message),
        );
    }, n);
  const calls = () => page.evaluate(() => (window as unknown as { calls: string[] }).calls);
  await call(0);
  await expect.poll(() => held.length).toBe(1);
  await call(1);
  await expect.poll(() => held.length).toBe(2);
  // The old file fails while the new one is on its way.
  await held[0]!.fulfill({ status: 404 });
  await page.waitForTimeout(300);
  expect(await calls()).toEqual(["another scene was opened", "open"]);
  await held[1]!.continue();
  await expect.poll(calls).toEqual(["another scene was opened", "came"]);
  await settled(page);
  expect((await place(page)).scene).toBe("line");

  await page.evaluate(() => document.querySelector("digital-twin")!.back());
  await expect.poll(async () => (await place(page)).scene).toBe("hall");
  await settled(page);
  await call(2);
  await expect.poll(() => held.length).toBe(3);
  await page.evaluate(() => document.querySelector("digital-twin")!.back());
  await expect.poll(async () => (await calls())[2]).toBe("the way to the scene was cancelled");
  await held[2]!.continue();
  await settled(page);
  expect((await place(page)).scene).toBe("hall");
});

test("an element made by script starts with its scene's document and a view of it", async ({
  page,
}) => {
  await open(page);
  const got = await page.evaluate(async () => {
    const old = document.querySelector("digital-twin")!;
    const twin = document.createElement("digital-twin");
    twin.scenes = old.scenes;
    twin.setAttribute("scene", "hall");
    twin.setAttribute("view", "line 2");
    old.replaceWith(twin);
    await twin.ready;
    // The view is found with the first frame.
    await new Promise((r) => setTimeout(r, 500));
    const panels = (await twin.panels()) as UiPanel[];
    return { target: (await twin.camera()).target, panels: panels.map((p) => p.key) };
  });
  [38.9, 24.5, 2].forEach((v, i) => expect(got.target[i]).toBeCloseTo(v, 2));
  expect(got.panels).toContain("line-2");
});

test("no picture between the scenes is blank, and none freezes the page", async ({ page }) => {
  await open(page);
  await page.locator("#seconds").fill("1.5");
  await page.locator("#other").click();
  for (let i = 0; i < 12; i++) {
    const png = await page.locator("digital-twin").screenshot();
    expect(png.byteLength).toBeGreaterThan(50_000);
  }
  await settled(page);
  const tasks = await page.evaluate(() => (window as unknown as { longTasks: number[] }).longTasks);
  console.log(`scenes: long tasks (ms): ${tasks.map((t) => Math.round(t)).join(", ") || "none"}`);
  expect(Math.max(0, ...tasks)).toBeLessThan(FREEZE_MS);
});

test("WebGL2 has the transitions too", async ({ page }) => {
  const errors = await open(page, `http://${INSECURE_HOST}:${PORT}/scenes.html`);
  await page.locator("#style").selectOption("dither");
  await page.locator("#seconds").fill("2");
  const before = await place(page);
  await page.locator("#other").click();
  await expect.poll(async () => (await place(page)).scene).toBe("line");
  await page.waitForTimeout(700);
  await page.screenshot({ path: resolve(SHOTS, "scenes-webgl.png") });
  await settled(page);
  await page.locator("#back").click();
  await expect.poll(async () => (await place(page)).scene).toBe("hall");
  await settled(page);
  await near(page, before);
  expect(errors).toEqual([]);
});

const LOADERS = ["squircle", "ring", "dots", "bars", "grid", "fold", "line", "sheen"] as const;

const loaderShown = (page: Page) =>
  page.evaluate(() => {
    const root = document.querySelector("digital-twin")!.shadowRoot!;
    return Number(getComputedStyle(root.querySelector(".loader")!).opacity) > 0.9;
  });

test("a loading animation shows until the first picture, and over the old scene", async ({
  page,
}) => {
  mkdirSync(SHOTS, { recursive: true });
  // The first scene comes late.
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route("**/factory.bin", async (r) => {
    await held;
    await r.continue();
  });
  await page.goto("/scenes.html");
  await expect.poll(() => loaderShown(page)).toBe(true);
  for (const style of LOADERS) {
    await page.locator("#loader").selectOption(style);
    await page.waitForTimeout(450);
    const first = await page.locator("digital-twin").screenshot();
    await page.screenshot({ path: resolve(SHOTS, `loader-${style}.png`) });
    await page.waitForTimeout(150);
    // It moves.
    expect((await page.locator("digital-twin").screenshot()).equals(first), style).toBe(false);
  }
  release();
  await page.evaluate(() => document.querySelector("digital-twin")!.ready);
  await expect.poll(() => loaderShown(page)).toBe(false);

  await page.locator("#loader").selectOption("squircle");
  await page.locator("#slow").check();
  await page.locator("#other").click();
  await expect.poll(() => loaderShown(page)).toBe(true);
  await page.screenshot({ path: resolve(SHOTS, "loader-over.png") });
  await expect.poll(async () => (await place(page)).scene).toBe("line");
  await expect.poll(() => loaderShown(page)).toBe(false);
});
