import test from "node:test";
import assert from "node:assert/strict";
import {
  CHUNK_FLAG,
  CHUNK_HEADER_BYTES,
  CHUNK_KIND,
  COUNTER_SAMPLE_FLAG,
  GPU_SCOPE_FLAG,
  GPU_WORK_KIND,
  MockProfilerGenerator,
  TRACK_KIND,
  buildStandaloneIndexedFile,
  decodeChunk,
  decodeConcatenatedChunks,
  encodeChunk,
} from "./profilerBinary.ts";
import { ProfilerStoreCore, intervalUnionLength } from "./profilerStoreCore.ts";
import {
  IndexedPlaybackReader,
  StreamingFileRecorder,
  createMemorySink,
} from "./profilerStorage.ts";

test("intervalUnionLength computes exact union of overlapping and disjoint child intervals", () => {
  assert.equal(intervalUnionLength([]), 0);
  assert.equal(intervalUnionLength([[10, 30]]), 20);
  assert.equal(intervalUnionLength([[10, 30], [20, 40], [50, 60]]), 40);
  assert.equal(intervalUnionLength([[10, 50], [20, 30], [35, 45]]), 40);
});

test("range analysis computes exact count, total, avg, max, Self Time, Call Tree, Bottom-up, Hotspots and gap flags", () => {
  const store = new ProfilerStoreCore();
  const header = encodeChunk(1, 0, CHUNK_FLAG.DictSnapshot, Number.POSITIVE_INFINITY, 0, {
    kind: "sessionHeader",
    data: {
      platform: 3,
      gpuClockCalibrated: false,
      capabilities: 1,
      clockOriginNs: 0,
      clockFreqHz: 1_000_000_000,
      targetName: "Synth",
      adapterName: "TestGPU",
      sentinel: "FALX_PROFILER_RUNTIME_V1",
      metadata: {
        strings: [
          { id: 1, text: "CPU" },
          { id: 2, text: "Game" },
          { id: 3, text: "Root" },
          { id: 4, text: "Recurse" },
          { id: 5, text: "Leaf" },
          { id: 6, text: "Physics" },
          { id: 7, text: "Bodies" },
          { id: 8, text: "GPU" },
          { id: 9, text: "Graphics Queue" },
          { id: 10, text: "Forward+1" },
          { id: 11, text: "ForwardOpaque" },
          { id: 12, text: "Skybox" },
        ],
        modules: [
          { id: 0, flags: 0, colorRgba: 0x3b82f6ff, nameStr: 1 },
          { id: 1, flags: 0, colorRgba: 0x10b981ff, nameStr: 8 },
          { id: 3, flags: 0, colorRgba: 0x22c55eff, nameStr: 6 },
        ],
        tracks: [
          { id: 1, moduleId: 0, kind: TRACK_KIND.CpuThread, counterFlags: 0, colorRgba: 0x3b82f6ff, nameStr: 2, unitStr: 0, groupStr: 1, nativeId: 1 },
          { id: 2, moduleId: 1, kind: TRACK_KIND.GpuQueue, counterFlags: 0, colorRgba: 0x10b981ff, nameStr: 9, unitStr: 0, groupStr: 8, nativeId: 0 },
          { id: 3, moduleId: 3, kind: TRACK_KIND.Counter, counterFlags: 0, colorRgba: 0x22c55eff, nameStr: 7, unitStr: 0, groupStr: 6, nativeId: 3 },
        ],
      },
    },
  });

  // Synthetic nested & recursive calls on track 1:
  // Root: [0, 1000] (depth 0)
  //   Recurse#1: [100, 700] (depth 1) -> duration 600
  //     Recurse#2: [200, 500] (depth 2) -> duration 300
  //       Leaf: [250, 350] (depth 3) -> duration 100
  //   Leaf#2: [800, 900] (depth 1) -> duration 100
  // Expected over full range [0, 1000]:
  //   Root: count=1, total=1000, self = 1000 - (600 + 100) = 300
  //   Recurse: count=2, total=600+300=900, avg=450, max=600, self = (600-300) + (300-100) = 500
  //   Leaf: count=2, total=200, avg=100, max=100, self=200
  const batch = encodeChunk(1, 1, 0, 0, 1000, {
    kind: "eventBatch",
    data: {
      droppedBatches: 0,
      droppedEvents: 0,
      gapStartNs: 0,
      gapEndNs: 0,
      cpuScopes: [
        { trackId: 1, moduleId: 0, depth: 0, nameStr: 3, flags: 0, frameId: 1, startNs: 0, endNs: 1000 },
        { trackId: 1, moduleId: 0, depth: 1, nameStr: 4, flags: 0, frameId: 1, startNs: 100, endNs: 700 },
        { trackId: 1, moduleId: 0, depth: 2, nameStr: 4, flags: 0, frameId: 1, startNs: 200, endNs: 500 },
        { trackId: 1, moduleId: 0, depth: 3, nameStr: 5, flags: 0, frameId: 1, startNs: 250, endNs: 350 },
        { trackId: 1, moduleId: 0, depth: 1, nameStr: 5, flags: 0, frameId: 1, startNs: 800, endNs: 900 },
      ],
      gpuScopes: [
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.MergedGroup | GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 10,
          groupStr: 0,
          frameId: 1,
          submissionId: 1,
          startNs: 400,
          endNs: 950,
          memberPassStrs: [11, 12],
        },
      ],
      counters: [
        { trackId: 3, moduleId: 3, sampleFlags: 0, frameId: 1, timeNs: 500, value: 18 },
        { trackId: 3, moduleId: 3, sampleFlags: COUNTER_SAMPLE_FLAG.Missing, frameId: 2, timeNs: 900, value: Number.NaN },
      ],
      markers: [],
      frames: [
        { frameId: 1, startNs: 0, endNs: 1000, cpuNs: 1000, gpuStartNs: 400, gpuEndNs: 950, submissionId: 1, flags: 3 },
      ],
    },
  });

  store.ingestBytes(header);
  store.ingestBytes(batch);

  const full = store.analyzeRange(0, 1000);
  const byName = (name) => full.statistics.find((r) => r.name === name);
  assert.equal(byName("Root").count, 1);
  assert.equal(byName("Root").totalNs, 1000);
  assert.equal(byName("Root").selfNs, 300);
  assert.equal(byName("Root").incomplete, false);

  assert.equal(byName("Recurse").count, 2);
  assert.equal(byName("Recurse").totalNs, 900);
  assert.equal(byName("Recurse").avgNs, 450);
  assert.equal(byName("Recurse").maxNs, 600);
  assert.equal(byName("Recurse").selfNs, 500);

  assert.equal(byName("Leaf").count, 2);
  assert.equal(byName("Leaf").totalNs, 200);
  assert.equal(byName("Leaf").selfNs, 200);

  // Hotspots sorted by Self Time descending: GPU Forward+1 (550) > Recurse (500) > Root (300) > Leaf (200)
  assert.equal(full.hotspots[0].name, "Forward+1");
  assert.equal(full.hotspots[1].name, "Recurse");

  // Call Tree & Bottom-up present
  const rootNode = full.callTree.find((n) => n.name === "Root");
  assert.ok(rootNode);
  assert.equal(rootNode.children.length, 2);
  const leafBu = full.bottomUp.find((n) => n.name === "Leaf");
  assert.ok(leafBu);
  assert.equal(leafBu.selfNs, 200);

  // Partial boundary clip [150, 600]: Root clipped -> incomplete=true; Leaf#2 [800,900] excluded.
  const partial = store.analyzeRange(150, 600);
  const rootClip = partial.statistics.find((r) => r.name === "Root");
  assert.equal(rootClip.totalNs, 450);
  assert.equal(rootClip.selfNs, 0); // completely covered by Recurse#1 [150, 600]
  assert.equal(rootClip.incomplete, true);
  const leafClip = partial.statistics.find((r) => r.name === "Leaf");
  assert.equal(leafClip.count, 1);
  assert.equal(leafClip.totalNs, 100);
});

