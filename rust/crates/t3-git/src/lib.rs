//! Git subprocess helpers for the Rust server: hidden-ref checkpoints (lane F2-06).

pub mod checkpoint;
pub mod vcs;

pub use checkpoint::{
    CHECKPOINT_REFS_PREFIX, CheckpointError, CheckpointRange, CheckpointStore, DiffFormat,
    DiffInput, checkpoint_ref_for_scope_ordinal,
};
