import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_TOAST_DURATION_MS,
  ERROR_TOAST_DURATION_MS,
  toast,
  useToastStore,
} from "./toastStore.ts";

test("toastStore enforces level default durations, max stack cap, and dismissal", () => {
  toast.clear();

  const id1 = toast.ok("工程已保存", { durationMs: 0 });
  const id2 = toast.error("导出失败", { durationMs: 0 });
  assert.equal(useToastStore.getState().items.length, 2);
  assert.equal(useToastStore.getState().items[0].level, "ok");
  assert.equal(useToastStore.getState().items[1].level, "error");

  toast.dismiss(id1);
  assert.deepEqual(
    useToastStore.getState().items.map((t) => t.id),
    [id2]
  );

  // Verify default durations when omitted
  const idInfo = toast.info("普通消息");
  const idErr = toast.error("错误消息");
  const items = useToastStore.getState().items;
  assert.equal(items.find((t) => t.id === idInfo)?.durationMs, DEFAULT_TOAST_DURATION_MS);
  assert.equal(items.find((t) => t.id === idErr)?.durationMs, ERROR_TOAST_DURATION_MS);

  // Cap at 5 items (oldest dropped)
  for (let i = 0; i < 6; i++) {
    toast.info(`msg-${i}`, { durationMs: 0 });
  }
  assert.equal(useToastStore.getState().items.length, 5);
  assert.equal(useToastStore.getState().items.at(-1)?.message, "msg-5");

  toast.clear();
  assert.equal(useToastStore.getState().items.length, 0);
});
