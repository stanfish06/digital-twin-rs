import { resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Port of the dev and preview servers; the Playwright config reads it too.
export const PORT = Number(process.env.EMBED_PORT ?? 5173);

export default defineConfig({
  plugins: [react()],
  server: { port: PORT, strictPort: true },
  preview: { port: PORT, strictPort: true },
  build: {
    target: "es2022",
    rollupOptions: {
      input: {
        vanilla: resolve(import.meta.dirname, "index.html"),
        react: resolve(import.meta.dirname, "react.html"),
        runtime: resolve(import.meta.dirname, "runtime.html"),
      },
    },
  },
});
