import { defineConfig, loadEnv, type ProxyOptions } from "vite";
import react from "@vitejs/plugin-react";
import { Agent } from "node:http";
import { resolve } from "node:path";

const uiRoot = resolve(__dirname);
const repoRoot = resolve(__dirname, "../../..");
const { FALX_EDITOR_ALLOWED_HOST: editorHost } = loadEnv("development", resolve(repoRoot, ".falx"), "FALX_EDITOR_");
const editorTarget = process.env.FALX_EDITOR_API || "http://127.0.0.1:8810";
const backend: ProxyOptions = {
  target: editorTarget,
  // Avoid proxying Connection: close while the client decodes a large Wasm response.
  agent: new Agent({ keepAlive: true, maxFreeSockets: 8 }),
  // Preserve the browser's Host and Origin headers unchanged so the Rust backend
  // enforces same-origin validation accurately for localhost and LAN/remote hosts.
  changeOrigin: false,
};
const backendWs: ProxyOptions = {
  ...backend,
  ws: true,
};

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
    host: "0.0.0.0",
    // Only allow an exact local override. Vite treats a leading dot as a subdomain wildcard.
    allowedHosts: editorHost && !editorHost.startsWith(".") ? [editorHost] : [],
    port: 5173,
    strictPort: false,
    cors: false,
    proxy: {
      "^/api/profiler/ws": backendWs,
      "^/api/": backend,
      "^/\\.falx/": backend,
      "/cloud/": backend,
      "/snippets/": backend,
      "^/assets/": backend,
      "^/(project\\.toml|settings/)": backend,
      "^/(editor-runtime\\.js|editor-runtime_bg\\.wasm|zstd-decoder\\.js|zstd-decoder_bg\\.wasm|zstd-worker\\.js|zstd-pool\\.js|engine\\.js|gameplay\\.js|cloud-cache\\.js|file-system\\.js|shaders\\.fshader|texture-check\\.wgsl|compute-check\\.wgsl)(\\?|$)": backend,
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
