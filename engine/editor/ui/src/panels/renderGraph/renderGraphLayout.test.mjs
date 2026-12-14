import test from "node:test";
import assert from "node:assert/strict";
import { computeTimelineLayout } from "./timelineLayout.ts";
import { computeDagLayout } from "./layout.ts";

function makePass(overrides) {
  return {
    id: 0,
    name: "Pass",
    scopeId: 0,
    execOrder: 0,
    kind: 0,
    queue: 0,
    isCulled: false,
    flags: 0,
    rpGroupId: null,
    subpassIndex: 0,
    gpuTimeMs: null,
    accessStart: 0,
    accessCount: 0,
    barrierStart: 0,
    barrierCount: 0,
    ...overrides,
  };
}

function makeResource(overrides) {
  return {
    id: 0,
    name: "Res",
    format: "Rgba16Float",
    mipLevels: 1,
    kind: 0,
    backing: 0,
    isCulled: false,
    memorylessEligible: false,
    isMemoryless: false,
    samples: 1,
    width: 1280,
    height: 720,
    depthOrLayers: 1,
    sizeBytes: 1024,
    deducedUsage: 0,
    firstUse: null,
    lastUse: null,
    poolSlotId: null,
    pingPongSource: null,
    poolOffset: 0,
    ...overrides,
  };
}

function makeAccess(passId, resourceId, mode = 0) {
  return {
    passId,
    resourceId,
    stateFlags: 0,
    mode,
    isAttachment: false,
    loadOp: 0,
    storeOp: 0,
    loadOptDontCare: false,
    storeOptDiscard: false,
    aspect: 0,
    baseMip: 0,
    mipCount: 1,
    baseLayer: 0,
  };
}

function makeSnapshot(partial) {
  return {
    version: 1,
    nativeSubpasses: false,
    transientAttachments: false,
    framebufferFetch: false,
    immediateMode: false,
    frameIndex: 1,
    logicalMemoryBytes: 0,
    physicalMemoryBytes: 0,
    scopes: [{ name: "Root", parent: null }],
    rpGroups: [],
    subpasses: [],
    passes: [],
    resources: [],
    accesses: [],
    barriers: [],
    edges: [],
    poolSlots: [],
    ...partial,
  };
}

function buildOpaqueSnapshotScenario() {
  // #0 ForwardOpaque (alive, exec 0, RP #0)
  // #1 Skybox        (alive, exec 1, RP #0)
  // #2 OpaqueSnapshot(CULLED, exec null, rpGroupId null) -- originally between Skybox & Transparent
  // #3 Transparent   (alive, exec 2, RP #0) -- merged with ForwardOpaque & Skybox into RP #0
  // #4 DeadBetween   (CULLED, exec null, rpGroupId null) -- outside RP #0, between RP #0 & RP #1
  // #5 Post          (alive, exec 3, RP #1)
  return makeSnapshot({
    rpGroups: [
      {
        firstPass: 0,
        passCount: 3,
        subpassStart: 0,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: true,
        loweredFromSubpass: false,
      },
      {
        firstPass: 3,
        passCount: 1,
        subpassStart: 1,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: false,
        loweredFromSubpass: false,
      },
    ],
    passes: [
      makePass({ id: 0, name: "ForwardOpaque", execOrder: 0, rpGroupId: 0 }),
      makePass({ id: 1, name: "Skybox", execOrder: 1, rpGroupId: 0 }),
      makePass({
        id: 2,
        name: "OpaqueSnapshot",
        execOrder: null,
        isCulled: true,
        rpGroupId: null,
      }),
      makePass({ id: 3, name: "Transparent", execOrder: 2, rpGroupId: 0 }),
      makePass({
        id: 4,
        name: "DeadBetween",
        execOrder: null,
        isCulled: true,
        rpGroupId: null,
      }),
      makePass({ id: 5, name: "Post", execOrder: 3, rpGroupId: 1 }),
    ],
    resources: [
      makeResource({ id: 0, name: "SceneDepth", firstUse: 0, lastUse: 2 }),
      makeResource({ id: 1, name: "SceneColor", firstUse: 0, lastUse: 3 }),
      makeResource({
        id: 2,
        name: "OpaqueSnapshot",
        isCulled: true,
        firstUse: null,
        lastUse: null,
      }),
      makeResource({ id: 3, name: "PostOut", firstUse: 3, lastUse: 3, backing: 1 }),
      makeResource({
        id: 4,
        name: "OrphanCulled",
        isCulled: true,
        firstUse: null,
        lastUse: null,
      }),
    ],
    accesses: [
      makeAccess(0, 0, 1), // ForwardOpaque W SceneDepth
      makeAccess(0, 1, 1), // ForwardOpaque W SceneColor
      makeAccess(1, 0, 0), // Skybox R SceneDepth
      makeAccess(1, 1, 2), // Skybox RW SceneColor
      makeAccess(2, 1, 0), // OpaqueSnapshot(culled) R SceneColor
      makeAccess(2, 2, 1), // OpaqueSnapshot(culled) W OpaqueSnapshot
      makeAccess(3, 0, 0), // Transparent R SceneDepth
      makeAccess(3, 1, 2), // Transparent RW SceneColor
      makeAccess(5, 1, 0), // Post R SceneColor
      makeAccess(5, 3, 1), // Post W PostOut
    ],
    edges: [
      { fromPass: 0, toPass: 1, resourceId: 1, depKind: 0 }, // RAW Forward -> Skybox
      { fromPass: 1, toPass: 2, resourceId: 1, depKind: 0 }, // RAW Skybox -> OpaqueSnapshot(culled)
      { fromPass: 1, toPass: 3, resourceId: 1, depKind: 0 }, // RAW Skybox -> Transparent
      { fromPass: 2, toPass: 3, resourceId: 1, depKind: 1 }, // WAR OpaqueSnapshot(culled) -> Transparent
      { fromPass: 3, toPass: 5, resourceId: 1, depKind: 0 }, // RAW Transparent -> Post
    ],
  });
}

