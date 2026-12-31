//! Portable volume authoring, compilation and per-group sampling.
//!
//! Compile definitions and profiles together with [CompiledTable::compile].
//! A group name selects an independent instance of one versioned definition.
//! Resolve its stable field keys once to [Slot]s. Keep the compiled table
//! shared and the [TrackCache] local to the World or sampling worker.
//!
//! Start each request with a consumer [Baseline] or an unmerged [GlobalPrefix].
//! [Evaluator] consumes sources in caller order, merges weather, then applies
//! [Overrides]. Publish the resulting [Snapshot] for read-only use. A table
//! replacement invalidates all runtime addresses for new requests. An older
//! snapshot remains readable with its own slots until its owner drops it.
mod assets;
mod commands;
mod evaluate;
mod frame;
mod overrides;
mod sampling;
mod schema;
mod table;
mod track;
mod value;

pub use commands::{VolumeCommands, VolumeHandle, VolumeHolder, VolumeTarget};
pub(crate) use evaluate::IndexedSource;
pub use evaluate::{
    AffineGlobalPrefix, AffineSample, BranchTrace, Evaluator, FieldTrace, GlobalPrefix, Origin,
    Outcome, SlotGlobalPrefix, SlotSnapshot, Snapshot, TraceStep, WeightedSource,
};
pub use frame::{BindingTrace, VolumeConsumer, Volumes};
pub(crate) use frame::{begin, init, init_root, install_gameplay, publish, release, retire_gameplay};
pub use overrides::Overrides;
pub(crate) use sampling::FrameInvalidation;
pub use sampling::{VolumeStats, VolumeTrace};
pub use schema::*;
pub use table::{Baseline, CompiledTable, GroupId, Slot};
pub use track::{CompiledTrack, TrackCache};
pub use value::{Angle, LinearColor, SlotValue, Value, ValueKind};

#[cfg(test)]
mod frame_tests;
#[cfg(test)]
mod tests;
