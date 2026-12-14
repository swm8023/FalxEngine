import { createServer } from "vite";

// The CLI owns the only writer. Also handle EOF in CI, where Vite skips it.
process.stdin.once("end", () => process.exit(0));
process.stdin.resume();

const server = await createServer({
  configFile: "engine/editor/ui/vite.config.ts",
  server: { host: "127.0.0.1", port: Number(process.argv[2]), strictPort: true },
});
await server.listen();
const url = server.resolvedUrls.local[0];
console.log(`Falx Editor (Vite HMR) at ${url}`);
