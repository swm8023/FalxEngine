import React from "react";
import { isNative } from "@/core/nativeEngine";

type CaptionBridge = EventTarget & { postMessage(msg: {op: "caption"; action: string}): void };

// React portals run in the opener. Resolve the bridge from the document that
// owns the title bar so a tool window can only control its own native frame.
export function WindowControls({ target = window }: { target?: Window }) {
  const bridge = (target as Window & { chrome?: { webview?: CaptionBridge } }).chrome?.webview;
  const [maximized, setMaximized] = React.useState<boolean | null>(null);
  const send = (action: string) => bridge?.postMessage({ op: "caption", action });
  React.useLayoutEffect(() => {
    if (!isNative || !bridge) return;
    const receive = (event: Event) => {
      const msg = (event as MessageEvent).data;
      if (msg?.op === "windowState") setMaximized(msg.maximized);
    };
    bridge.addEventListener("message", receive);
    send("attach");
    return () => bridge.removeEventListener("message", receive);
  }, [bridge]);
  if (maximized === null) return null;
  const button = (action: string, label: string, path: string) => (
    <button type="button" data-window={action} aria-label={label} title={label} onClick={() => send(action)}>
      <svg viewBox="0 0 12 12" aria-hidden="true"><path d={path} /></svg>
    </button>
  );
  return <div className="window-controls" role="group" aria-label="窗口">
    {button("minimize", "最小化", "M1 6.5H11")}
    {button("maximize", maximized ? "还原" : "最大化", maximized
      ? "M3.5 3.5v-2h7v7h-2M1.5 3.5h7v7h-7Z" : "M1.5 1.5h9v9h-9Z")}
    {button("close", "关闭", "M1.5 1.5l9 9m0-9-9 9")}
  </div>;
}
