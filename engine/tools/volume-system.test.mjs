// npm run editor:build && node --test engine/tools/volume-system.test.mjs
// Opt in only on a dedicated device with FALX_VOLUME_ANDROID_SERIAL. Each
// APK uses a separate project name, never replaces an install, and uses a
// temporary loopback reverse for the cloud run. No public service is used.
import test from "node:test";
import { input, withProject } from "./volume-system/project.mjs";
import { windows } from "./volume-system/host.mjs";
import { release } from "./volume-system/release.mjs";
import { workflow } from "./volume-system/edit.mjs";
import { legacy, streaming } from "./volume-system/legacy.mjs";

function regression(title, name, run, unsupported = false) {
  test(title, { skip: unsupported || (!input(name) && "missing private project " + name) },
    t => withProject(name, paths => run(t, paths)));
}

for (const name of ["small-scene", "after-the-rain", "college-office"]) {
  regression("Legacy " + name, name, (t, paths) => legacy(t, paths, name));
}
regression("Streaming placements", "world-streaming-demo", streaming);
regression("Web editor workflow", "small-scene", (t, paths) => workflow(t, paths, false));
regression("Windows editor workflow", "small-scene", (t, paths) => workflow(t, paths, true),
  !windows && "Windows required");

for (const platform of ["web", "dx12", "android"]) {
  const unavailable = platform === "dx12" && !windows ? "Windows required" :
    platform === "android" && !(process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT) && "Android SDK required";
  regression(platform + " packaged and loopback release", "small-scene",
    (t, paths) => release(t, paths, platform), unavailable);
}
