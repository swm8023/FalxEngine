import assert from "node:assert/strict";
import test from "node:test";
import { commandRegistry } from "./commandRegistry.ts";

test("commandRegistry supports search, categories, keywords, when/disabled guards, and unregister", () => {
  let runs = 0;
  let visible = true;
  let disabled = false;

  const off1 = commandRegistry.register({
    id: "test.save",
    label: "保存工程",
    category: "工程",
    keywords: ["save", "disk"],
    shortcut: "Ctrl+S",
    when: () => visible,
    disabled: () => disabled,
    run: () => {
      runs += 1;
    },
  });
  const off2 = commandRegistry.register({
    id: "test.focus",
    label: "切换专注视口",
    category: "视图",
    keywords: ["focus", "zen"],
    run: () => {},
  });

  assert.equal(commandRegistry.search("save").map((c) => c.id).includes("test.save"), true);
  assert.equal(commandRegistry.search("视图 专注").map((c) => c.id).includes("test.focus"), true);

  assert.equal(commandRegistry.execute("test.save"), true);
  assert.equal(runs, 1);

  disabled = true;
  assert.equal(commandRegistry.execute("test.save"), false);
  assert.equal(runs, 1);

  disabled = false;
  visible = false;
  assert.equal(commandRegistry.list().some((c) => c.id === "test.save"), false);
  assert.equal(commandRegistry.execute("test.save"), false);

  off1();
  off2();
  assert.equal(commandRegistry.get("test.save"), undefined);
});
