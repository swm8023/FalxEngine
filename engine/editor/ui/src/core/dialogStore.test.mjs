import assert from "node:assert/strict";
import test from "node:test";
import { confirmDialog, promptDialog, useDialogStore } from "./dialogStore.ts";

test("dialogStore queues confirm and prompt requests FIFO and resolves promises accurately", async () => {
  useDialogStore.getState().cancelAll();

  const p1 = confirmDialog({ title: "删除确认", message: "确定删除？", danger: true });
  const p2 = promptDialog({ title: "新建材质", defaultValue: "new_mat" });

  assert.equal(useDialogStore.getState().active?.kind, "confirm");
  assert.equal(useDialogStore.getState().queue.length, 1);

  useDialogStore.getState().settleActive(true);
  assert.equal(await p1, true);

  assert.equal(useDialogStore.getState().active?.kind, "prompt");
  assert.equal(useDialogStore.getState().queue.length, 0);

  useDialogStore.getState().settleActive("hero_mat");
  assert.equal(await p2, "hero_mat");
  assert.equal(useDialogStore.getState().active, null);
});

test("dialogStore cancelAll resolves pending confirm as false and prompt as null", async () => {
  useDialogStore.getState().cancelAll();

  const pConfirm = confirmDialog("确认操作？");
  const pPrompt = promptDialog("输入名称", "abc");

  useDialogStore.getState().cancelAll();

  assert.equal(await pConfirm, false);
  assert.equal(await pPrompt, null);
  assert.equal(useDialogStore.getState().active, null);
});