test("timeline keeps culled passes in original declaration order and spans merged RP continuously without swallowing outer culled passes", () => {
  const snap = buildOpaqueSnapshotScenario();
  const res = computeTimelineLayout(snap, {
    showCulled: true,
    sortMode: "lifetime",
    searchQuery: "",
  });

  // Pass columns stay in original pass.id order: OpaqueSnapshot stays at index 2 between Skybox and Transparent
  assert.deepEqual(
    res.passes.map((p) => p.name),
    ["ForwardOpaque", "Skybox", "OpaqueSnapshot", "Transparent", "DeadBetween", "Post"]
  );

  // RP header spans:
  // - RP #0 spans 4 columns (0..3), counting 3 alive passes + 1 skipped culled pass inside
  // - DeadBetween (col 4) is NOT absorbed by RP #0 and gets its own culled '×' span
  // - RP #1 spans 1 column (col 5)
  assert.equal(res.rpHeaderSpans.length, 3);
  assert.equal(res.rpHeaderSpans[0].span, 4);
  assert.equal(res.rpHeaderSpans[0].aliveCount, 3);
  assert.equal(res.rpHeaderSpans[0].skippedCulledCount, 1);
  assert.equal(res.rpHeaderSpans[0].merged, true);
  assert.equal(res.rpHeaderSpans[0].isCulled, false);
  assert.equal(res.rpHeaderSpans[0].label, "RP#0 ×3");
  assert.match(res.rpHeaderSpans[0].tooltip, /合并 3 Pass/);
  assert.match(res.rpHeaderSpans[0].tooltip, /1/);

  assert.equal(res.rpHeaderSpans[1].span, 1);
  assert.equal(res.rpHeaderSpans[1].isCulled, true);
  assert.equal(res.rpHeaderSpans[1].label, "×");

  assert.equal(res.rpHeaderSpans[2].span, 1);
  assert.equal(res.rpHeaderSpans[2].isCulled, false);
  assert.equal(res.rpHeaderSpans[2].label, "1");
});

test("timeline absorbs multiple consecutive culled passes inside a merged RP", () => {
  const snap = makeSnapshot({
    rpGroups: [
      {
        firstPass: 0,
        passCount: 2,
        subpassStart: 0,
        subpassCount: 1,
        colorCount: 1,
        hasDepth: false,
        loweredFromSubpass: false,
      },
    ],
    passes: [
      makePass({ id: 0, name: "Opaque", execOrder: 0, rpGroupId: 0 }),
      makePass({ id: 1, name: "DeadA", execOrder: null, isCulled: true, rpGroupId: null }),
      makePass({ id: 2, name: "DeadB", execOrder: null, isCulled: true, rpGroupId: null }),
      makePass({ id: 3, name: "Transparent", execOrder: 1, rpGroupId: 0 }),
    ],
  });

  const res = computeTimelineLayout(snap, {
    showCulled: true,
    sortMode: "lifetime",
    searchQuery: "",
  });

  assert.equal(res.rpHeaderSpans.length, 1);
  assert.equal(res.rpHeaderSpans[0].span, 4);
  assert.equal(res.rpHeaderSpans[0].aliveCount, 2);
  assert.equal(res.rpHeaderSpans[0].skippedCulledCount, 2);
  assert.equal(res.rpHeaderSpans[0].label, "RP0×2");
});