test("circular buffer bounds evict old frames while streaming recording retains full indexed file for range playback", async () => {
  const gen = new MockProfilerGenerator();
  const header = gen.start(0xffffffff);

  // Tiny circular store retaining only 10 frames.
  const liveStore = new ProfilerStoreCore({ maxFrames: 10, maxBytes: 1024 * 1024 });
  liveStore.ingestBytes(header);

  const sink = createMemorySink();
  const recorder = new StreamingFileRecorder(1, sink);
  await recorder.writeRawChunk(header);

  // Emit 30 frames (15 batches of 2 frames) -> exceeds ring buffer 3x!
  for (let i = 0; i < 15; i++) {
    const chunk = gen.nextFrames(2);
    liveStore.ingestBytes(chunk);
    await recorder.writeRawChunk(chunk);
  }
  const stopChunk = gen.stop();
  liveStore.ingestBytes(stopChunk);
  await recorder.writeRawChunk(stopChunk);
  const finished = await recorder.finish();
  assert.ok(finished.downloadBytes && finished.downloadBytes.byteLength > 0);

  // Live store must stay bounded to <= 10 frames and record evictions.
  assert.ok(liveStore.getFrameCount() <= 10);
  assert.ok(liveStore.evictedFrames >= 20);

  // Circular window export must open cleanly as standalone file.
  const windowBytes = liveStore.exportCircularWindowFile();
  const windowStore = new ProfilerStoreCore();
  const winOpen = await new IndexedPlaybackReader({
    size: windowBytes.byteLength,
    name: "window.fprof",
    slice: (s, e) => ({ async arrayBuffer() { return windowBytes.slice(s, e).buffer; } }),
  }).open(windowStore);
  assert.equal(winOpen.indexed, true);
  assert.equal(winOpen.truncated, false);
  assert.ok(windowStore.getFrameCount() > 0);

  // Full recording opened via IndexedPlaybackReader must NOT read entire file upfront!
  const fullBytes = finished.downloadBytes;
  const playbackStore = new ProfilerStoreCore();
  const reader = new IndexedPlaybackReader({
    size: fullBytes.byteLength,
    name: "full.fprof",
    slice: (s, e) => ({ async arrayBuffer() { return fullBytes.slice(s, e).buffer; } }),
  });
  const opened = await reader.open(playbackStore);
  assert.equal(opened.indexed, true);
  assert.ok(opened.bytesReadTotal < fullBytes.byteLength, "indexed open must be demand-paged");

  // Seek to final time range -> loads remaining chunks on demand!
  const loadedLate = await reader.ensureRangeLoaded(
    playbackStore,
    opened.maxTimeNs - 40_000_000,
    opened.maxTimeNs
  );
  assert.ok(loadedLate > 0);
  const lateVp = playbackStore.queryViewport(opened.maxTimeNs - 40_000_000, opened.maxTimeNs, 800, "ForwardOpaque");
  assert.ok(lateVp.searchMatches.length > 0);
});

