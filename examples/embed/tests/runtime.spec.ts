import { resolve } from "node:path";
import { expect, test } from "@playwright/test";

// Runtime stream with documents/factory.json and signal-gen running; `make embed-test` starts both.
const RUNTIME = process.env.DT_RUNTIME_URL;
const SHOTS = resolve(import.meta.dirname, "../../../shots/embed");

interface UiNode {
  value?: number | null;
  children?: UiNode[];
}

test.skip(!RUNTIME, "DT_RUNTIME_URL is not set");

test("the document and signals come from the runtime, clicks go back", async ({ page }) => {
  await page.goto(`/runtime.html?runtime=${encodeURIComponent(RUNTIME ?? "")}`);
  const twin = page.locator("digital-twin");
  await page.evaluate(() => document.querySelector("digital-twin")!.ready);
  await expect
    .poll(() => page.evaluate(() => document.querySelector("digital-twin")!.connected()))
    .toBe(true);
  // The runtime's HUD panel shows values from the generated signals.
  const lineValues = () =>
    page.evaluate(async () => {
      const panels = (await document.querySelector("digital-twin")!.panels()) as {
        key: string;
        body: UiNode[];
      }[];
      const walk = (n: UiNode[]): UiNode[] => n.flatMap((x) => [x, ...walk(x.children ?? [])]);
      const line = panels.find((p) => p.key === "line");
      return line ? walk(line.body).filter((n) => typeof n.value === "number").length : 0;
    });
  await expect.poll(lineValues).toBeGreaterThan(0);
  const box = (await twin.boundingBox())!;
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await expect(page.locator('#events li[data-type="dt.part.click"]').first()).not.toContainText(
    '"part_id":null',
  );
  await page.screenshot({ path: resolve(SHOTS, "runtime.png") });
});
