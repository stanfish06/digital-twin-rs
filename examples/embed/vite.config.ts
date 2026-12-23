import { resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { type Plugin, defineConfig } from "vite";

// Port of the dev and preview servers; the Playwright config reads it too.
export const PORT = Number(process.env.EMBED_PORT ?? 5173);

// A name for this server that is not a secure context, so pages opened under it have no WebGPU.
// The tests map it to 127.0.0.1 and check the WebGL2 fallback there.
export const INSECURE_HOST = "twin.test";

/** Holds back a file asked for with `?delay=ms`, to look at the loading animations. */
const slowFiles: Plugin = {
  name: "slow-files",
  configureServer(server) {
    server.middlewares.use((req, _res, next) => {
      const ms = Number(new URL(req.url ?? "/", "http://localhost").searchParams.get("delay"));
      setTimeout(next, Math.min(ms || 0, 10_000));
    });
  },
};

export default defineConfig({
  plugins: [react(), slowFiles],
  server: { port: PORT, strictPort: true, allowedHosts: [INSECURE_HOST] },
  preview: { port: PORT, strictPort: true },
  build: {
    target: "es2022",
    rollupOptions: {
      input: {
        vanilla: resolve(import.meta.dirname, "index.html"),
        react: resolve(import.meta.dirname, "react.html"),
        runtime: resolve(import.meta.dirname, "runtime.html"),
        site: resolve(import.meta.dirname, "site.html"),
        scenes: resolve(import.meta.dirname, "scenes.html"),
      },
    },
  },
});