test("decoder skips unknown extension chunks, recovers truncated files, and rejects corrupt data", () => {
  const gen = new MockProfilerGenerator();
  const h = gen.start(0xffffffff);
  const b = gen.nextFrames(2);
  const ext = encodeChunk(1, 99, 0, 0, 0, {
    kind: "extension",
    extKind: CHUNK_KIND.ExtensionBase + 42,
    bytes: new Uint8Array([9, 8, 7, 6]),
  });
  const indexed = buildStandaloneIndexedFile(1, [h, b, ext]);
  const parsed = decodeConcatenatedChunks(indexed);
  assert.equal(parsed.truncated, false);
  assert.equal(parsed.chunks.length, 3);
  assert.equal(parsed.chunks[2].payload.kind, "extension");

  // Truncated mid-chunk recovers intact prefix and marks truncated=true.
  const trunc = new Uint8Array(h.byteLength + CHUNK_HEADER_BYTES + 4);
  trunc.set(h, 0);
  trunc.set(b.subarray(0, CHUNK_HEADER_BYTES + 4), h.byteLength);
  const rec = decodeConcatenatedChunks(trunc);
  assert.equal(rec.truncated, true);
  assert.equal(rec.chunks.length, 1);

  // Corrupt magic & unsupported version rejected.
  const badMagic = h.slice();
  badMagic[0] = 0x58;
  assert.throws(() => decodeChunk(badMagic));
  const badVer = h.slice();
  badVer[8] = 77;
  assert.throws(() => decodeChunk(badVer));
});

test("getFrameDetails resolves frame rendering counts and window min/avg/max by frameId and timestamp", () => {
  const gen = new MockProfilerGenerator();
  const store = new ProfilerStoreCore();
  store.ingestBytes(gen.start(0xffffffff));
  store.ingestBytes(gen.nextFrames(6));

  const frame2 = store.getFrameByIndex(2);
  assert.ok(frame2);

  // Lookup by frameId
  const byId = store.getFrameDetails({
    frameId: frame2.frameId,
    rangeStartNs: store.minTimeNs,
    rangeEndNs: store.maxTimeNs,
  });
  assert.equal(byId.frame?.frameId, frame2.frameId);
  assert.ok(byId.rendering.drawCalls !== null && byId.rendering.drawCalls > 0);
  assert.ok(byId.rendering.triangles !== null && byId.rendering.triangles > 0);
  assert.ok(byId.rendering.dispatches !== null);
  assert.ok(byId.rendering.renderPasses !== null && byId.rendering.renderPasses > 0);
  const drawCounter = byId.counters.find((c) => c.name === "Draw Calls");
  assert.ok(drawCounter && drawCounter.windowMax !== null && drawCounter.windowMax >= drawCounter.windowMin);

  // Lookup by timestamp inside frame 2
  const midNs = Math.floor((frame2.startNs + frame2.endNs) / 2);
  const byTime = store.getFrameDetails({ timeNs: midNs });
  assert.equal(byTime.frame?.frameId, frame2.frameId);
  assert.equal(byTime.rendering.drawCalls, byId.rendering.drawCalls);
  assert.equal(byTime.rendering.triangles, byId.rendering.triangles);
  assert.equal(byTime.rendering.dispatches, byId.rendering.dispatches);
  assert.equal(byTime.rendering.renderPasses, byId.rendering.renderPasses);
});