test("timeline resource lifetime bar continues smoothly across inner culled columns without gaps", () => {
  const snap = buildOpaqueSnapshotScenario();
  const res = computeTimelineLayout(snap, {
    showCulled: true,
    sortMode: "lifetime",
    searchQuery: "",
  });

  const sceneDepth = snap.resources[0]; // firstUse 0 (col 0) .. lastUse 2 (col 3)
  const sceneColor = snap.resources[1]; // firstUse 0 (col 0) .. lastUse 3 (col 5)
  const opaqueSnap = snap.resources[2]; // culled

  assert.deepEqual(res.getResourceLifetimeCols(sceneDepth), { firstCol: 0, lastCol: 3 });
  assert.equal(res.isColumnInResourceLifetime(sceneDepth, 2), true); // inner culled OpaqueSnapshot col
  assert.equal(res.isColumnInResourceLifetime(sceneDepth, 4), false); // after Transparent

  assert.deepEqual(res.getResourceLifetimeCols(sceneColor), { firstCol: 0, lastCol: 5 });
  assert.equal(res.isColumnInResourceLifetime(sceneColor, 2), true);
  assert.equal(res.isColumnInResourceLifetime(sceneColor, 4), true);

  assert.equal(res.getResourceLifetimeCols(opaqueSnap), null);
  assert.equal(res.isColumnInResourceLifetime(opaqueSnap, 2), false);
});

test("timeline sorts culled resources in-place by first referenced pass column under lifetime sort and hides them when showCulled is false", () => {
  const snap = buildOpaqueSnapshotScenario();
  const shown = computeTimelineLayout(snap, {
    showCulled: true,
    sortMode: "lifetime",
    searchQuery: "",
  });

  // SceneDepth(col 0), SceneColor(col 0), OpaqueSnapshot(culled, accessed at col 2), PostOut(col 5), OrphanCulled(no accesses -> bottom)
  assert.deepEqual(
    shown.resources.map((r) => r.name),
    ["SceneDepth", "SceneColor", "OpaqueSnapshot", "PostOut", "OrphanCulled"]
  );

  const hidden = computeTimelineLayout(snap, {
    showCulled: false,
    sortMode: "lifetime",
    searchQuery: "",
  });
  assert.deepEqual(
    hidden.passes.map((p) => p.name),
    ["ForwardOpaque", "Skybox", "Transparent", "Post"]
  );
  assert.deepEqual(
    hidden.resources.map((r) => r.name),
    ["SceneDepth", "SceneColor", "PostOut"]
  );
  assert.equal(hidden.rpHeaderSpans[0].span, 3);
  assert.equal(hidden.rpHeaderSpans[0].skippedCulledCount, 0);
});

test("DAG layout layers culled passes in original declaration topological order with strictly left-to-right edges", () => {
  const snap = buildOpaqueSnapshotScenario();
  const dag = computeDagLayout(snap, {
    showCulled: true,
    collapsedScopes: new Set(),
    searchQuery: "",
  });

  const byName = new Map(dag.nodes.map((n) => [n.pass.name, n]));
  const skybox = byName.get("Skybox");
  const opaqueSnap = byName.get("OpaqueSnapshot");
  const transparent = byName.get("Transparent");

  assert.ok(skybox && opaqueSnap && transparent);
  assert.ok(
    opaqueSnap.layer > skybox.layer,
    `expected OpaqueSnapshot layer (${opaqueSnap.layer}) > Skybox layer (${skybox.layer})`
  );
  assert.ok(
    opaqueSnap.layer < transparent.layer,
    `expected OpaqueSnapshot layer (${opaqueSnap.layer}) < Transparent layer (${transparent.layer})`
  );

  for (const e of dag.edges) {
    assert.ok(
      e.x1 < e.x2,
      `expected strictly left-to-right edge from pass #${e.edge.fromPass} to #${e.edge.toPass}, got x1=${e.x1} x2=${e.x2}`
    );
    const touchesCulled = e.edge.fromPass === 2 || e.edge.toPass === 2;
    assert.equal(
      e.isCulled,
      touchesCulled,
      `edge #${e.edge.fromPass}->#${e.edge.toPass} isCulled mismatch`
    );
  }

  const dagHidden = computeDagLayout(snap, {
    showCulled: false,
    collapsedScopes: new Set(),
    searchQuery: "",
  });
  assert.equal(
    dagHidden.nodes.some((n) => n.pass.isCulled),
    false
  );
});
