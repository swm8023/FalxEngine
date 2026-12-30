import assert from "node:assert/strict";
import { readdir } from "node:fs/promises";
import { join } from "node:path";
import { command, waitFor } from "./host.mjs";

// APK entries holding the packs are stored and aligned by the Android exporter.
export function apkPacks(apk) {
  const end = apk.lastIndexOf(Buffer.from("504b0506", "hex"));
  assert.ok(end > 0);
  const packs = [];
  let cursor = apk.readUInt32LE(end + 16);
  for (let i = 0; i < apk.readUInt16LE(end + 10); i++) {
    assert.equal(apk.readUInt32LE(cursor), 0x02014b50);
    const length = apk.readUInt16LE(cursor + 28);
    const path = apk.toString("utf8", cursor + 46, cursor + 46 + length);
    if (/^assets\/[^/]+\.fpak$/.test(path)) {
      assert.equal(apk.readUInt16LE(cursor + 10), 0);
      const local = apk.readUInt32LE(cursor + 42);
      const start = local + 30 + apk.readUInt16LE(local + 26) + apk.readUInt16LE(local + 28);
      packs.push(apk.subarray(start, start + apk.readUInt32LE(cursor + 20)));
    }
    cursor += 46 + length + apk.readUInt16LE(cursor + 30) + apk.readUInt16LE(cursor + 32);
  }
  return packs;
}

// android_build::app_id("Falx T13 Volume Verification"). Fail closed if the
// exporter ever picks up the original project's ID or a different ABI.
const id = "org.falxengine.game.p9e5b6499c67706a9";

export async function checkApk(t, apk) {
  const tools = join(process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT, "build-tools");
  const version = (await readdir(tools)).sort((a, b) => a.localeCompare(b, "en", { numeric: true })).at(-1);
  const badging = command(join(tools, version, "aapt2"), ["dump", "badging", apk]);
  assert.equal(badging.match(/^package: name='([^']+)'/m)?.[1], id);
  assert.match(badging, /^native-code: 'arm64-v8a'/m);
  t.diagnostic(id + " · arm64-v8a");
}

export async function android(t, apk, base) {
  const serial = process.env.FALX_VOLUME_ANDROID_SERIAL;
  if (!serial) return t.skip("FALX_VOLUME_ANDROID_SERIAL unset · requires a dedicated test device");
  const adb = (...args) => command("adb", ["-s", serial, ...args], { timeout: 90000 }).trim();
  const installed = () => adb("shell", "pm", "list", "packages", "-u", id).split(/\r?\n/).includes("package:" + id);
  if (installed()) return t.skip("refusing to replace " + id);
  const port = base && "tcp:" + new URL(base).port;
  if (port) adb("reverse", "--no-rebind", port, port);
  try {
    assert.match(adb("install", "-R", apk), /Success/);
    try {
      assert.match(adb("shell", "am", "start", "-W", "-n", id + "/android.app.NativeActivity"), /Status: ok/);
      const pid = adb("shell", "pidof", id);
      assert.match(pid, /^\d+$/);
      const logs = () => adb("logcat", "-d", "--pid=" + pid, "-s", "FalxEngine:I");
      const output = await waitFor("Android Vulkan and Gameplay", () => {
        const lines = logs();
        return lines.includes("Android Vulkan presented") && lines.includes("T13 frame 3 ") && lines;
      }, 60000).catch(err => { throw Error(err + "\n" + logs().slice(-1500)); });
      t.diagnostic(adb("shell", "getprop", "ro.product.model") + " " + id + " " +
        output.match(/Android Vulkan presented.*/)[0]);
      return output;
    } finally {
      assert.match(adb("uninstall", id), /Success/);
      assert.ok(!installed());
    }
  } finally {
    if (port) adb("reverse", "--remove", port);
  }
}
