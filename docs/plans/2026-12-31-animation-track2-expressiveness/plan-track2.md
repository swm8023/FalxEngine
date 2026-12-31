# Animation Track 2 Expressiveness and Modularity Implementation Plan

> **For agentic workers:** REQUIRED SKILL: Use implement to execute this plan task-by-task. Respect the handed-off git_state: inherit prepared, otherwise prepare; use git-workflow for checkpoint/finalize. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Upgrade FalxEngine's animation runtime to a modular V2 PoseGraph supporting SubGraphs, multiple state machines, recursive transition expressions, curves/inertial transitions, cross-state SyncGroups, mid-loop montages with NotifyStateTick, Mesh-Space AimOffset, Soft-IK/FABRIK/Twist/ModifyBone, multi-spine and 1..=8 leg Gait/Ground, 3D dynamic Motion Warping, SpringBone secondary dynamics, and AnimCurves engine bindings.

**Scope Source:** `docs/scope/2026-12-31-animation-track2-expressiveness.md`

**Architecture:** Parent freezes the unified V2 types in `engine/runtime/animation/schema.rs` and `mod.rs`, then dispatches 4 strictly disjoint WheelMaker child sub-sessions (T2-A graph/multi-machine/pose-plan, T2-B timeline/montage/3D-warping, T2-C mesh-space blend/advanced IK/SpringBone/multi-leg, T2-D CurveBinding/SubGraph demand/Cook/migrate) before parent integrates `Player`, `Pipeline`, `FLXAGR02` binary v6, `character.rs`, and `gameplay/api.rs` and runs Release verification.

**Tech Stack:** Rust (Edition 2024, `--release --locked`), inline `bevy_ecs`, `glam`, `DynamicMaterial`, `falx-build`, `falx-cli`.

**Verification:** `cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli`, `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked`, and zero new Clippy warnings.

---

### Task 1: Shared V2 Schema Contract

**Files:**
- Modify: `engine/runtime/animation/schema.rs`
- Modify: `engine/runtime/animation/mod.rs`

**Acceptance:** All Track 2 V2 schema types (`StateMachineDef`, `Expr`, `Operand`, `TransitionCurve`, `RootMotionBlend`, `CurveBinding`, `CurveTarget`, `ParamMap`, `FabrikChainDef`, `JointLimitDef`, `TwistRuleDef`, `BoneModifyDef`, `SpringChainDef`, `SpringColliderDef`, `SpineWeight`, extended `PoseNodeKind`, `ActionSegment`, `Edge::Tick`, `IkConstraint::Limb` soft_limit/max_stretch) are defined with `#[serde(default)]` ergonomics for seamless migration.

- [x] Define all V2 schema structures and enum variants in `engine/runtime/animation/schema.rs` and re-export public symbols in `engine/runtime/animation/mod.rs`
- [x] Run `rustfmt --edition 2024 --config skip_children=true --check engine/runtime/animation/schema.rs engine/runtime/animation/mod.rs` to verify clean syntax and formatting
- [x] Git checkpoint deferred until integrated Track 2 builds cleanly (or checkpoint plan first)

### Task 2: T2-A Graph Compiler, Multi-Machine, Expressions, Curves, SyncGroups, and V2 PosePlan

**Files:**
- Modify: `engine/runtime/animation/graph.rs`
- Modify: `engine/runtime/animation/graph/compile.rs`
- Modify: `engine/runtime/animation/graph/blend.rs`
- Modify: `engine/runtime/animation/graph/sync.rs`
- Modify: `engine/runtime/animation/graph/pose_plan.rs`
- Modify: `engine/runtime/animation/graph/tests.rs`
- Modify: `engine/runtime/animation/graph/tests/directions.rs`
- Modify: `engine/runtime/animation/graph/tests/hierarchy.rs`
- Modify: `engine/runtime/animation/graph/tests/pose_plan.rs`
- Modify: `engine/runtime/animation/graph/tests/pose_plan/motion.rs`

**Acceptance:** Multiple `StateMachineDef`s, recursive `Expr` conditions, `TransitionCurve` (including `Inertialize`), `auto_reset` Triggers, per-cycle `exit_phase`, zero-delay exit transitions, capped `Fade.frozen`, cross-state `SyncGroup` (including repeated marker names), and 512-node non-singleton V2 `PosePlan` (`SubGraph`, `CachedPose`, `BlendList`, `AimOffset`, `Fabrik`, `Twist`, `ModifyBone`, `SpringBone`, 1..=8 legs) compile and evaluate deterministically.

- [x] Implement V2 state machine compilation/execution and 512-node `PosePlan` compiler across `engine/runtime/animation/graph*`
- [x] Add unit tests covering multi-machine, `Expr` trees, transition curves, `auto_reset` triggers, cross-state `SyncGroup`, and all V2 `PoseOp` variants
- [x] Run: `cargo test --release --locked -p falx-runtime --lib animation::graph` and verify all graph tests pass
- [x] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 3: T2-B Mid-Loop Montage, NotifyStateTick, 3D Dynamic Warping, and Weighted Root Motion

**Files:**
- Modify: `engine/runtime/animation/timeline.rs`
- Modify: `engine/runtime/animation/timeline/compile.rs`
- Modify: `engine/runtime/animation/timeline/events.rs`
- Modify: `engine/runtime/animation/timeline/playback.rs`
- Modify: `engine/runtime/animation/timeline/warp.rs`
- Modify: `engine/runtime/animation/timeline/tests.rs`
- Modify: `engine/runtime/animation/timeline/tests/segments.rs`
- Modify: `engine/runtime/animation/motion.rs`

