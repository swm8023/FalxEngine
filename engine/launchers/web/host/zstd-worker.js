import init, { decode_zstd } from "./zstd-decoder.js";

let ready = null;

function ensureReady() {
  if (!ready) {
    const wasmUrl = new URL("./zstd-decoder_bg.wasm", import.meta.url);
    ready = init({ module_or_path: wasmUrl }).catch((err) => {
      ready = null;
      throw err;
    });
  }
  return ready;
}

self.onmessage = async (event) => {
  const { id, warm, buffer, byteOffset = 0, byteLength = buffer ? buffer.byteLength : 0 } = event.data;
  try {
    await ensureReady();
    if (warm) {
      self.postMessage({ id, ok: true, warmed: true });
      return;
    }
    const input = new Uint8Array(buffer, byteOffset, byteLength);
    const decoded = decode_zstd(input);
    const outBuffer = decoded.buffer;
    self.postMessage(
      {
        id,
        ok: true,
        buffer: outBuffer,
        byteOffset: decoded.byteOffset,
        byteLength: decoded.byteLength,
      },
      [outBuffer]
    );
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      error: err instanceof Error ? err.message : String(err),
    });
  }
};
