import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { type Page, expect, test } from "@playwright/test";

// See-through parts (record D56) on the page index.html: its slider writes the signal that the
// document's `see_through` entries read for the machines' cabinets and doors.
const SHOTS = resolve(import.meta.dirname, "../../../shots/embed");

type Hit = { part_id: number | null; family?: string };

/** Clicks the middle of the picture, a cabinet door in the start view, and returns the part hit. */
async function clickMiddle(page: Page): Promise<Hit> {
  const box = (await page.locator("digital-twin").boundingBox())!;
  const hit = page.evaluate(
    () =>
      new Promise<Hit>((done) => {
        const off = document.querySelector("digital-twin")!.on("dt.part.click", (e) => {
          off();
          done(e.data as Hit);
        });
      }),
  );
  // A panel that the click before opened would take this one.
  await page.locator("digital-twin canvas").first().press("Escape");
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  return hit;
}

async function amount(page: Page, percent: number, shot: string): Promise<void> {
  await page.locator("#through").fill(String(percent));
  // The page draws the change in its next frames.
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
  await page.screenshot({ path: resolve(SHOTS, `${shot}.png`) });
}

for (const backend of ["webgpu", "webgl"]) {
  test(`${backend}: clicks pass through a see-through cabinet`, async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => {
      if (m.type() === "error") errors.push(m.text());
    });
    mkdirSync(SHOTS, { recursive: true });
    await page.goto(`/?backend=${backend}`);
    await page.evaluate(() => document.querySelector("digital-twin")!.ready);

    await amount(page, 0, `see-through-${backend}-0`);
    const front = await clickMiddle(page);
    expect(front.family).toBe("door");
    await amount(page, 60, `see-through-${backend}-60`);
    const behind = await clickMiddle(page);
    expect(behind.part_id).not.toBeNull();
    expect(["door", "cabinet"]).not.toContain(behind.family);
    // Solid again, the cabinet is in the way as before.
    await amount(page, 0, `see-through-${backend}-back`);
    expect((await clickMiddle(page)).part_id).toBe(front.part_id);
    expect(errors).toEqual([]);
  });
}