test("GPU scope paths derive hierarchical DerivedSpan parent bars, split non-contiguous runs, and build GPU Call Tree", () => {
  const store = new ProfilerStoreCore();
  const header = encodeChunk(1, 0, CHUNK_FLAG.DictSnapshot, Number.POSITIVE_INFINITY, 0, {
    kind: "sessionHeader",
    data: {
      platform: 3,
      gpuClockCalibrated: false,
      capabilities: 1,
      clockOriginNs: 0,
      clockFreqHz: 1_000_000_000,
      targetName: "GpuHierarchy",
      adapterName: "TestGPU",
      sentinel: "FALX_PROFILER_RUNTIME_V1",
      metadata: {
        strings: [
          { id: 1, text: "GPU" },
          { id: 2, text: "Graphics Queue" },
          { id: 3, text: "ShadowMap" },
          { id: 4, text: "ForwardOpaque+1passes" },
          { id: 5, text: "ForwardOpaque" },
          { id: 6, text: "Skybox" },
          { id: 7, text: "BloomBright" },
          { id: 8, text: "BloomDownQuarter" },
          { id: 9, text: "PostFinal" },
          { id: 10, text: "MainView/Shadow" },
          { id: 11, text: "MainView/Forward" },
          { id: 12, text: "MainView/PostProcess/Bloom" },
          { id: 13, text: "MainView/PostProcess/Final" },
          { id: 14, text: "PassA1" },
          { id: 15, text: "PassB" },
          { id: 16, text: "PassA2" },
          { id: 17, text: "MainView/ScopeA" },
          { id: 18, text: "MainView/ScopeB" },
        ],
        modules: [{ id: 1, flags: 0, colorRgba: 0x10b981ff, nameStr: 1 }],
        tracks: [
          {
            id: 2,
            moduleId: 1,
            kind: TRACK_KIND.GpuQueue,
            counterFlags: 0,
            colorRgba: 0x10b981ff,
            nameStr: 2,
            unitStr: 0,
            groupStr: 1,
            nativeId: 0,
          },
        ],
      },
    },
  });

  // Frame 1: multi-level hierarchy with a 100ns gap between BloomBright and BloomDownQuarter.
  const frame1Batch = encodeChunk(1, 1, 0, 1000, 5000, {
    kind: "eventBatch",
    data: {
      droppedBatches: 0,
      droppedEvents: 0,
      gapStartNs: 0,
      gapEndNs: 0,
      cpuScopes: [],
      gpuScopes: [
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 3,
          groupStr: 10,
          frameId: 1,
          submissionId: 1,
          startNs: 1000,
          endNs: 1400,
          memberPassStrs: [3],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.MergedGroup | GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 4,
          groupStr: 11,
          frameId: 1,
          submissionId: 1,
          startNs: 1400,
          endNs: 3000,
          memberPassStrs: [5, 6],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 7,
          groupStr: 12,
          frameId: 1,
          submissionId: 1,
          startNs: 3000,
          endNs: 3600,
          memberPassStrs: [7],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 8,
          groupStr: 12,
          frameId: 1,
          submissionId: 1,
          startNs: 3700,
          endNs: 4400,
          memberPassStrs: [8],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 9,
          groupStr: 13,
          frameId: 1,
          submissionId: 1,
          startNs: 4400,
          endNs: 5000,
          memberPassStrs: [9],
        },
      ],
      counters: [],
      markers: [],
      frames: [
        {
          frameId: 1,
          startNs: 1000,
          endNs: 5000,
          cpuNs: 0,
          gpuStartNs: 1000,
          gpuEndNs: 5000,
          submissionId: 1,
          flags: 3,
        },
      ],
    },
  });

  // Frame 2: non-contiguous ScopeA -> ScopeB -> ScopeA must emit two separate ScopeA spans.
  const frame2Batch = encodeChunk(1, 2, 0, 6000, 6300, {
    kind: "eventBatch",
    data: {
      droppedBatches: 0,
      droppedEvents: 0,
      gapStartNs: 0,
      gapEndNs: 0,
      cpuScopes: [],
      gpuScopes: [
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 14,
          groupStr: 17,
          frameId: 2,
          submissionId: 2,
          startNs: 6000,
          endNs: 6100,
          memberPassStrs: [14],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 15,
          groupStr: 18,
          frameId: 2,
          submissionId: 2,
          startNs: 6100,
          endNs: 6200,
          memberPassStrs: [15],
        },
        {
          trackId: 2,
          moduleId: 1,
          workKind: GPU_WORK_KIND.Graphics,
          flags: GPU_SCOPE_FLAG.ApproxClock,
          nameStr: 16,
          groupStr: 17,
          frameId: 2,
          submissionId: 2,
          startNs: 6200,
          endNs: 6300,
          memberPassStrs: [16],
        },
      ],
      counters: [],
      markers: [],
      frames: [
        {
          frameId: 2,
          startNs: 6000,
          endNs: 6300,
          cpuNs: 0,
          gpuStartNs: 6000,
          gpuEndNs: 6300,
          submissionId: 2,
          flags: 3,
        },
      ],
    },
  });

  store.ingestBytes(header);
  store.ingestBytes(frame1Batch);
  store.ingestBytes(frame2Batch);

  const vp1 = store.queryViewport(1000, 5000, 1200, "");
  assert.equal(vp1.trackMaxDepth[2], 3);
  const bars1 = vp1.scopesByTrack[2];
  const findBar = (name) => bars1.find((b) => b.name === name);

  const mainView = findBar("MainView");
  assert.ok(mainView);
  assert.equal(mainView.depth, 0);
  assert.equal(mainView.startNs, 1000);
  assert.equal(mainView.endNs, 5000);
  assert.ok((mainView.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0);

  const post = findBar("PostProcess");
  assert.ok(post);
  assert.equal(post.depth, 1);
  assert.equal(post.startNs, 3000);
  assert.equal(post.endNs, 5000);
  assert.ok((post.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0);

  const bloom = findBar("Bloom");
  assert.ok(bloom);
  assert.equal(bloom.depth, 2);
  assert.equal(bloom.startNs, 3000);
  assert.equal(bloom.endNs, 4400);
  assert.ok((bloom.flags & GPU_SCOPE_FLAG.DerivedSpan) !== 0);

  const bloomBright = findBar("BloomBright");
  assert.ok(bloomBright);
  assert.equal(bloomBright.depth, 3);
  assert.equal((bloomBright.flags & GPU_SCOPE_FLAG.DerivedSpan), 0);

  const fwd = findBar("ForwardOpaque+1passes");
  assert.ok(fwd);
  assert.equal(fwd.depth, 2);
  assert.deepEqual(fwd.memberPasses, ["ForwardOpaque", "Skybox"]);

  // Analyze frame 1: Call Tree must nest MainView -> PostProcess -> Bloom -> [BloomBright, BloomDownQuarter]
  const analysis1 = store.analyzeRange(1000, 5000);
  const mainTree = analysis1.callTree.find((n) => n.name === "MainView");
  assert.ok(mainTree);
  assert.equal(mainTree.totalNs, 4000);
  const postTree = mainTree.children.find((n) => n.name === "PostProcess");
  assert.ok(postTree);
  const bloomTree = postTree.children.find((n) => n.name === "Bloom");
  assert.ok(bloomTree);
  assert.equal(bloomTree.totalNs, 1400);
  assert.equal(bloomTree.selfNs, 100); // 100ns bubble between 3600 and 3700
  assert.equal(bloomTree.children.length, 2);

  // Frame 2: non-contiguous ScopeA must be two distinct spans [6000, 6100] and [6200, 6300].
  const vp2 = store.queryViewport(6000, 6300, 1200, "");
  const scopeABars = vp2.scopesByTrack[2].filter((b) => b.name === "ScopeA");
  assert.equal(scopeABars.length, 2);
  assert.deepEqual(
    scopeABars.map((b) => [b.startNs, b.endNs, b.depth]),
    [
      [6000, 6100, 1],
      [6200, 6300, 1],
    ]
  );
});
