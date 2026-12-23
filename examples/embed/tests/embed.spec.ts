import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { type Page, expect, test } from "@playwright/test";
import { INSECURE_HOST, PORT } from "../vite.config";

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

// The last page has no `navigator.gpu`, so the twin falls back to WebGL2, which draws no panels.
const PAGES = [
  { name: "vanilla", path: "/", backend: "webgpu" },
  { name: "react", path: "/react.html", backend: "webgpu" },
  { name: "webgl", path: `http://${INSECURE_HOST}:${PORT}/`, backend: "webgl" },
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

const backendOf = (page: Page) =>
  page.evaluate(() => document.querySelector("digital-twin")!.activeBackend());

for (const { name, path, backend } of PAGES) {
  const panelsDrawn = backend === "webgpu";
  test.describe(name, () => {
    test("renders the scene and the app-fed panel", async ({ page }) => {
      await open(page, path);
      expect(await backendOf(page)).toBe(backend);
      // The HUD panel shows the speed the page wrote (slider default 60).
      if (panelsDrawn) await expect.poll(() => gauge(page, "line", "Speed")).toBe(60);
      // The canvas is not blank: its pixels vary.
      const png = await page.locator("digital-twin").screenshot();
      expect(png.byteLength).toBeGreaterThan(50_000);
      mkdirSync(SHOTS, { recursive: true });
      await page.screenshot({ path: resolve(SHOTS, `${name}.png`) });
    });

    test("a page write changes a panel value", async ({ page }) => {
      test.skip(!panelsDrawn, "WebGL2 draws no panels");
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
      if (panelsDrawn) {
        await expect
          .poll(async () => (await panels(page)).find((p) => p.key === "motor-info")?.title)
          .toBe("Motor 3");
        await expect.poll(() => gauge(page, "motor-info", "Temperature")).toBeGreaterThan(20);
      }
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

test("the React backend prop reaches the element", async ({ page }) => {
  await open(page, "/react.html?backend=webgl");
  expect(await backendOf(page)).toBe("webgl");
});

test("falls back to WebGL2 when the adapter gives no device", async ({ page }) => {
  await page.addInitScript(() => {
    GPUAdapter.prototype.requestDevice = () => Promise.reject(new Error("no device"));
  });
  await open(page, "/");
  expect(await backendOf(page)).toBe("webgl");
});

test("a restart keeps keyboard focus", async ({ page }) => {
  await open(page, "/?backend=webgl");
  const focused = await page.evaluate(async () => {
    const twin = document.querySelector("digital-twin")!;
    const old = twin.canvas;
    old.focus();
    twin.setAttribute("exposure", "1.1");
    await twin.ready;
    return twin.canvas !== old && twin.shadowRoot!.activeElement === twin.canvas;
  });
  expect(focused).toBe(true);
});

test("a lost WebGL context is reported and a restart recovers", async ({ page }) => {
  await open(page, "/?backend=webgl");
  const [message, after] = await page.evaluate(async () => {
    const twin = document.querySelector("digital-twin")!;
    const lost = new Promise<string>((res) =>
      twin.addEventListener("twin-error", (e) => res(e.detail.message), { once: true }),
    );
    twin.canvas.getContext("webgl2")!.getExtension("WEBGL_lose_context")!.loseContext();
    const text = await lost;
    twin.setAttribute("exposure", "1.1");
    await twin.ready;
    return [text, await twin.activeBackend()];
  });
  expect(message).toContain("WebGL context");
  expect(after).toBe("webgl");
});

test("falls back to WebGL2 when the browser has WebGPU but no adapter", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(Object.getPrototypeOf(navigator.gpu), "requestAdapter", {
      value: async () => null,
    });
  });
  await open(page, "/");
  expect(await backendOf(page)).toBe("webgl");
});

test("the backend attribute switches the graphics API and keeps the twin working", async ({
  page,
}) => {
  await open(page, "/?backend=webgl");
  expect(await backendOf(page)).toBe("webgl");
  for (const backend of ["webgpu", "webgl"]) {
    const now = await page.evaluate(async (b) => {
      const twin = document.querySelector("digital-twin")!;
      twin.setAttribute("backend", b);
      await twin.ready;
      return twin.activeBackend();
    }, backend);
    expect(now).toBe(backend);
    // The new canvas takes input: a click still reports a part.
    await page.locator("#events").evaluate((e) => e.replaceChildren());
    const box = (await page.locator("digital-twin").boundingBox())!;
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    const entry = page.locator('#events li[data-type="dt.part.click"]').first();
    await expect(entry).not.toContainText('"part_id":null');
  }
});

test("backend webgpu fails without WebGPU and says why", async ({ page }) => {
  await page.goto(`http://${INSECURE_HOST}:${PORT}/?backend=webgpu`);
  const error = await page.evaluate(() =>
    document.querySelector("digital-twin")!.ready.then(
      () => "",
      (e: Error) => e.message,
    ),
  );
  expect(error).toContain("no WebGPU adapter");
});
