//! The OrchestrationV2 write side: the pure command reducer, the transactional event sink, the
//! projection writers it applies (Wave 2A) and the effect outbox worker (Wave 2B).

pub mod effect_worker;
pub mod event_sink;
pub mod projections;
pub mod recovery;
pub mod reducer;
