import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { type Page, expect, test } from "@playwright/test";

// The 3D site map in a panel (record D46), with real pointer input. `make web-embed` writes the map file.
const SHOTS = resolve(import.meta.dirname, "../../../shots/embed");
const FREEZE_MS = 500;

interface MapLabel {
  id: number;
  text: string;
  at: [number, number];
  hot: boolean;
}
interface UiPanel {
  key: string;
  body: { children: { kind: string; labels: MapLabel[]; camera?: { at: [number, number] } }[] }[];
  map_rects: { rect: number[]; labels: { id: number; rect: number[] }[] }[];
}

const eye = (page: Page) =>
  page.evaluate(async () => (await document.querySelector("digital-twin")!.camera()).eye);

async function map(page: Page) {
  const all = (await page.evaluate(() =>
    document.querySelector("digital-twin")!.panels(),
  )) as UiPanel[];
  const panel = all.find((p) => p.key === "site");
  const face = panel?.body[0]?.children[0];
  // The tree is in canvas pixels, the mouse in page pixels.
  const scale = await page.evaluate(() => {
    const canvas = document.querySelector("digital-twin")!.canvas;
    return canvas.clientWidth / canvas.width;
  });
  const onPage = (r: number[]) => r.map((v) => v * scale) as [number, number, number, number];
  const on = panel?.map_rects[0];
  return {
    labels: face?.labels ?? [],
    camera: face?.camera,
    rect: on && onPage(on.rect),
    tags: new Map(on?.labels.map((l) => [l.id, onPage(l.rect)])),
    all,
  };
}

/** The middle of the tag with `text`, on the page (the canvas starts at its top left). */
async function tag(page: Page, text: string): Promise<[number, number]> {
  const m = await map(page);
  const id = m.labels.find((l) => l.text === text)?.id;
  const [x0, y0, x1, y1] = m.tags.get(id!)!;
  return [(x0 + x1) / 2, (y0 + y1) / 2];
}

async function open(page: Page): Promise<string[]> {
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
  await page.goto("/site.html");
  await page.evaluate(() => document.querySelector("digital-twin")!.ready);
  await expect.poll(async () => (await map(page)).labels.length).toBe(8);
  await expect.poll(async () => (await map(page)).tags.size).toBeGreaterThan(3);
  return errors;
}

test("a click on a name flies the main camera there and runs the place's actions", async ({
  page,
}) => {
  const errors = await open(page);
  mkdirSync(SHOTS, { recursive: true });
  const before = { eye: await eye(page), marker: (await map(page)).camera!.at };
  const [x, y] = await tag(page, "Line 4");
  await page.mouse.move(x, y);
  await expect.poll(async () => (await map(page)).labels.find((l) => l.hot)?.text).toBe("Line 4");
  await page.screenshot({ path: resolve(SHOTS, "site.png") });
  await page.mouse.click(x, y);
  const event = page.locator('#events li[data-type="dt.map.click"]').first();
  await expect(event).toContainText('"place":"Line 4"');
  await expect
    .poll(() => page.evaluate(() => document.querySelector("digital-twin")!.moving()))
    .toBe(false);
  const after = await eye(page);
  expect(Math.hypot(...after.map((v, i) => v - before.eye[i]!))).toBeGreaterThan(20);
  const now = await map(page);
  expect(now.camera?.at).not.toEqual(before.marker);
  expect(now.all.map((p) => p.key)).toContain("line");
  await page.screenshot({ path: resolve(SHOTS, "site-flown.png") });
  expect(errors).toEqual([]);
});

test("dragging and the wheel move the map and not the scene", async ({ page }) => {
  await open(page);
  const start = await eye(page);
  const places = async () => (await map(page)).labels.map((l) => l.at);
  const first = await places();
  const [x0, y0, x1, y1] = (await map(page)).rect!;
  const [x, y] = [(x0 + x1) / 2, (y0 + y1) / 2];
  await page.mouse.move(x, y);
  await page.mouse.down();
  // Out of the map: the drag still belongs to it.
  for (let i = 1; i <= 20; i++) await page.mouse.move(x - i * 20, y + i * 2);
  await page.mouse.up();
  const turned = await places();
  expect(turned).not.toEqual(first);
  await page.mouse.move(x, y);
  for (let i = 0; i < 6; i++) await page.mouse.wheel(0, -120);
  await expect.poll(places).not.toEqual(turned);
  expect(await eye(page)).toEqual(start);
  await page.screenshot({ path: resolve(SHOTS, "site-turned.png") });
  // Beside the map the same drag turns the scene.
  await page.mouse.move(200, 500);
  await page.mouse.down();
  await page.mouse.move(260, 520, { steps: 5 });
  await page.mouse.up();
  expect(await eye(page)).not.toEqual(start);
});

test("no freeze over 500 ms while the map loads and turns", async ({ page }) => {
  await open(page);
  const [x, y] = await tag(page, "Line 4");
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 0; i < 40; i++) await page.mouse.move(x + i * 4, y);
  await page.mouse.up();
  await page.waitForTimeout(500);
  const tasks = await page.evaluate(() => (window as unknown as { longTasks: number[] }).longTasks);
  console.log(`site: long tasks (ms): ${tasks.map((t) => Math.round(t)).join(", ") || "none"}`);
  expect(Math.max(0, ...tasks)).toBeLessThan(FREEZE_MS);
});
