import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";

const uiRoot = resolve(__dirname);
const repoRoot = resolve(__dirname, "../../..");

export default defineConfig({
  root: uiRoot,
  base: "./",
  plugins: [react()],
  resolve: {
    alias: {
      "@": resolve(uiRoot, "src"),
    },
  },
  build: {
    outDir: resolve(repoRoot, "build/editor-ui"),
    emptyOutDir: true,
    sourcemap: false,
    target: "es2022",
    assetsDir: "ui-assets",
  },
});
