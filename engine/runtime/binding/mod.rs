//! Stable binding declarations are resolved once per active target. Use
//! [resolve] with the scene component registry on activation or layout changes,
//! then [ProgramCache::install] for each affected component type. Pass the
//! complete remaining set of owners (including an empty set for removals).
//! [execute] reads fresh bases and publishes non-persistent [Resolved] values.
//! The World supplies sampling identities and ordered, already weighted sources.
mod builtins;
mod declaration;
mod fields;
mod graph;
pub(crate) use graph::{Changes, Graph, collect_changes};
mod program;

pub use builtins::*;
pub use declaration::*;
pub use fields::*;
pub use program::*;

#[cfg(test)]
mod tests;
