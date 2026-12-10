import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { type Page, expect, test } from "@playwright/test";

// Screenshots for visual review: shots/embed in the repo root (gitignored).
const SHOTS = resolve(import.meta.dirname, "../../../shots/embed");
// A long task over this many ms counts as a freeze.
const FREEZE_MS = 500;

interface UiNode {
  kind?: string;
  label?: string;
  value?: number;
  text?: string;
  children?: UiNode[];
}
interface UiPanel {
  key: string;
  title: string;
  body: UiNode[];
}

const PAGES = [
  { name: "vanilla", path: "/" },
  { name: "react", path: "/react.html" },
];

/** Every node of a panel body, depth first. */
function nodes(list: UiNode[]): UiNode[] {
  return list.flatMap((n) => [n, ...nodes(n.children ?? [])]);
}

async function panels(page: Page): Promise<UiPanel[]> {
  return page.evaluate(
    async () => (await document.querySelector("digital-twin")!.panels()) as UiPanel[],
  );
}

async function gauge(page: Page, panel: string, label: string): Promise<number | undefined> {
  const p = (await panels(page)).find((x) => x.key === panel);
  return p ? nodes(p.body).find((n) => n.kind === "gauge" && n.label === label)?.value : undefined;
}

async function open(page: Page, path: string): Promise<void> {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  // Record long tasks from the first script on, so start-up freezes count too.
  await page.addInitScript(() => {
    const w = window as unknown as { longTasks: number[] };
    w.longTasks = [];
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.longTasks.push(e.duration);
    }).observe({ type: "longtask", buffered: true });
  });
  await page.goto(path);
  await page.evaluate(() => document.querySelector("digital-twin")!.ready);
  expect(errors).toEqual([]);
}

for (const { name, path } of PAGES) {
  test.describe(name, () => {
    test("renders the scene and the app-fed panel", async ({ page }) => {
      await open(page, path);
      // The HUD panel shows the speed the page wrote (slider default 60).
      await expect.poll(() => gauge(page, "line", "Speed")).toBe(60);
      // The canvas is not blank: its pixels vary.
      const png = await page.locator("digital-twin").screenshot();
      expect(png.byteLength).toBeGreaterThan(50_000);
      mkdirSync(SHOTS, { recursive: true });
      await page.screenshot({ path: resolve(SHOTS, `${name}.png`) });
    });

    test("a page write changes a panel value", async ({ page }) => {
      await open(page, path);
      await page.locator("#speed").fill("95");
      await expect.poll(() => gauge(page, "line", "Speed")).toBe(95);
      await page.locator("#running").uncheck();
      await expect.poll(() => gauge(page, "line", "Speed")).toBe(0);
    });

    test("a click on a part reaches the page", async ({ page }) => {
      await open(page, path);
      const box = (await page.locator("digital-twin").boundingBox())!;
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      const entry = page.locator('#events li[data-type="dt.part.click"]').first();
      await expect(entry).toContainText('"part_id":');
      await expect(entry).not.toContainText('"part_id":null');
    });

    test("an app selection opens the part's panel and comes back as an event", async ({ page }) => {
      await open(page, path);
      const id = await page.evaluate(() =>
        document.querySelector("digital-twin")!.partId("motor", 3),
      );
      expect(id).not.toBeNull();
      await page.locator("#part").fill(String(id));
      await page.locator("#select").click();
      await expect(page.locator('#events li[data-type="dt.part.click"]').first()).toContainText(
        '"source":"app"',
      );
      await expect
        .poll(async () => (await panels(page)).find((p) => p.key === "motor-info")?.title)
        .toBe("Motor 3");
      await expect.poll(() => gauge(page, "motor-info", "Temperature")).toBeGreaterThan(20);
      await page.screenshot({ path: resolve(SHOTS, `${name}-selected.png`) });
    });

    test("a page write turns a robot through the document's motions", async ({ page }) => {
      await open(page, path);
      // Azimuth in degrees of robot 0's first link around its base's vertical axis.
      const azimuth = (yaw: number) =>
        page.evaluate(async (yaw) => {
          const twin = document.querySelector("digital-twin")!;
          const base = (await twin.partId("robotbase", 0))!;
          const link = (await twin.partId("robot", 0))!;
          await twin.focusPart(base);
          await twin.write({ "plant/robot/0/yaw": yaw });
          const [b, l] = [(await twin.partSphere(base))!, (await twin.partSphere(link))!];
          return (Math.atan2(l[1] - b[1], l[0] - b[0]) * 180) / Math.PI;
        }, yaw);
      const at0 = await azimuth(0);
      await page.screenshot({ path: resolve(SHOTS, `${name}-robot-0.png`) });
      // Smoothing takes a few frames; wait until the arm has turned 90 degrees.
      await expect
        .poll(async () => (((await azimuth(90)) - at0 + 540) % 360) - 180, { timeout: 5000 })
        .toBeCloseTo(90, 0);
      await page.screenshot({ path: resolve(SHOTS, `${name}-robot-90.png`) });
    });

    test("no freeze over 500 ms while starting and interacting", async ({ page }) => {
      await open(page, path);
      const box = (await page.locator("digital-twin").boundingBox())!;
      const cx = box.x + box.width / 2;
      const cy = box.y + box.height / 2;
      // Orbit, zoom and move the slider for a few seconds.
      await page.mouse.move(cx, cy);
      await page.mouse.down();
      for (let i = 0; i < 30; i++) await page.mouse.move(cx + i * 8, cy + i * 2);
      await page.mouse.up();
      for (let i = 0; i < 10; i++) await page.mouse.wheel(0, -120);
      for (const v of ["10", "40", "80", "120"]) await page.locator("#speed").fill(v);
      await page.waitForTimeout(1000);
      const tasks = await page.evaluate(
        () => (window as unknown as { longTasks: number[] }).longTasks,
      );
      console.log(
        `${name}: long tasks (ms): ${tasks.map((t) => Math.round(t)).join(", ") || "none"}`,
      );
      expect(Math.max(0, ...tasks)).toBeLessThan(FREEZE_MS);
    });
  });
}
