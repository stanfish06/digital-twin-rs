import { execSync } from "node:child_process";
import { defineConfig } from "@playwright/test";
import { PORT } from "./vite.config";

// Chromium from the nix dev shell (`chromium` on PATH) unless DT_CHROMIUM names another binary.
const chromium =
  process.env.DT_CHROMIUM ?? execSync("command -v chromium", { encoding: "utf8" }).trim();
// Headed by default: WebGPU in headless Chromium needs a working Vulkan device without a display,
// which not every driver provides. DT_HEADLESS=1 runs headless.
const headless = process.env.DT_HEADLESS === "1";

export default defineConfig({
  testDir: "tests",
  // One GPU: run the pages one after another.
  workers: 1,
  fullyParallel: false,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  outputDir: "test-results",
  use: {
    baseURL: `http://127.0.0.1:${PORT}`,
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    trace: "retain-on-failure",
    headless,
    launchOptions: {
      executablePath: chromium,
      // The flags of dt-browser in flake.nix: WebGPU on Vulkan, AMD included.
      args: [
        "--enable-unsafe-webgpu",
        "--ignore-gpu-blocklist",
        "--enable-features=Vulkan",
        "--use-angle=vulkan",
      ],
    },
  },
  webServer: {
    command: "pnpm exec vite --host 127.0.0.1",
    url: `http://127.0.0.1:${PORT}`,
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