**Acceptance:** Multi-segment actions support `looping` middle segments (`Intro -> Loop -> Outro`), explicit `next` links, per-segment `sections`, fixed masked crossfade weights, `Edge::Tick` with normalized `progress`/`dt`, per-play playback rate overrides, 3D XYZ+Yaw dynamic Motion Warping (including `motion_bone` and `update_warp_target`), and optional weighted root-motion blending.

- [x] Implement mid-loop montages, `NotifyStateTick`, rate override, 3D dynamic warping, and weighted root motion in `engine/runtime/animation/timeline*` and `motion.rs`
- [x] Add regression tests in `engine/runtime/animation/timeline/tests.rs` and `segments.rs`
- [x] Run: `cargo test --release --locked -p falx-runtime --lib animation::timeline` and verify all timeline and warping tests pass
- [x] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 4: T2-C Mesh-Space Additive, Soft-IK, FABRIK, Twist, ModifyBone, SpringBone, and Multi-Spine/Multi-Leg Locomotion

**Files:**
- Create: `engine/runtime/animation/pose/fabrik.rs`
- Create: `engine/runtime/animation/pose/twist.rs`
- Create: `engine/runtime/animation/pose/spring.rs`
- Modify: `engine/runtime/animation/pose.rs`
- Modify: `engine/runtime/animation/pose/ik.rs`
- Modify: `engine/runtime/animation/pose/tests.rs`
- Modify: `engine/runtime/animation/constraints.rs`
- Modify: `engine/runtime/animation/player/gait.rs`
- Modify: `engine/runtime/animation/player/grounding.rs`
- Modify: `engine/runtime/animation/player/grounding/tests.rs`

**Acceptance:** Mesh-Space additive blending, Soft-IK/stretch 2-bone IK, constrained N-bone FABRIK, distributed Twist bones, `ModifyBone` local/model replace/add, damped Verlet `SpringBone` with sphere/capsule colliders, multi-spine `Gait`, and 1..=8 leg `Gait`/`Ground` pass numerical convergence and stability unit tests.

- [x] Implement `blend_mesh_space_additive`, `Limb` soft_limit/stretch, `fabrik.rs`, `twist.rs`, `spring.rs`, `ModifyBone`, and multi-spine/1..=8 leg `Gait`/`Ground`
- [x] Add thorough numerical convergence, joint-limit, capsule-collision, and quadruped grounding unit tests
- [x] Run: `cargo test --release --locked -p falx-runtime --lib animation::pose` and `animation::player::grounding` and verify all pass
- [x] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 5: T2-D CurveBinding ECS Bridge, SubGraph Demand/Cook, and V2 Migration

**Files:**
- Create: `engine/runtime/animation/curve_binding.rs`
- Modify: `engine/runtime/scene/streaming/demand.rs`
- Modify: `engine/tools/resource-build/animation_graph.rs`
- Modify: `engine/tools/cli/migrate_animation.rs`

**Acceptance:** `CurveEvalTable` evaluates curves through the PoseGraph DAG and drives `DynamicMaterial` parameters, graph float parameters, IK weights, and morph weight staging; `SubGraph` references participate in recursive demand leasing, Cook validation, and cycle rejection; `falx-cli migrate-animation` upgrades V1 graphs cleanly.

- [x] Implement `CurveEvalTable` and ECS `CurveBinding` integration in `engine/runtime/animation/curve_binding.rs`, recursive `SubGraph` leasing in `demand.rs`, recursive `SubGraph` cook/cycle check in `resource-build/animation_graph.rs`, and V2 migration rules in `migrate_animation.rs`
- [x] Add unit tests for curve evaluation/pruning, material parameter writes, subgraph cycle rejection, and V2 migration
- [x] Run: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-cli -- animation` and verify all pass
- [x] Git checkpoint via `git-workflow`; record commit hash and subject

### Task 6: Parent Runtime Integration, `FLXAGR02` v6 Codec, and Wave 2A Verification

**Files:**
- Modify: `engine/runtime/animation/binary.rs`
- Modify: `engine/runtime/animation/player.rs`
- Modify: `engine/runtime/animation/player/pipeline.rs`
- Modify: `engine/runtime/animation/player/warp.rs`
- Modify: `engine/runtime/animation/player/locomotion.rs`
- Modify: `engine/runtime/animation/character.rs`
- Modify: `engine/runtime/gameplay/api.rs`
- Modify: `engine/runtime/animation/tests.rs`
- Modify: `engine/tools/resource-build/tests/animation.rs`

**Acceptance:** All Track 2 runtime features execute end-to-end in `Player`, `Pipeline`, `RuntimeAnimator`, `GameplayContext`, and `FLXAGR02` v6 binary serialization; host Release tests, `wasm32` Release check, and Node E2E tests pass with zero regressions.

- [x] Wire multi-machine, `SubGraph`, `CachedPose`, `BlendList`, `AimOffset`, `Fabrik`, `Twist`, `ModifyBone`, `SpringBone`, 3D dynamic warping, `set_bone_override`, `CurveEvalTable`, and `FLXAGR02` v6 binary codec into `Player`, `Pipeline`, `binary.rs`, `character.rs`, and `gameplay/api.rs`
- [x] Run: `cargo test --release --locked -p falx-runtime -p falx-build -p falx-editor -p falx-cli -- animation` and `cargo check --target wasm32-unknown-unknown -p falx-web -p falx-editor --release --locked` and confirm all Track 2 acceptance criteria pass
- [x] Git checkpoint via `git-workflow`; record Track 2 commit hash and subject
