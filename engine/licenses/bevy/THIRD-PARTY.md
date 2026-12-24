# Bevy components in Falx

Falx incorporates source from [Bevy 0.20.1](https://github.com/bevyengine/bevy/tree/v0.20.1/crates)
by the Bevy contributors. Upstream offers the MIT or Apache License, Version 2.0,
at the recipient's option. Falx uses the MIT option for this integration.
The original texts are in LICENSE-MIT and LICENSE-APACHE in this directory.
The player notice includes both texts below this inventory.

| Upstream crate | Paths relative to engine/runtime |
| --- | --- |
| bevy_ecs | ecs/bevy_ecs/ |
| bevy_ecs_macros | ecs/bevy_ecs_macros/ |
| bevy_ecs_macro_logic | ecs/bevy_ecs_macro_logic/ |
| bevy_macro_utils | ecs/bevy_macro_utils/ |
| bevy_platform | platform/bevy_platform/, foundation/collections/, foundation/hash.rs |
| bevy_ptr | foundation/ptr.rs |
| bevy_tasks | foundation/tasks/ |
| bevy_utils | foundation/utils/, foundation/collections/, foundation/tasks/parallel.rs |

Falx has modified module paths, feature selection, macro resolution, documentation,
task pool initialization and schedule timing. Build manifests for the three
macro crates are in engine/macros/. Include this inventory and the license
texts when redistributing these sources, including the macro sources.

The AlignedVec adaptation in foundation/collections/aligned_vec.rs includes
code from rkyv, copyright 2021 David Koloski, under the MIT License.
The alternative executor in foundation/tasks/edge_executor.rs is based on
[edge-executor by Ivan Markov](https://github.com/ivmarkov/edge-executor).
