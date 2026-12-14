import { defineConfig, type ProxyOptions } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";

const uiRoot = resolve(__dirname);
const repoRoot = resolve(__dirname, "../../..");
const editorTarget = process.env.FALX_EDITOR_API || "http://127.0.0.1:8810";
const backend: ProxyOptions = {
  target: editorTarget,
  changeOrigin: true,
  configure(proxy) {
    // changeOrigin rewrites Host only. Translate the browser's Origin only
    // if it matches this local Vite listener. Rust still checks every POST.
    proxy.on("proxyReq", (outgoing, req) => {
      const { host, origin } = req.headers;
      if (req.method !== "POST" || origin === undefined) return;
      const port = req.socket.localPort;
      const local = host === `127.0.0.1:${port}` || host === `localhost:${port}`;
      outgoing.setHeader("Origin", local && origin === `http://${host}` ? new URL(editorTarget).origin : "null");
    });
  },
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
    host: "127.0.0.1",
    port: 5173,
    strictPort: false,
    cors: false,
    proxy: {
      // Project directories (including /office/) and /api/ share the backend.
      "^/(?!src/|node_modules/)[a-zA-Z0-9_-]+/": backend,
      "^/(editor-runtime\\.js|editor-runtime_bg\\.wasm|engine\\.js|file-system\\.js|shaders\\.fshader|texture-check\\.wgsl|compute-check\\.wgsl)(\\?|$)": backend,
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
