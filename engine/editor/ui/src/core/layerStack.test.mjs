import assert from "node:assert/strict";
import test from "node:test";
import { canRunSceneShortcut, isAnyOverlayOpen, layerStack } from "./layerStack.ts";

test("layerStack dismisses overlays strictly top-most before focus-mode", () => {
  layerStack.clear();
  const events = [];

  const offFocus = layerStack.push({
    id: "focus",
    kind: "focus-mode",
    onDismiss: () => {
      events.push("focus");
      offFocus();
    },
  });
  const offModal = layerStack.push({
    id: "modal-1",
    kind: "modal",
    onDismiss: () => {
      events.push("modal-1");
      offModal();
    },
  });
  const offMenu = layerStack.push({
    id: "menu-1",
    kind: "context-menu",
    onDismiss: () => {
      events.push("menu-1");
      offMenu();
    },
  });

  assert.equal(layerStack.hasOpenOverlay(), true);
  assert.equal(layerStack.hasOpenModal(), true);

  // 1st Esc closes context-menu, NOT modal or focus-mode
  assert.equal(layerStack.dismissTop(), true);
  assert.deepEqual(events, ["menu-1"]);
  assert.equal(layerStack.hasOpenOverlay(), true);

  // 2nd Esc closes modal, NOT focus-mode
  assert.equal(layerStack.dismissTop(), true);
  assert.deepEqual(events, ["menu-1", "modal-1"]);
  assert.equal(layerStack.hasOpenOverlay(), false);
  assert.equal(layerStack.hasOpenModal(), false);

  // 3rd Esc exits focus-mode
  assert.equal(layerStack.dismissTop(), true);
  assert.deepEqual(events, ["menu-1", "modal-1", "focus"]);

  // 4th Esc is unhandled
  assert.equal(layerStack.dismissTop(), false);
});

test("busy modal returning false from onDismiss still consumes Esc and protects focus-mode", () => {
  layerStack.clear();
  let focusExited = false;
  layerStack.push({
    id: "focus",
    kind: "focus-mode",
    onDismiss: () => {
      focusExited = true;
    },
  });
  layerStack.push({
    id: "busy-modal",
    kind: "modal",
    onDismiss: () => false,
  });

  assert.equal(layerStack.dismissTop(), true);
  assert.equal(focusExited, false);
  assert.equal(layerStack.size(), 2);
  layerStack.clear();
});

test("ownerDocument isolation scopes dismissal to the active window", () => {
  layerStack.clear();
  const mainDoc = /** @type {any} */ ({ id: "main" });
  const popoutDoc = /** @type {any} */ ({ id: "popout" });
  const dismissed = [];

  layerStack.push({
    id: "main-menu",
    kind: "popover",
    ownerDocument: mainDoc,
    onDismiss: () => {
      dismissed.push("main-menu");
      layerStack.remove("main-menu");
    },
  });
  layerStack.push({
    id: "popout-menu",
    kind: "popover",
    ownerDocument: popoutDoc,
    onDismiss: () => {
      dismissed.push("popout-menu");
      layerStack.remove("popout-menu");
    },
  });

  assert.equal(layerStack.hasOpenOverlay(mainDoc), true);
  assert.equal(layerStack.hasOpenOverlay(popoutDoc), true);

  assert.equal(layerStack.dismissTop(popoutDoc), true);
  assert.deepEqual(dismissed, ["popout-menu"]);
  assert.equal(layerStack.hasOpenOverlay(popoutDoc), false);
  assert.equal(layerStack.hasOpenOverlay(mainDoc), true);

  layerStack.clear();
});

test("canRunSceneShortcut blocks Delete and Q/W/E/R/G/F on overlays, non-scene tabs, and read-only", () => {
  const base = {
    activeTabId: "scene",
    isReadOnly: false,
    playStatus: "editing",
    overlayOpen: false,
    editableTarget: false,
  };
  assert.equal(canRunSceneShortcut("delete", base), true);
  assert.equal(canRunSceneShortcut("transform", base), true);

  assert.equal(canRunSceneShortcut("delete", { ...base, overlayOpen: true }), false);
  assert.equal(canRunSceneShortcut("transform", { ...base, overlayOpen: true }), false);
  assert.equal(canRunSceneShortcut("delete", { ...base, activeTabId: "ui:123" }), false);
  assert.equal(canRunSceneShortcut("transform", { ...base, activeTabId: "material:abc" }), false);
  assert.equal(canRunSceneShortcut("delete", { ...base, isReadOnly: true }), false);
  assert.equal(canRunSceneShortcut("focus", { ...base, isReadOnly: true }), true);
  assert.equal(canRunSceneShortcut("delete", { ...base, playStatus: "playing" }), false);
  assert.equal(canRunSceneShortcut("guide", { ...base, editableTarget: true }), false);
});

test("isAnyOverlayOpen inspects both layerStack and DOM querySelector", () => {
  layerStack.clear();
  const fakeDoc = /** @type {any} */ ({
    querySelector: (sel) => (sel.includes(".prop-popover") ? {} : null),
  });
  assert.equal(isAnyOverlayOpen(fakeDoc), true);

  const emptyDoc = /** @type {any} */ ({
    querySelector: () => null,
  });
  assert.equal(isAnyOverlayOpen(emptyDoc), false);

  const off = layerStack.push({ id: "p1", kind: "popover", ownerDocument: emptyDoc, onDismiss: () => {} });
  assert.equal(isAnyOverlayOpen(emptyDoc), true);
  off();
  assert.equal(isAnyOverlayOpen(emptyDoc), false);
});
