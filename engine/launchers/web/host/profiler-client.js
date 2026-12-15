// FalxEngine Web Player remote profiler client (included ONLY when exported with `profiler`).
export function attachWebProfiler(engine) {
  if (!engine || !engine.exports || typeof engine.exports.engine_profiler_start !== "function") {
    return { dispose() {} };
  }
  const params = new URLSearchParams(location.search);
  const customUrl = params.get("profilerUrl");
  const wsProto = location.protocol === "https:" ? "wss:" : "ws:";
  const wsUrl = customUrl || `${wsProto}//${location.host}/__falx_profiler/ws`;
  const label = params.get("profilerName") || `${document.title || "Falx Game"} (${navigator.platform || "Web"})`;

  let ws = null;
  let drainTimer = null;
  let reconnectTimer = null;
  let disposed = false;
  let capturing = false;

  const readInfo = () => {
    try {
      engine.call("engine_profiler_info");
      return JSON.parse(engine.decoder.decode(engine.output()));
    } catch {
      return {};
    }
  };

  const flushChunks = () => {
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    try {
      engine.call("engine_profiler_drain");
      const bytes = engine.output();
      if (bytes.byteLength > 0) {
        ws.send(bytes);
      }
    } catch {}
  };

  const stopCapture = () => {
    if (!capturing) return;
    capturing = false;
    if (drainTimer) {
      clearInterval(drainTimer);
      drainTimer = null;
    }
    try {
      engine.call("engine_profiler_stop");
    } catch {}
    flushChunks();
  };

  const connect = () => {
    if (disposed) return;
    try {
      ws = new WebSocket(wsUrl);
      ws.binaryType = "arraybuffer";
    } catch {
      scheduleReconnect();
      return;
    }
    ws.addEventListener("open", () => {
      const info = readInfo();
      ws.send(JSON.stringify({
        type: "register",
        label,
        userAgent: navigator.userAgent || "",
        adapterName: info.adapterName || "",
        gpuTimestamps: Boolean(info.gpuTimestamps),
      }));
    });
    ws.addEventListener("message", (ev) => {
      if (typeof ev.data !== "string") return;
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      if (msg.type === "start") {
        stopCapture();
        const lo = (msg.categoryMaskLo >>> 0) || 0xffffffff;
        const hi = (msg.categoryMaskHi >>> 0) || 0xffffffff;
        engine.exports.engine_profiler_start(lo, hi);
        capturing = true;
        flushChunks();
        drainTimer = setInterval(flushChunks, 33);
      } else if (msg.type === "stop") {
        stopCapture();
      } else if (msg.type === "setCategories") {
        const lo = msg.categoryMaskLo >>> 0;
        const hi = msg.categoryMaskHi >>> 0;
        engine.exports.engine_profiler_set_categories(lo, hi);
      }
    });
    ws.addEventListener("close", () => {
      stopCapture();
      ws = null;
      scheduleReconnect();
    });
    ws.addEventListener("error", () => {
      try { ws?.close(); } catch {}
    });
  };

  const scheduleReconnect = () => {
    if (disposed || reconnectTimer) return;
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      connect();
    }, 1500);
  };

  const dispose = () => {
    disposed = true;
    stopCapture();
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    try { ws?.close(); } catch {}
    ws = null;
  };

  addEventListener("pagehide", dispose, { once: true });
  connect();
  return { dispose };
}
