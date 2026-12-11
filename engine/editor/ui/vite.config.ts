import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";

const uiRoot = resolve(__dirname);
const repoRoot = resolve(__dirname, "../../..");
const editorTarget = process.env.FALX_EDITOR_API || "http://127.0.0.1:8810";

export default defineConfig({
  root: uiRoot,
  base: "./",
  plugins: [react()],
  resolve: {
    alias: {
      "@": resolve(uiRoot, "src"),
    },
  },
  server: {
    port: 5173,
    strictPort: false,
    proxy: {
      "/api": { target: editorTarget, changeOrigin: true },
      "/editor-runtime.js": { target: editorTarget, changeOrigin: true },
      "/editor-runtime_bg.wasm": { target: editorTarget, changeOrigin: true },
      "/engine.js": { target: editorTarget, changeOrigin: true },
      "/file-system.js": { target: editorTarget, changeOrigin: true },
      "/shaders.fshader": { target: editorTarget, changeOrigin: true },
      "/texture-check.wgsl": { target: editorTarget, changeOrigin: true },
      "/compute-check.wgsl": { target: editorTarget, changeOrigin: true },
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
